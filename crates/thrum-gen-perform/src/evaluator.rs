//! `thrum_gen_motion::Evaluator` for the verbs that need evaluated values (`key_from_eval`,
//! `realise_gesture`, `bake_dynamic`, `realise_attitude`): each compiles what it needs.

use crate::types::{CompileOptions, Subject};
use crate::util::quat;
use std::collections::BTreeMap;
use thrum_gen_core::{JointKind, OntogenError, Result};
use thrum_gen_motion::{Dynamic, Evaluator, Extrapolate, GestureSource, Interp, Key, Performance, Source, TimeRef, Track};
use thrum_gen_rig::{decompose_swing_twist, expand_attitudes, ControlState};

/// Evaluates for document verbs against one creature.
pub struct SubjectEvaluator<'a> {
    pub subject: Subject<'a>,
}

impl<'a> SubjectEvaluator<'a> {
    pub fn new(subject: Subject<'a>) -> SubjectEvaluator<'a> {
        SubjectEvaluator { subject }
    }
}

impl Evaluator for SubjectEvaluator<'_> {
    fn channel_values_at(&self, performance: &Performance, at: &TimeRef, channels: &[String]) -> Result<BTreeMap<String, f32>> {
        let cp = crate::compile(performance, &self.subject, &CompileOptions::default())?;
        let t = cp.timeline.seconds(at)?;
        let cf = crate::sample_channels(&cp, t);
        let mut out = BTreeMap::new();
        for p in channels {
            for c in thrum_gen_rig::match_channels(&cp.art, p) {
                if let Some(v) = cp.value_of(&cf.values, &c) {
                    out.insert(c, v);
                }
            }
        }
        Ok(out)
    }

    fn gesture_expansion(&self, performance: &Performance, gesture: &GestureSource) -> Result<Vec<Source>> {
        let cp = crate::compile(performance, &self.subject, &CompileOptions::default())?;
        let e = crate::expand(&cp, &gesture.id)
            .ok_or_else(|| OntogenError::new("motion.op", format!("`{}` is not a compiled gesture", gesture.id)).subject(gesture.id.as_str()))?;
        if !e.constraints.is_empty() {
            return Err(OntogenError::new(
                "motion.realise_constraint",
                format!("gesture `{}` expands to a constraint, which a realised source cannot hold", gesture.id),
            )
            .subject(gesture.id.as_str())
            .hint("author the look_at constraint directly instead of realising the gesture"));
        }
        let mut out: Vec<Source> = e.poses.into_iter().map(Source::Poses).collect();
        out.extend(e.leap.map(Source::Leap));
        Ok(out)
    }

    fn dynamic_keys(&self, performance: &Performance, dynamic: &Dynamic, fps: f32) -> Result<BTreeMap<String, Track>> {
        let cp = crate::compile(performance, &self.subject, &CompileOptions::default())?;
        let params = cp
            .followers
            .dynamics
            .iter()
            .find(|d| d.id == dynamic.id)
            .ok_or_else(|| OntogenError::new("motion.op", format!("dynamic `{}` did not bind", dynamic.id)).subject(dynamic.id.as_str()))?
            .clone();
        let n = (cp.duration * fps).round().max(0.0) as usize;
        let mut tracks: BTreeMap<String, Track> = BTreeMap::new();
        for f in 0..=n {
            let t = crate::bake::frame_time(&cp, fps, f, n);
            let at = cp.timeline.to_time_ref(t)?;
            let mut cf = crate::sample_channels(&cp, t);
            let with = crate::solve(&cp, &cf, &[]);
            cf.followers.clear();
            let without = crate::solve(&cp, &cf, &[]);
            for b in &params.bones {
                let b = b.index();
                let bone = &cp.rig.bones[b];
                let rel = |q: [f32; 4]| (quat(bone.bind_local.rotation).inverse() * quat(q)).normalize();
                let (a, k) = (rel(with.pose.locals[b].rotation), rel(without.pose.locals[b].rotation));
                let comps: Vec<(&str, f32)> = match bone.joint.kind {
                    JointKind::Ball => {
                        let (da, dk) = (decompose_swing_twist(a.to_array()), decompose_swing_twist(k.to_array()));
                        vec![("swing.x", da[0] - dk[0]), ("swing.z", da[1] - dk[1]), ("twist", da[2] - dk[2])]
                    }
                    JointKind::Hinge => {
                        let ang = |q: glam::Quat| {
                            let q = if q.w < 0.0 { -q } else { q };
                            (2.0 * q.x.atan2(q.w)).to_degrees()
                        };
                        vec![("rx", ang(a) - ang(k))]
                    }
                    JointKind::Fixed => Vec::new(),
                };
                for (c, v) in comps {
                    let tr = tracks.entry(format!("joint:{}:{c}", bone.id)).or_insert_with(|| Track { keys: Vec::new(), extrapolate: Extrapolate::Hold });
                    tr.keys.push(Key { at: at.clone(), value: v, interp: Interp::Linear {} });
                }
            }
        }
        Ok(tracks)
    }

    fn attitude_expansion(&self, attitude: &BTreeMap<String, f32>) -> Result<BTreeMap<String, f32>> {
        let art = self.subject.articulation;
        let state = ControlState { values: attitude.clone() };
        let expanded = expand_attitudes(art, &state);
        let mut out = BTreeMap::new();
        for (c, v) in &expanded.values {
            let neutral = art.channel(c).map_or(0.0, |(_, k)| k.neutral);
            let d = v - attitude.get(c).copied().unwrap_or(neutral);
            if d != 0.0 {
                out.insert(c.clone(), d);
            }
        }
        Ok(out)
    }
}
