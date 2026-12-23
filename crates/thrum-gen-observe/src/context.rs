//! What the analyses read from the document: the declarations of a performance (beats, layers,
//! sources, pose keys, constraints, exceptions, dynamics, limit policies) resolved to seconds on
//! the compiled timeline, and the questions asked of the articulation (which control owns a
//! bone, which channels drive a landmark, what a subject belongs to).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{
    ConstraintSpec, Ease, EmotionKey, ExceptionKind, Interp, LayerMode, LimitMode, MotionLevel, Performance, PoseRole, Source, Span, TimeRef, Timeline,
};
use thrum_gen_perform::{CompiledPerformance, Window};
use thrum_gen_rig::{match_channels, match_controls, Articulation, Control, ControlKind, LandmarkDef, Unit, UNBOUNDED};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BeatInfo {
    pub id: String,
    pub label: String,
    pub from_s: f32,
    pub to_s: f32,
    pub purpose: String,
    pub emotion: Option<EmotionKey>,
    pub warp: Ease,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoseKeyInfo {
    pub id: String,
    pub source: String,
    pub layer: String,
    pub t: f32,
    pub at: TimeRef,
    pub role: PoseRole,
    pub interp: Interp,
    /// True when the key leaves toward the next with a `step`.
    pub step: bool,
    pub values: BTreeMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackKeyInfo {
    pub source: String,
    pub layer: String,
    /// The track's channel or pattern as authored.
    pub channel: String,
    pub t: f32,
    pub at: TimeRef,
    pub value: f32,
    pub step: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub id: String,
    pub kind: String,
    pub layer: String,
    pub from_s: f32,
    pub to_s: f32,
    pub blend_in: f32,
    pub blend_out: f32,
    /// Channels it names (pose channels, matched track patterns, cycle channels).
    pub channels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayerInfo {
    pub id: String,
    pub label: String,
    pub mode: LayerMode,
    pub level: MotionLevel,
    pub mute: bool,
    pub mask: Vec<String>,
    /// The constant weight when the weight is unkeyed or a single key; `None` when it varies.
    pub weight: Option<f32>,
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConstraintInfo {
    pub id: String,
    /// `plant`, `reach`, `look_at`, `keep`, `balance`, `aim` or `level`.
    pub kind: String,
    pub spec: ConstraintSpec,
    pub span: Span,
    pub from_s: f32,
    pub to_s: f32,
    pub blend_in: f32,
    pub blend_out: f32,
    pub weight: f32,
    pub priority: i32,
    pub tolerance: f32,
    /// Effector controls a plant or reach names (selectors expanded).
    pub effectors: Vec<String>,
}

impl ConstraintInfo {
    /// Effective weight at `t`: the weight times the blend window.
    pub fn effective(&self, t: f32) -> f32 {
        let w = Window::new(self.from_s, self.to_s, self.blend_in, self.blend_out).weight(t);
        if w == 0.0 {
            0.0
        } else {
            self.weight * w
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExceptionInfo {
    pub id: String,
    pub kind: ExceptionKind,
    pub subjects: Vec<String>,
    pub from_s: f32,
    pub to_s: f32,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DynamicInfo {
    pub id: String,
    pub target: String,
    pub level: MotionLevel,
    pub frequency_hz: f32,
    pub damping: f32,
    pub gain: f32,
    pub from_s: f32,
    pub to_s: f32,
}

/// A leap source with its planned take-off and landing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeapInfo {
    pub id: String,
    pub takeoff: f32,
    /// The first touch-down after take-off (the take-off when the plan has none).
    pub landing: f32,
    pub hang: f32,
    /// From the first support leaving to the take-off.
    pub takeoff_phase: [f32; 2],
    /// From the first touch-down to 0.15 s after the last landing touch-down.
    pub landing_phase: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LimitInfo {
    pub id: String,
    pub channels: Vec<String>,
    pub mode: LimitMode,
    pub window: Option<(f32, f32)>,
}

/// The declarations of a performance on its compiled timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Declarations {
    pub performance: String,
    pub duration: f32,
    pub looping: bool,
    pub fps: Option<f32>,
    pub beats: Vec<BeatInfo>,
    pub layers: Vec<LayerInfo>,
    pub sources: Vec<SourceInfo>,
    pub pose_keys: Vec<PoseKeyInfo>,
    pub track_keys: Vec<TrackKeyInfo>,
    pub constraints: Vec<ConstraintInfo>,
    pub exceptions: Vec<ExceptionInfo>,
    pub dynamics: Vec<DynamicInfo>,
    pub limits: Vec<LimitInfo>,
    pub leaps: Vec<LeapInfo>,
    /// Times where a value jumps by a `step` leave: (time of the next key, element that steps).
    pub step_boundaries: Vec<(f32, String)>,
}

fn is_step(i: &Interp) -> bool {
    matches!(i, Interp::Step {})
}

fn span_or_all(timeline: &Timeline, span: &Option<Span>) -> Result<(f32, f32)> {
    match span {
        Some(s) => timeline.span(s),
        None => Ok((0.0, timeline.total)),
    }
}

impl Declarations {
    /// Resolve the declarations of `perf` on the timeline of `compiled`, which must have been
    /// compiled from it (`observe.mismatch` when the beats differ).
    pub fn new(perf: &Performance, compiled: &CompiledPerformance) -> Result<Declarations> {
        let timeline = compiled.timeline();
        let art = compiled.articulation();
        let ids: Vec<&str> = perf.timing.beats.iter().map(|b| b.id.as_str()).collect();
        let resolved: Vec<&str> = timeline.beats.iter().map(|b| b.id.as_str()).collect();
        if ids != resolved {
            return Err(OntogenError::new("observe.mismatch", "the compiled performance was not compiled from this performance")
                .subjects(ids.iter().map(|s| s.to_string()))
                .hint("compile the performance being analysed and pass both together"));
        }
        let snap = if perf.timing.snap { perf.timing.fps } else { None };
        let key_time = |r: &TimeRef| -> Result<f32> {
            let t = timeline.seconds(r)?;
            Ok(match snap {
                Some(f) if f > 0.0 => ((t as f64 * f as f64).round() / f as f64) as f32,
                _ => t,
            })
        };
        let beats = perf
            .timing
            .beats
            .iter()
            .zip(&timeline.beats)
            .map(|(b, r)| BeatInfo {
                id: b.id.clone(),
                label: b.label.clone(),
                from_s: r.start,
                to_s: r.start + r.duration,
                purpose: b.purpose.clone(),
                emotion: b.emotion.clone(),
                warp: r.warp.clone(),
            })
            .collect();
        let mut layers = Vec::new();
        let mut sources = Vec::new();
        let mut pose_keys = Vec::new();
        let mut track_keys = Vec::new();
        let mut step_boundaries = Vec::new();
        for l in &perf.layers {
            let weight = match l.weight.keys.len() {
                0 => Some(1.0),
                1 => Some(l.weight.keys[0].value),
                _ => None,
            };
            layers.push(LayerInfo {
                id: l.id.clone(),
                label: l.label.clone(),
                mode: l.mode,
                level: l.level,
                mute: l.mute,
                mask: l.mask.clone(),
                weight,
                sources: l.sources.iter().map(|s| s.id().to_string()).collect(),
            });
            for s in &l.sources {
                let (from_s, to_s, blend_in, blend_out) = match s.span_fields() {
                    Some((span, bi, bo)) => {
                        let (a, b) = span_or_all(timeline, span)?;
                        (a, b, bi, bo)
                    }
                    None => (0.0, timeline.total, 0.0, 0.0),
                };
                let mut channels: BTreeSet<String> = BTreeSet::new();
                match s {
                    Source::Poses(p) => {
                        let mut keys: Vec<PoseKeyInfo> = Vec::new();
                        for k in &p.keys {
                            channels.extend(k.pose.keys().cloned());
                            keys.push(PoseKeyInfo {
                                id: k.id.clone(),
                                source: p.id.clone(),
                                layer: l.id.clone(),
                                t: key_time(&k.at)?,
                                at: k.at.clone(),
                                role: k.role,
                                interp: k.interp.clone(),
                                step: is_step(&k.interp),
                                values: k.pose.clone(),
                            });
                        }
                        keys.sort_by(|a, b| a.t.total_cmp(&b.t));
                        for w in keys.windows(2) {
                            if w[0].step {
                                step_boundaries.push((w[1].t, w[0].id.clone()));
                            }
                        }
                        pose_keys.extend(keys);
                    }
                    Source::Keys(k) => {
                        for (pattern, track) in &k.tracks {
                            channels.extend(match_channels(art, pattern));
                            let mut list = Vec::new();
                            for key in &track.keys {
                                list.push(TrackKeyInfo {
                                    source: k.id.clone(),
                                    layer: l.id.clone(),
                                    channel: pattern.clone(),
                                    t: key_time(&key.at)?,
                                    at: key.at.clone(),
                                    value: key.value,
                                    step: is_step(&key.interp),
                                });
                            }
                            list.sort_by(|a, b| a.t.total_cmp(&b.t));
                            for w in list.windows(2) {
                                if w[0].step && w[0].value != w[1].value {
                                    step_boundaries.push((w[1].t, k.id.clone()));
                                }
                            }
                            track_keys.extend(list);
                        }
                    }
                    Source::Cycle(c) => {
                        for p in &c.channels {
                            channels.extend(match_channels(art, p));
                        }
                    }
                    Source::Legacy(_) => channels.extend(match_channels(art, "joint:*")),
                    _ => {}
                }
                sources.push(SourceInfo {
                    id: s.id().to_string(),
                    kind: s.kind_name().to_string(),
                    layer: l.id.clone(),
                    from_s,
                    to_s,
                    blend_in,
                    blend_out,
                    channels: channels.into_iter().collect(),
                });
            }
        }
        pose_keys.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.id.cmp(&b.id)));
        track_keys.sort_by(|a, b| a.t.total_cmp(&b.t).then(a.source.cmp(&b.source)));
        step_boundaries.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut constraints = Vec::new();
        for c in &perf.constraints {
            let (from_s, to_s) = timeline.span(&c.span)?;
            let (kind, effectors) = match &c.spec {
                ConstraintSpec::Plant { effector, .. } => ("plant", effectors_of(art, effector)),
                ConstraintSpec::Reach { effector, .. } => ("reach", effectors_of(art, effector)),
                ConstraintSpec::LookAt { .. } => ("look_at", Vec::new()),
                ConstraintSpec::Keep { .. } => ("keep", Vec::new()),
                ConstraintSpec::Balance { .. } => ("balance", Vec::new()),
                ConstraintSpec::Aim { .. } => ("aim", Vec::new()),
                ConstraintSpec::Level { .. } => ("level", Vec::new()),
                ConstraintSpec::Rest { .. } => ("rest", Vec::new()),
            };
            constraints.push(ConstraintInfo {
                id: c.id.clone(),
                kind: kind.to_string(),
                spec: c.spec.clone(),
                span: c.span.clone(),
                from_s,
                to_s,
                blend_in: c.blend_in.max(0.0),
                blend_out: c.blend_out.max(0.0),
                weight: c.weight,
                priority: c.priority,
                tolerance: c.tolerance,
                effectors,
            });
        }
        let mut exceptions = Vec::new();
        for e in compiled.exceptions() {
            let (from_s, to_s) = timeline.span(&e.span)?;
            exceptions.push(ExceptionInfo { id: e.id.clone(), kind: e.kind, subjects: e.subjects.clone(), from_s, to_s, reason: e.reason.clone() });
        }
        let mut dynamics = Vec::new();
        for d in &perf.dynamics {
            let (from_s, to_s) = span_or_all(timeline, &d.span)?;
            dynamics.push(DynamicInfo {
                id: d.id.clone(),
                target: d.target.clone(),
                level: d.level,
                frequency_hz: d.frequency_hz,
                damping: d.damping,
                gain: d.gain,
                from_s,
                to_s,
            });
        }
        let mut limits = Vec::new();
        for p in &perf.policies.limits {
            let window = match &p.span {
                Some(s) => Some(timeline.span(s)?),
                None => None,
            };
            let mut channels = BTreeSet::new();
            for pat in &p.channels {
                channels.extend(match_channels(art, pat));
            }
            limits.push(LimitInfo { id: p.id.clone(), channels: channels.into_iter().collect(), mode: p.mode.clone(), window });
        }
        let mut leaps = Vec::new();
        for s in perf.sources() {
            let Source::Leap(lp) = s else { continue };
            let Ok(takeoff) = timeline.seconds_unchecked(&lp.takeoff) else { continue };
            let feet: Vec<&thrum_gen_locomotion::Footfall> = compiled.plan(&lp.id).map(|p| p.footfalls.iter().collect()).unwrap_or_default();
            let first_off = feet.iter().map(|f| f.lift_off).filter(|&x| x <= takeoff + 1e-4).fold(takeoff, f32::min);
            let downs: Vec<f32> = feet.iter().map(|f| f.touch_down).filter(|&x| x > takeoff + 1e-4).collect();
            let landing = downs.iter().copied().fold(f32::INFINITY, f32::min);
            let landing = if landing.is_finite() { landing } else { takeoff };
            let last_down = downs.iter().copied().fold(landing, f32::max);
            leaps.push(LeapInfo {
                id: lp.id.clone(),
                takeoff,
                landing,
                hang: lp.hang,
                takeoff_phase: [first_off, takeoff],
                landing_phase: [landing, last_down + 0.15],
            });
        }
        Ok(Declarations {
            performance: perf.id.clone(),
            duration: timeline.total,
            looping: perf.timing.looping,
            fps: perf.timing.fps,
            beats,
            layers,
            sources,
            pose_keys,
            track_keys,
            constraints,
            exceptions,
            dynamics,
            limits,
            leaps,
            step_boundaries,
        })
    }

    /// The beat holding `t` and the linear fraction of `t` across it.
    pub fn beat_at(&self, t: f32) -> Option<(&BeatInfo, f32)> {
        let b = self.beats.iter().find(|b| t < b.to_s).or(self.beats.last())?;
        let d = (b.to_s - b.from_s).max(1e-9);
        Some((b, ((t - b.from_s) / d).clamp(0.0, 1.0)))
    }

    /// Ids of the beats an interval touches (one beat for a zero-length interval).
    pub fn beats_touching(&self, from: f32, to: f32) -> Vec<String> {
        if to <= from {
            return self.beat_at(from).map(|(b, _)| vec![b.id.clone()]).unwrap_or_default();
        }
        let out: Vec<String> = self.beats.iter().filter(|b| b.from_s < to && b.to_s > from).map(|b| b.id.clone()).collect();
        if out.is_empty() {
            self.beat_at(from).map(|(b, _)| vec![b.id.clone()]).unwrap_or_default()
        } else {
            out
        }
    }

    pub fn beat(&self, id: &str) -> Option<&BeatInfo> {
        self.beats.iter().find(|b| b.id == id)
    }

    pub fn pose_key(&self, id: &str) -> Option<&PoseKeyInfo> {
        self.pose_keys.iter().find(|k| k.id == id)
    }

    pub fn constraint(&self, id: &str) -> Option<&ConstraintInfo> {
        self.constraints.iter().find(|c| c.id == id)
    }

    /// The nearest pose keys at or before `t` and after `t`, among those naming one of
    /// `channels` (every key when `channels` is empty).
    pub fn keys_around(&self, t: f32, channels: &[String]) -> (Option<&PoseKeyInfo>, Option<&PoseKeyInfo>) {
        let names = |k: &PoseKeyInfo| channels.is_empty() || channels.iter().any(|c| k.values.contains_key(c));
        let before = self.pose_keys.iter().rfind(|k| k.t <= t + 1e-6 && names(k));
        let after = self.pose_keys.iter().find(|k| k.t > t + 1e-6 && names(k));
        (before, after)
    }

    /// The sources that write `channel`, in layer order.
    pub fn sources_writing(&self, channel: &str) -> Vec<String> {
        self.sources.iter().filter(|s| s.channels.iter().any(|c| c == channel)).map(|s| s.id.clone()).collect()
    }

    /// Layers with a source active at `t`.
    pub fn active_layers(&self, t: f32) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in &self.sources {
            if t >= s.from_s - 1e-6 && t <= s.to_s + 1e-6 && !out.contains(&s.layer) {
                out.push(s.layer.clone());
            }
        }
        out
    }

    /// The limit mode in force for `channel` at `t`: the last matching policy whose span holds
    /// `t`, else clamp.
    pub fn limit_mode(&self, channel: &str, t: f32) -> LimitMode {
        let mut mode = LimitMode::Clamp {};
        for p in &self.limits {
            let active = p.window.is_none_or(|(a, b)| t >= a && t <= b);
            if active && p.channels.iter().any(|c| c == channel) {
                mode = p.mode.clone();
            }
        }
        mode
    }
}

fn effectors_of(art: &Articulation, selector: &str) -> Vec<String> {
    match_controls(art, selector).into_iter().filter(|id| art.control(id).is_some_and(|c| c.kind == ControlKind::Effector)).collect()
}

// ------------------------------------------------------------------ the body

/// The control that owns a bone for analysis: a body, chain, orient, effector or gaze control
/// whose bones contain it, else its `joint:` control.
pub fn owning_control<'a>(art: &'a Articulation, bone: &str) -> Option<&'a Control> {
    let rank = |k: ControlKind| match k {
        ControlKind::Body => 0,
        ControlKind::Chain => 1,
        ControlKind::Orient => 2,
        ControlKind::Effector => 3,
        ControlKind::Gaze => 4,
        _ => 9,
    };
    art.controls.iter().filter(|c| c.bones.iter().any(|b| b == bone)).min_by(|a, b| rank(a.kind).cmp(&rank(b.kind)).then(a.id.cmp(&b.id)))
}

/// The bone a landmark rides on (`None` for the centre of mass and unknown names).
pub fn landmark_bone(art: &Articulation, name: &str) -> Option<String> {
    match art.landmarks.get(name) {
        Some(LandmarkDef::Bone(b)) => Some(b.bone.clone()),
        Some(LandmarkDef::Com(_)) => None,
        None => name.strip_prefix("bone:").map(str::to_string),
    }
}

/// Bones from `bone` up to the rig root, `bone` first.
pub fn bone_ancestry(rig: &thrum_gen_core::RigData, bone: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = rig.bones.iter().position(|b| b.id == bone);
    let mut guard = 0;
    while let Some(i) = at {
        guard += 1;
        if guard > rig.bones.len() + 1 {
            break;
        }
        out.push(rig.bones[i].id.clone());
        at = rig.bones[i].parent.map(|p| p as usize);
    }
    out
}

/// What a subject id belongs to, for exception coverage: the id itself, its control (for a
/// channel, a tip or a landmark's bone) and `body` for the centre of mass.
pub fn subject_owners(art: &Articulation, subject: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    out.insert(subject.to_string());
    if let Some((control, _)) = subject.rsplit_once(':') {
        if art.control(control).is_some() && !subject.starts_with("bone:") {
            out.insert(control.to_string());
        }
    }
    if let Some(chain) = subject.strip_suffix(".tip") {
        out.insert(chain.to_string());
    }
    if subject == "com" {
        out.insert("body".to_string());
    }
    if let Some(bone) = landmark_bone(art, subject) {
        for c in art.controls.iter().filter(|c| c.bones.contains(&bone)) {
            out.insert(c.id.clone());
        }
    }
    out
}

/// True when a subject of a finding or event is named by an exception's subjects (empty
/// subjects name the whole body).
pub fn subject_matches(art: &Articulation, subjects: &[String], exception_subjects: &[String]) -> bool {
    if exception_subjects.is_empty() {
        return true;
    }
    subjects.iter().any(|s| {
        let owners = subject_owners(art, s);
        exception_subjects.iter().any(|e| owners.contains(e))
    })
}

/// The width of a channel's range for normalisation: `max - min`, or a stand-in for
/// unbounded components (360 degrees, one reference length, 2 range units).
pub fn channel_range(art: &Articulation, channel: &str) -> f32 {
    let Some((_, k)) = art.channel(channel) else { return 1.0 };
    let w = k.max - k.min;
    if k.max.abs() < UNBOUNDED * 0.5 && k.min.abs() < UNBOUNDED * 0.5 && w.is_finite() && w > 1e-9 {
        return w;
    }
    match k.unit {
        Unit::Deg => 360.0,
        Unit::Metres => art.reference_length.max(1e-6),
        Unit::Len => 2.0,
        Unit::Range | Unit::Unit => 2.0,
    }
}

/// Every channel of a control.
pub fn control_channels(art: &Articulation, control: &str) -> Vec<String> {
    art.control(control).map(|c| c.components.iter().map(|k| format!("{}:{}", c.id, k.name)).collect()).unwrap_or_default()
}

/// Channels that can move a subject: the controls on its bone's ancestry plus `root`, `body`
/// and `attitude`; every channel for the centre of mass; the channel itself for a channel.
pub fn driving_channels(art: &Articulation, rig: &thrum_gen_core::RigData, subject: &str) -> Vec<String> {
    if art.channel(subject).is_some() {
        return vec![subject.to_string()];
    }
    if art.control(subject).is_some() && !art.landmarks.contains_key(subject) {
        return control_channels(art, subject);
    }
    let mut controls: BTreeSet<String> = ["root", "body", "attitude"].iter().map(|s| s.to_string()).collect();
    match landmark_bone(art, subject) {
        Some(bone) => {
            let chain = bone_ancestry(rig, &bone);
            for c in &art.controls {
                if c.bones.iter().any(|b| chain.contains(b)) {
                    controls.insert(c.id.clone());
                }
            }
            if let Some(chain) = subject.strip_suffix(".tip") {
                controls.insert(chain.to_string());
            }
            if art.control(subject).is_some() {
                controls.insert(subject.to_string());
            }
        }
        None => {
            for c in &art.controls {
                controls.insert(c.id.clone());
            }
        }
    }
    controls.iter().flat_map(|c| control_channels(art, c)).collect()
}

/// The nearest ancestor control of a control: the owner of the parent bone of its first
/// bone, skipping bones it owns itself. `None` means the root frame.
pub fn parent_control(art: &Articulation, rig: &thrum_gen_core::RigData, control: &str) -> Option<(String, String)> {
    let c = art.control(control)?;
    let first = c.bones.first()?;
    let chain = bone_ancestry(rig, first);
    for bone in chain.iter().skip(1) {
        if c.bones.contains(bone) {
            continue;
        }
        if let Some(owner) = owning_control(art, bone) {
            if owner.id != control {
                return Some((owner.id.clone(), bone.clone()));
            }
        }
    }
    None
}

/// Landmark ids from ids and `@group` selectors. `@default` is `head`, `body`, `com`, every
/// effector and every chain tip; a group yields the landmarks of its controls (an effector's
/// contact point, a chain's tip, an orient's bone). Unknown names are `observe.unknown_landmark`.
pub fn resolve_landmarks(art: &Articulation, selectors: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let push = |s: String, out: &mut Vec<String>| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for sel in selectors {
        if sel == "root" {
            push(sel.clone(), &mut out);
        } else if sel == "@default" {
            for n in ["head", "body", "com"] {
                if art.landmarks.contains_key(n) {
                    push(n.to_string(), &mut out);
                }
            }
            for c in art.controls.iter().filter(|c| c.kind == ControlKind::Effector) {
                if art.landmarks.contains_key(&c.id) {
                    push(c.id.clone(), &mut out);
                }
            }
            for ch in &art.chains {
                let tip = format!("{}.tip", ch.control);
                if art.landmarks.contains_key(&tip) {
                    push(tip, &mut out);
                }
            }
        } else if let Some(group) = sel.strip_prefix('@') {
            let ids = art.group(group);
            if ids.is_empty() {
                return Err(unknown_landmark(sel));
            }
            for id in ids {
                let Some(c) = art.control(id) else { continue };
                let tip = format!("{id}.tip");
                if c.kind == ControlKind::Effector && art.landmarks.contains_key(id) {
                    push(id.clone(), &mut out);
                } else if art.landmarks.contains_key(&tip) {
                    push(tip, &mut out);
                } else if let Some(b) = c.bones.last() {
                    push(format!("bone:{b}"), &mut out);
                }
            }
        } else if art.landmarks.contains_key(sel) {
            push(sel.clone(), &mut out);
        } else {
            return Err(unknown_landmark(sel));
        }
    }
    Ok(out)
}

pub(crate) fn unknown_landmark(name: &str) -> OntogenError {
    OntogenError::new("observe.unknown_landmark", format!("the body has no landmark `{name}`"))
        .subject(name)
        .hint("use a landmark id of the articulation, `root`, or an `@group` selector")
}

/// Channel ids from control and channel ids; unknown names are `observe.unknown_channel`.
pub fn resolve_channels(art: &Articulation, names: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if art.channel(n).is_some() {
            if !out.contains(n) {
                out.push(n.clone());
            }
        } else if art.control(n).is_some() {
            for c in control_channels(art, n) {
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        } else {
            return Err(OntogenError::new("observe.unknown_channel", format!("the body has no control or channel `{n}`"))
                .subject(n.as_str())
                .hint("use `<control>:<component>` or a control id of the articulation"));
        }
    }
    Ok(out)
}

/// The support effector whose limb carries a subject: the effector control owning a bone on the
/// subject's bone ancestry (toes and digits belong to the limb they hang from).
pub fn limb_of(art: &Articulation, rig: &thrum_gen_core::RigData, subject: &str) -> Option<String> {
    if let Some((c, _)) = subject.rsplit_once(':') {
        if art.control(c).is_some_and(|x| x.kind == ControlKind::Effector) {
            return Some(c.to_string());
        }
    }
    let bone = landmark_bone(art, subject)?;
    for b in bone_ancestry(rig, &bone) {
        if let Some(c) = art.controls.iter().find(|c| c.kind == ControlKind::Effector && c.bones.contains(&b)) {
            return Some(c.id.clone());
        }
    }
    None
}

/// The control a landmark or channel is reported under: the first body, chain, orient,
/// effector or gaze control on its bone ancestry (a digit reports under its limb).
pub fn group_control(art: &Articulation, rig: &thrum_gen_core::RigData, subject: &str) -> String {
    if let Some((c, _)) = subject.rsplit_once(':') {
        if art.control(c).is_some() && !subject.starts_with("bone:") {
            return c.to_string();
        }
    }
    let Some(bone) = landmark_bone(art, subject) else { return subject.to_string() };
    for b in bone_ancestry(rig, &bone) {
        if let Some(c) = owning_control(art, &b).filter(|c| c.kind != ControlKind::Joint) {
            return c.id.clone();
        }
    }
    subject.to_string()
}

/// Declared contact events: (time, support effector, origin) for every planned touch-down and
/// lift-off and every plant constraint's start and end.
pub fn contact_events(set: &crate::sample::SampleSet) -> Vec<(f32, String, String)> {
    let mut out = Vec::new();
    for pf in crate::contact::plan_footfalls(set.compiled()) {
        let e = pf.element();
        out.push((pf.footfall.touch_down, pf.footfall.support.clone(), e.clone()));
        out.push((pf.footfall.lift_off, pf.footfall.support.clone(), e));
    }
    for c in set.declarations().constraints.iter().filter(|c| c.kind == "plant") {
        for eff in &c.effectors {
            out.push((c.from_s, eff.clone(), c.id.clone()));
            out.push((c.to_s, eff.clone(), c.id.clone()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    out
}

/// The landmarks diagnose watches by default: `head`, `body`, `com`, every effector, every
/// chain tip, every limb tip, and `root`.
pub fn semantic_landmarks(art: &Articulation) -> Vec<String> {
    let mut out = resolve_landmarks(art, &["@default".to_string()]).unwrap_or_default();
    for c in art.controls.iter().filter(|c| c.kind == ControlKind::Effector) {
        let tip = format!("{}.tip", c.node);
        if art.landmarks.contains_key(&tip) && !out.contains(&tip) {
            out.push(tip);
        }
    }
    out.push("root".to_string());
    out
}
