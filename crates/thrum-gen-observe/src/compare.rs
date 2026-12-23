//! Revision comparison and the motion diff (docs/observatory.md section 8): two sample sets
//! evaluated against the same creature, compared landmark by landmark, by matched events,
//! contacts, rhythm signals and diagnostics, with each difference attributed through recorded
//! origins and the IR diff.

use crate::constants::*;
use crate::contact::contacts;
use crate::context::{driving_channels, landmark_bone, owning_control, resolve_landmarks};
use crate::derivative::{derivatives, detect_events};
use crate::diagnose::{delta, diagnose, Delta};
use crate::package::rhythm_signals;
use crate::rhythm::{rhythm, RhythmOptions};
use crate::sample::{sample_set_shared, SampleData, SampleRequest, SampleSet, TrailFrame, Watch, Which};
use crate::util::{diff1, runs};
use crate::validators::keys_either_side;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use thrum_gen_core::{OntogenError, Result, RevisionId};
use thrum_gen_motion::{apply_primitive, diff, Performance, PerformanceDocument};
use thrum_gen_perform::CompiledPerformance;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Absolute,
    Beats,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiffOptions {
    pub align: Align,
    /// Landmarks to compare (ids or selectors); every landmark and `root` when empty.
    pub landmarks: Vec<String>,
    pub thresholds: Thresholds,
    /// Diagnose both and report the delta.
    pub diagnostics: bool,
    /// Compare rhythm signals.
    pub rhythm: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        DiffOptions { align: Align::Absolute, landmarks: Vec::new(), thresholds: Thresholds::defaults(), diagnostics: true, rhythm: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LandmarkDiff {
    pub landmark: String,
    pub frame: TrailFrame,
    pub max_m: f32,
    #[serde(rename = "max_L")]
    pub max_l: f32,
    pub max_t: f32,
    pub rms_m: f32,
    #[serde(rename = "rms_L")]
    pub rms_l: f32,
    pub intervals: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventShift {
    pub event: String,
    pub subject: String,
    pub t_a: Option<f32>,
    pub t_b: Option<f32>,
    pub shift_s: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContactChange {
    pub support: String,
    /// `status`, `appears`, `disappears` or `moved`.
    pub change: String,
    pub a: Option<String>,
    pub b: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeformDelta {
    pub part: String,
    pub metric: String,
    pub worst_a: f32,
    pub worst_b: f32,
    pub t_a: f32,
    pub t_b: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RhythmDelta {
    pub part: String,
    pub signal: String,
    pub a: Option<f32>,
    pub b: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalChange {
    pub name: String,
    pub subject: String,
    pub a: Option<f32>,
    pub b: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiffAttribution {
    pub difference: String,
    pub elements: Vec<String>,
    pub basis: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MotionDiff {
    pub a: String,
    pub b: String,
    pub align: Align,
    pub duration_delta: f32,
    /// The IR diff by element address.
    pub elements: thrum_gen_motion::MotionDiff,
    pub landmarks: Vec<LandmarkDiff>,
    pub events: Vec<EventShift>,
    pub contacts: Vec<ContactChange>,
    pub deformation: Vec<DeformDelta>,
    pub rhythm: Vec<RhythmDelta>,
    pub attribution: Vec<DiffAttribution>,
    pub unattributed: Vec<String>,
    pub unmatched_beats: Vec<String>,
    pub diagnostics: Option<Delta>,
    pub signals: Vec<SignalChange>,
    pub identical: bool,
}

/// The authored element id an IR diff address names: `pose:<source>/<id>` gives the pose key,
/// `key:<source>/...` and `track:<source>/...` the source, others the id after the colon.
pub fn element_id(address: &str) -> Option<String> {
    let (kind, rest) = address.split_once(':')?;
    Some(match kind {
        "pose" => rest.rsplit_once('/').map_or(rest, |(_, k)| k).to_string(),
        "key" | "track" => rest.split_once('/').map_or(rest, |(s, _)| s).to_string(),
        _ => rest.to_string(),
    })
}

/// Map a time of `a` to the matching time of `b` under the alignment.
fn map_time(a: &SampleSet, b: &SampleSet, align: Align, t: f32) -> Option<f32> {
    match align {
        Align::Absolute => (t <= b.compiled().duration() + 1e-6).then_some(t),
        Align::Beats => {
            let (beat, f) = a.declarations().beat_at(t)?;
            let bb = b.declarations().beat(&beat.id)?;
            Some(bb.from_s + f * (bb.to_s - bb.from_s))
        }
    }
}

/// Compare two sample sets of the same creature.
pub fn diff_motion(a: &SampleSet, b: &SampleSet, opts: &DiffOptions) -> Result<MotionDiff> {
    if (a.step - b.step).abs() > 1e-7 {
        return Err(
            OntogenError::new("observe.compare_sampling", "the two sample sets use different grid steps").hint("sample both revisions with the same request")
        );
    }
    let th = &opts.thresholds;
    let art = a.compiled().articulation();
    let l = a.reference_length();
    let elements = diff(a.performance(), b.performance())?;
    let duration_delta = b.compiled().duration() - a.compiled().duration();
    let unmatched_beats: Vec<String> = match opts.align {
        Align::Beats => {
            let (da, db) = (a.declarations(), b.declarations());
            let mut u: Vec<String> = da.beats.iter().filter(|x| db.beat(&x.id).is_none()).map(|x| x.id.clone()).collect();
            u.extend(db.beats.iter().filter(|x| da.beat(&x.id).is_none()).map(|x| x.id.clone()));
            u
        }
        Align::Absolute => Vec::new(),
    };

    // Paired samples on a's grid.
    let ga = a.data(Which::Grid);
    let gb = b.data(Which::Grid);
    let mut pairs: Vec<(f32, Arc<SampleData>, Arc<SampleData>)> = Vec::new();
    for sa in ga {
        let Some(tb) = map_time(a, b, opts.align, sa.t) else { continue };
        let i = b.grid_times().partition_point(|&x| x < tb - 1e-6);
        let sb = match b.grid_times().get(i) {
            Some(&x) if (x - tb).abs() <= 1e-6 => gb[i].clone(),
            _ => Arc::new(b.evaluate_at(tb.clamp(0.0, b.compiled().duration()))),
        };
        pairs.push((sa.t, sa.clone(), sb));
    }
    let names: Vec<String> = if opts.landmarks.is_empty() {
        let mut v: Vec<String> = a.landmark_names().iter().filter(|n| b.landmark_names().contains(n)).cloned().collect();
        v.push("root".into());
        v
    } else {
        resolve_landmarks(art, &opts.landmarks)?
    };
    let mut landmarks = Vec::new();
    for name in &names {
        let frame = if name == "root" { TrailFrame::World {} } else { TrailFrame::Root {} };
        let mut d = Vec::with_capacity(pairs.len());
        for (_, sa, sb) in &pairs {
            let pa = a.position_of(sa, name, &frame)?;
            let pb = b.position_of(sb, name, &frame)?;
            d.push((pb - pa).length());
        }
        if d.is_empty() {
            continue;
        }
        let k = (0..d.len()).max_by(|&i, &j| d[i].total_cmp(&d[j]).then(j.cmp(&i))).unwrap_or(0);
        let rms = (d.iter().map(|x| x * x).sum::<f32>() / d.len() as f32).sqrt();
        let on: Vec<bool> = d.iter().map(|x| *x > 0.02 * l).collect();
        let intervals = runs(&on).into_iter().map(|(x, y)| [pairs[x].0, pairs[y].0]).collect();
        landmarks.push(LandmarkDiff { landmark: name.clone(), frame, max_m: d[k], max_l: d[k] / l, max_t: pairs[k].0, rms_m: rms, rms_l: rms / l, intervals });
    }
    landmarks.sort_by(|x, y| y.max_m.total_cmp(&x.max_m).then(x.landmark.cmp(&y.landmark)));

    // Event shifts.
    let mut events = Vec::new();
    let (da, db) = (a.declarations(), b.declarations());
    let mut key_ids: Vec<&String> = da.pose_keys.iter().map(|k| &k.id).chain(db.pose_keys.iter().map(|k| &k.id)).collect();
    key_ids.sort();
    key_ids.dedup();
    for id in key_ids {
        let (ta, tb) = (da.pose_key(id).map(|k| k.t), db.pose_key(id).map(|k| k.t));
        let shift = ta.zip(tb).map(|(x, y)| y - x);
        if shift.is_none_or(|s| s.abs() > 1e-5) {
            events.push(EventShift { event: format!("key:{id}"), subject: id.clone(), t_a: ta, t_b: tb, shift_s: shift });
        }
    }
    let watch = Watch { landmarks: vec!["@default".into(), "root".into()], controls: Vec::new(), region: None };
    let ea = detect_events(a, &derivatives(a, &watch, &TrailFrame::World {})?, th);
    let eb = detect_events(b, &derivatives(b, &watch, &TrailFrame::World {})?, th);
    // Events are matched by (beat, subject, kind, order within the beat), never by absolute time: the
    // same move made at another time is one event that shifted, not one removed and one added.
    let order_keys = |evs: &[crate::derivative::MotionEvent]| -> Vec<(String, String, String, usize)> {
        let mut count: BTreeMap<(String, String, String), usize> = BTreeMap::new();
        let mut idx: Vec<usize> = (0..evs.len()).collect();
        idx.sort_by(|&i, &j| evs[i].t.total_cmp(&evs[j].t));
        let mut out = vec![(String::new(), String::new(), String::new(), 0usize); evs.len()];
        for i in idx {
            let e = &evs[i];
            let k = (e.context.beat.id.clone(), e.subject.clone(), format!("{:?}", e.kind));
            let n = count.entry(k.clone()).or_default();
            out[i] = (k.0, k.1, k.2, *n);
            *n += 1;
        }
        out
    };
    let (ka, kb) = (order_keys(&ea), order_keys(&eb));
    let mut used = vec![false; eb.len()];
    for (i, x) in ea.iter().enumerate() {
        let best = kb.iter().enumerate().find(|(j, k)| !used[*j] && **k == ka[i]).map(|(j, _)| j);
        let name = format!("{}:{}@{}", x.validator, x.subject, ka[i].0);
        match best {
            Some(j) => {
                let y = &eb[j];
                used[j] = true;
                if (y.t - x.t).abs() > 1e-4 {
                    events.push(EventShift { event: name, subject: x.subject.clone(), t_a: Some(x.t), t_b: Some(y.t), shift_s: Some(y.t - x.t) });
                }
            }
            None => events.push(EventShift { event: name, subject: x.subject.clone(), t_a: Some(x.t), t_b: None, shift_s: None }),
        }
    }
    for (j, y) in eb.iter().enumerate() {
        if !used[j] {
            events.push(EventShift {
                event: format!("{}:{}@{}", y.validator, y.subject, kb[j].0),
                subject: y.subject.clone(),
                t_a: None,
                t_b: Some(y.t),
                shift_s: None,
            });
        }
    }
    let peaks = |s: &SampleSet| -> Result<BTreeMap<(String, String, &'static str), f32>> {
        let mut m = BTreeMap::new();
        let t = s.times_of(Which::Grid);
        for lm in resolve_landmarks(s.compiled().articulation(), &["@default".to_string()])? {
            let p = s.positions(Which::Grid, &lm, &TrailFrame::World {})?;
            let v = diff1(&p, s.step);
            for beat in &s.declarations().beats {
                let idx: Vec<usize> = (0..t.len()).filter(|&i| t[i] >= beat.from_s - 1e-6 && t[i] <= beat.to_s + 1e-6).collect();
                if let Some(&k) = idx.iter().max_by(|&&i, &&j| v[i].length().total_cmp(&v[j].length()).then(j.cmp(&i))) {
                    if v[k].length() > 1e-6 {
                        m.insert((lm.clone(), beat.id.clone(), "peak"), t[k]);
                    }
                }
                if let Some(&k) = idx.iter().max_by(|&&i, &&j| p[i].y.total_cmp(&p[j].y).then(j.cmp(&i))) {
                    let flat = idx.iter().all(|&i| (p[i].y - p[k].y).abs() < 1e-6);
                    if !flat {
                        m.insert((lm.clone(), beat.id.clone(), "apex"), t[k]);
                    }
                }
            }
        }
        Ok(m)
    };
    let (pa, pb) = (peaks(a)?, peaks(b)?);
    for (key, ta) in &pa {
        if let Some(tb) = pb.get(key) {
            if (tb - ta).abs() > 1e-4 {
                events.push(EventShift {
                    event: format!("{}:{}@{}", key.2, key.0, key.1),
                    subject: key.0.clone(),
                    t_a: Some(*ta),
                    t_b: Some(*tb),
                    shift_s: Some(tb - ta),
                });
            }
        }
    }

    // Contacts.
    let (ca, cb) = (contacts(a, None, th)?, contacts(b, None, th)?);
    let mut contact_changes = Vec::new();
    for sa in &ca.supports {
        let Some(sb) = cb.supports.iter().find(|s| s.effector == sa.effector) else { continue };
        let status = |s: &crate::contact::ContactSpan| serde_json::to_value(s.status).ok().and_then(|v| v.as_str().map(str::to_string));
        for k in 0..sa.spans.len().max(sb.spans.len()) {
            match (sa.spans.get(k), sb.spans.get(k)) {
                (Some(x), Some(y)) if x.status != y.status => {
                    contact_changes.push(ContactChange { support: sa.effector.clone(), change: "status".into(), a: status(x), b: status(y) })
                }
                (Some(x), None) => contact_changes.push(ContactChange {
                    support: sa.effector.clone(),
                    change: "disappears".into(),
                    a: Some(format!("{:.3}..{:.3}", x.from_s, x.to_s)),
                    b: None,
                }),
                (None, Some(y)) => contact_changes.push(ContactChange {
                    support: sa.effector.clone(),
                    change: "appears".into(),
                    a: None,
                    b: Some(format!("{:.3}..{:.3}", y.from_s, y.to_s)),
                }),
                _ => {}
            }
        }
    }

    // Rhythm and signals.
    let mut rhythm_deltas = Vec::new();
    let mut signals = Vec::new();
    if opts.rhythm {
        let ra = rhythm_signals(&rhythm(a, &RhythmOptions::default(), th)?, da);
        let rb = rhythm_signals(&rhythm(b, &RhythmOptions::default(), th)?, db);
        let min = th.get(SIGNAL_CHANGE_MIN);
        let key = |s: &crate::package::Signal| (s.name.clone(), s.subject.clone());
        let ma: BTreeMap<(String, String), f32> = ra.iter().map(|s| (key(s), s.value)).collect();
        let mb: BTreeMap<(String, String), f32> = rb.iter().map(|s| (key(s), s.value)).collect();
        let mut all: Vec<&(String, String)> = ma.keys().chain(mb.keys()).collect();
        all.sort();
        all.dedup();
        for k in all {
            let (x, y) = (ma.get(k).copied(), mb.get(k).copied());
            let moved = match (x, y) {
                (Some(x), Some(y)) => (y - x).abs() > min * x.abs().max(1e-6),
                _ => true,
            };
            if moved {
                signals.push(SignalChange { name: k.0.clone(), subject: k.1.clone(), a: x, b: y });
                if matches!(k.0.as_str(), "hold.length" | "move.count" | "peak.speed" | "onset.lag" | "follower.lag") {
                    rhythm_deltas.push(RhythmDelta { part: k.1.clone(), signal: k.0.clone(), a: x, b: y });
                }
            }
        }
    }
    let diagnostics = if opts.diagnostics { Some(delta(&diagnose(a, th)?, &diagnose(b, th)?)) } else { None };

    // Attribution through recorded origins and the IR diff.
    let mut changed: Vec<String> = Vec::new();
    for addr in elements.added.iter().map(|e| &e.element).chain(elements.removed.iter().map(|e| &e.element)).chain(elements.changed.iter().map(|c| &c.element))
    {
        if let Some(id) = element_id(addr) {
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
    }
    let retimed: Vec<(String, f32)> = elements
        .changed
        .iter()
        .filter(|c| c.element.starts_with("beat:") && c.fields.iter().any(|f| f == "duration" || f == "warp"))
        .filter_map(|c| element_id(&c.element))
        .filter_map(|id| da.beat(&id).map(|bt| (id.clone(), bt.from_s)))
        .collect();
    let mut attribution = Vec::new();
    let mut unattributed = Vec::new();
    for ld in &landmarks {
        for iv in &ld.intervals {
            let label = format!("{}@[{:.3},{:.3}]", ld.landmark, iv[0], iv[1]);
            let worst = pairs
                .iter()
                .filter(|(t, _, _)| *t >= iv[0] - 1e-6 && *t <= iv[1] + 1e-6)
                .map(|(t, _, _)| *t)
                .min_by(|x, y| (x - ld.max_t).abs().total_cmp(&(y - ld.max_t).abs()))
                .unwrap_or(iv[0]);
            let worst = if ld.max_t >= iv[0] - 1e-6 && ld.max_t <= iv[1] + 1e-6 { ld.max_t } else { worst };
            let mut cands: Vec<String> = Vec::new();
            let add = |v: Vec<String>, cands: &mut Vec<String>| {
                for e in v {
                    if !cands.contains(&e) {
                        cands.push(e);
                    }
                }
            };
            for (s, t) in [(a, Some(worst)), (b, map_time(a, b, opts.align, worst))] {
                let Some(t) = t else { continue };
                let c = s.compiled();
                let channels = driving_channels(c.articulation(), c.rig(), &ld.landmark);
                let keys = keys_either_side(s.declarations(), &channels, t);
                let sources: Vec<String> = keys.iter().filter_map(|k| s.declarations().pose_key(k).map(|p| p.source.clone())).collect();
                let layers: Vec<String> = keys.iter().filter_map(|k| s.declarations().pose_key(k).map(|p| p.layer.clone())).collect();
                add(keys, &mut cands);
                add(sources, &mut cands);
                add(layers, &mut cands);
                if ld.landmark != "root" {
                    if let Ok(ex) = thrum_gen_perform::explain_landmark(c, &ld.landmark, t) {
                        add(ex.contributions.iter().filter_map(|k| k.origin.as_ref().map(|o| o.element.clone())).collect(), &mut cands);
                    }
                    if let Some(own) = landmark_bone(c.articulation(), &ld.landmark).and_then(|bn| owning_control(c.articulation(), &bn)) {
                        add(s.declarations().dynamics.iter().filter(|d| d.target == own.id).map(|d| d.id.clone()).collect(), &mut cands);
                    }
                }
            }
            let mut found: Vec<String> = cands.into_iter().filter(|e| changed.contains(e)).collect();
            for (beat, start) in &retimed {
                if *start <= iv[1] + 1e-6 && !found.contains(beat) {
                    found.push(beat.clone());
                }
            }
            if found.is_empty() {
                unattributed.push(label);
            } else {
                attribution.push(DiffAttribution { difference: label, elements: found, basis: "origins+diff".into() });
            }
        }
    }
    let identical = elements.is_empty() && duration_delta == 0.0 && landmarks.iter().all(|x| x.max_m == 0.0);
    Ok(MotionDiff {
        a: a.performance().id.clone(),
        b: b.performance().id.clone(),
        align: opts.align,
        duration_delta,
        elements,
        landmarks,
        events,
        contacts: contact_changes,
        deformation: Vec::new(),
        rhythm: rhythm_deltas,
        attribution,
        unattributed,
        unmatched_beats,
        diagnostics,
        signals,
        identical,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RevisionExplains {
    pub revision: RevisionId,
    /// RMS landmark difference of this revision applied alone to `a`, over the total.
    pub explains: f32,
    #[serde(rename = "rms_L")]
    pub rms_l: f32,
}

fn total_rms(d: &MotionDiff) -> f32 {
    d.landmarks.iter().map(|x| x.rms_l).sum()
}

/// Ablation by revision (section 8.1, `attribute: "ablation"`): each revision on `branch` after
/// revision `a` is applied alone to the performance at `a`, compiled with `recompile`, and its
/// RMS difference listed against the total difference between `a` and the branch head. Exact
/// for one revision, not additive across several.
pub fn ablation_explains(
    doc: &PerformanceDocument,
    a: &RevisionId,
    branch: &str,
    request: &SampleRequest,
    recompile: &dyn Fn(&Performance) -> Result<CompiledPerformance>,
) -> Result<Vec<RevisionExplains>> {
    let chain = thrum_gen_core::revlog::effective_chain(&doc.log, branch, thrum_gen_motion::LOG_PREFIX)?;
    let ids: Vec<&RevisionId> = chain.iter().map(|&i| &doc.log.revisions[i].id).collect();
    let start = if a.is_root() {
        0
    } else {
        ids.iter().position(|x| *x == a).map(|p| p + 1).ok_or_else(|| {
            OntogenError::new("observe.lineage", format!("`{a}` is not on the chain of branch `{branch}`"))
                .subject(a.as_str())
                .hint("ablation needs revisions on one lineage")
        })?
    };
    let base = crate::critique::performance_at(doc, a)?;
    let head = thrum_gen_motion::resolve(doc, branch)?;
    let opts = DiffOptions { diagnostics: false, rhythm: false, ..Default::default() };
    let set_of = |p: Performance| -> Result<SampleSet> {
        let c = recompile(&p)?;
        let mut req = request.clone();
        req.to = req.to.min(c.duration());
        sample_set_shared(Arc::new(p), Arc::new(c), &req)
    };
    let sa = set_of(base.clone())?;
    let total = total_rms(&diff_motion(&sa, &set_of(head)?, &opts)?).max(1e-9);
    let mut out = Vec::new();
    for &i in &chain[start..] {
        let rev = &doc.log.revisions[i];
        let mut p = base.clone();
        let mut ok = true;
        for op in &rev.expanded {
            if apply_primitive(&mut p, op).is_err() {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        let d = diff_motion(&sa, &set_of(p)?, &opts)?;
        let r = total_rms(&d);
        out.push(RevisionExplains { revision: rev.id.clone(), explains: r / total, rms_l: r });
    }
    Ok(out)
}
