//! Structural validation of a performance without a creature (docs/motion-ir.md section 14).
//!
//! Checks that need resolved times are made when every beat has a fixed duration, so the
//! timeline resolves without planning; with derived beats they are left to compile.

use crate::ir::*;
use crate::scene::validate_scene;
use crate::select::check_pattern;
use crate::style::{check_key, validate_style};
use crate::time::{Anchor, Duration, Ease, Span, TimeRef, Timeline};
use crate::track::{Interp, Tangent, Track};
use crate::util::is_slug;
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::Diagnostic;

/// Largest seed every JSON reader keeps exactly.
pub const MAX_SEED: u64 = 1 << 53;

/// A cycle of the library: its name, declared parameters and whether it takes `channels`.
#[derive(Clone, Copy, Debug)]
pub struct CycleDecl {
    pub name: &'static str,
    pub params: &'static [&'static str],
    pub takes_channels: bool,
}

/// The cycle library's names and parameters (docs/motion-evaluation.md section 4.1).
pub const CYCLES: &[CycleDecl] = &[
    CycleDecl { name: "breathe", params: &["rate", "depth"], takes_channels: false },
    CycleDecl { name: "blink", params: &["rate", "duration"], takes_channels: false },
    CycleDecl { name: "weight_shift", params: &["period", "amount"], takes_channels: false },
    CycleDecl { name: "ear_twitch", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "tail_idle", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "tail_wag", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "eye_dart", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "pant", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "shiver", params: &["rate", "amount"], takes_channels: false },
    CycleDecl { name: "undulate", params: &["rate", "amplitude", "count"], takes_channels: false },
    CycleDecl { name: "noise", params: &["amplitude", "frequency"], takes_channels: true },
];

/// The gesture library's names (docs/motion-ir.md section 6.4).
pub const GESTURES: &[&str] = &[
    "look",
    "glance",
    "double_take",
    "blink",
    "head_tilt",
    "nod",
    "shake",
    "sniff",
    "flinch",
    "crouch",
    "hop",
    "ear_flick",
    "ear_perk",
    "ears_back",
    "tail_tuck",
    "tail_raise",
    "shake_off",
    "head_dip",
    "weight_settle",
];

/// The animations of the legacy controller a `legacy` source may sample.
pub const LEGACY_ANIMATIONS: &[&str] = &["idle", "stance", "walk", "trot", "run", "turn", "sit", "rest", "look", "express"];

pub fn cycle_decl(name: &str) -> Option<&'static CycleDecl> {
    CYCLES.iter().find(|c| c.name == name)
}

struct Checker<'a> {
    perf: &'a Performance,
    beats: Vec<&'a str>,
    timeline: Option<Timeline>,
    out: Vec<Diagnostic>,
}

fn finite(v: f32) -> bool {
    v.is_finite()
}
fn in_unit(v: f32) -> bool {
    (0.0..=1.0).contains(&v)
}

impl<'a> Checker<'a> {
    fn err(&mut self, code: &str, message: String, subject: &str) {
        self.out.push(Diagnostic::error(code, message).subject(subject));
    }

    fn beat_index(&self, beat: &str) -> Option<usize> {
        self.beats.iter().position(|b| *b == beat)
    }

    /// Structure of a time reference (`code`), and its resolved time when the timeline
    /// resolves (`range_code`).
    fn tref(&mut self, r: &TimeRef, code: &str, range_code: &str, subject: &str) {
        if self.beat_index(&r.beat).is_none() {
            self.err(code, format!("{subject}: no beat `{}`", r.beat), subject);
            return;
        }
        if !in_unit(r.at) {
            self.err(code, format!("{subject}: `at` {} is outside 0..=1", r.at), subject);
            return;
        }
        if r.anchor == Anchor::End && r.at != 1.0 {
            self.err(code, format!("{subject}: an end-anchored time needs `at` 1"), subject);
            return;
        }
        if !finite(r.offset_s) {
            self.err(code, format!("{subject}: `offset_s` is not finite"), subject);
            return;
        }
        let outside = match &self.timeline {
            Some(line) => line.seconds(r).err().map(|e| e.message),
            None => None,
        };
        if let Some(m) = outside {
            self.err(range_code, format!("{subject}: {m}"), subject);
        }
    }

    fn span(&mut self, s: &Span, code: &str, range_code: &str, subject: &str) {
        let before = self.out.len();
        self.tref(&s.from, code, range_code, subject);
        self.tref(&s.to, code, range_code, subject);
        if self.out.len() != before {
            return;
        }
        let reversed = match &self.timeline {
            Some(line) => matches!((line.seconds(&s.from), line.seconds(&s.to)), (Ok(a), Ok(b)) if b < a),
            None => {
                // Without a timeline only spans inside one beat with start anchors can be ordered.
                s.from.beat == s.to.beat
                    && s.from.anchor == Anchor::Start
                    && s.to.anchor == Anchor::Start
                    && s.from.offset_s == s.to.offset_s
                    && s.to.at < s.from.at
            }
        };
        if reversed {
            self.err(code, format!("{subject}: the span ends before it starts"), subject);
        }
    }

    fn span_seconds(&self, s: &Span) -> Option<(f32, f32)> {
        self.timeline.as_ref().and_then(|l| l.span(s).ok())
    }

    fn ease(&mut self, e: &Ease, code: &str, subject: &str) {
        let power = |p: f32| p.is_finite() && p > 0.0;
        let ok = match *e {
            Ease::Linear {} | Ease::Smooth {} => true,
            Ease::In { power: p } | Ease::Out { power: p } | Ease::InOut { power: p } => power(p),
            Ease::Back { overshoot } => finite(overshoot),
            Ease::Anticipate { depth } => finite(depth),
            Ease::Bezier { x1, y1, x2, y2 } => in_unit(x1) && in_unit(x2) && finite(y1) && finite(y2),
            Ease::Hold { until } => (0.0..1.0).contains(&until),
        };
        if !ok {
            self.err(code, format!("{subject}: ease parameters out of range"), subject);
        }
    }

    fn interp(&mut self, i: &Interp, subject: &str) {
        match i {
            Interp::Step {} | Interp::Linear {} => {}
            Interp::Ease { ease } => self.ease(ease, "motion.interp", subject),
            Interp::Spline { tension } => {
                if !in_unit(*tension) {
                    self.err("motion.interp", format!("{subject}: spline tension {tension} is outside 0..=1"), subject);
                }
            }
            Interp::Hermite { out, in_ } => {
                for t in [out, in_] {
                    if let Tangent::Slope { value } = t {
                        if !finite(*value) {
                            self.err("motion.interp", format!("{subject}: tangent slope is not finite"), subject);
                        }
                    }
                }
            }
        }
    }

    fn track(&mut self, t: &Track, subject: &str) {
        if t.keys.is_empty() {
            self.err("motion.track", format!("{subject}: the track has no keys"), subject);
            return;
        }
        for k in &t.keys {
            self.tref(&k.at, "motion.time_ref", "motion.time_ref", subject);
            if !finite(k.value) {
                self.err("motion.track", format!("{subject}: a key value is not finite"), subject);
            }
            self.interp(&k.interp, subject);
        }
        for pair in t.keys.windows(2) {
            let (a, b) = (&pair[0].at, &pair[1].at);
            let (Some(ia), Some(ib)) = (self.beat_index(&a.beat), self.beat_index(&b.beat)) else {
                continue;
            };
            let out_of_order = if ia != ib {
                ib < ia
            } else if a.anchor == b.anchor {
                match a.anchor {
                    Anchor::Start => (b.at, b.offset_s) <= (a.at, a.offset_s),
                    Anchor::End => b.offset_s >= a.offset_s,
                }
            } else {
                false
            };
            if out_of_order {
                self.err("motion.track", format!("{subject}: keys out of order in beat `{}`", b.beat), subject);
            }
        }
    }

    fn patterns(&mut self, patterns: &[String], code: &str, subject: &str) {
        for p in patterns {
            if let Err(m) = check_pattern(p) {
                self.err(code, format!("{subject}: {m}"), subject);
            }
        }
    }

    fn style_keys(&mut self, keys: &[String], subject: &str) {
        let beats: Vec<&str> = self.beats.clone();
        for k in keys {
            check_key(k, &beats, subject, &mut self.out);
        }
    }

    fn id(&mut self, id: &str, what: &str, seen: &mut BTreeSet<String>, dup_code: &str) {
        if !is_slug(id) {
            self.err("motion.id", format!("{what} id `{id}` is malformed"), id);
        }
        if !seen.insert(id.to_string()) {
            self.err(dup_code, format!("{what} id `{id}` is used twice"), id);
        }
    }

    fn blend(&mut self, blend_in: f32, blend_out: f32, code: &str, subject: &str) {
        if !(finite(blend_in) && finite(blend_out) && blend_in >= 0.0 && blend_out >= 0.0) {
            self.err(code, format!("{subject}: blends must be non-negative"), subject);
        }
    }
}

/// Check a performance's structure. Every code of docs/motion-ir.md section 14 that does not
/// need a creature or a plan is reported here.
pub fn validate(perf: &Performance) -> Vec<Diagnostic> {
    let mut c = Checker {
        perf,
        beats: perf.timing.beats.iter().map(|b| b.id.as_str()).collect(),
        timeline: Timeline::fixed(&perf.timing, &perf.style).ok(),
        out: Vec::new(),
    };
    if !is_slug(&perf.id) {
        c.err("motion.id", format!("performance id `{}` is malformed", perf.id), &perf.id);
    }
    if perf.seed > MAX_SEED {
        c.err("motion.schema", format!("seed {} is above 2^53", perf.seed), &perf.id);
    }
    timing(&mut c);
    intent(&mut c);
    layers(&mut c);
    constraints(&mut c);
    dynamics(&mut c);
    style(&mut c);
    policies(&mut c);
    scene(&mut c);
    if let Some(s) = &perf.start_state {
        for problem in s.problems() {
            c.err("motion.start_state", format!("start state: {problem}"), &perf.id);
        }
    }
    c.out
}

fn timing(c: &mut Checker) {
    let perf = c.perf;
    let t = &perf.timing;
    if t.beats.is_empty() {
        c.err("motion.beat", "a performance needs at least one beat".into(), &perf.id);
    }
    if let Some(fps) = t.fps {
        if !(fps.is_finite() && fps > 0.0) {
            c.err("motion.timing", format!("fps {fps} is not positive"), "fps");
        }
    } else if t.snap {
        c.err("motion.timing", "`snap` needs `fps`".into(), "snap");
    }
    let mut seen = BTreeSet::new();
    for (bi, beat) in t.beats.iter().enumerate() {
        c.id(&beat.id, "beat", &mut seen, "motion.id");
        match &beat.duration {
            Duration::Fixed { seconds } => {
                if !(seconds.is_finite() && *seconds > 0.0) {
                    c.err("motion.beat", format!("beat `{}` has a non-positive duration", beat.id), &beat.id);
                }
            }
            Duration::Derived { source, pad } => derived(c, bi, &beat.id, source, *pad),
        }
        if !beat.warp.is_monotone_warp() {
            c.err("motion.warp", format!("beat `{}` warp is not a monotone ease", beat.id), &beat.id);
        }
        for (key, v) in &beat.style {
            if key == "tempo" || key.starts_with("tempo.") {
                c.err("motion.beat_style", format!("beat `{}` style holds `{key}`", beat.id), &beat.id);
                continue;
            }
            let beats = c.beats.clone();
            check_key(key, &beats, &format!("beat `{}` style", beat.id), &mut c.out);
            if !v.is_finite() {
                c.err("motion.style", format!("beat `{}` style `{key}` is not finite", beat.id), &beat.id);
            }
        }
        if let Some(e) = &beat.emotion {
            if !in_unit(e.intensity) {
                c.err("motion.beat", format!("beat `{}` emotion intensity is outside 0..1", beat.id), &beat.id);
            }
        }
    }
}

fn derived(c: &mut Checker, bi: usize, beat: &str, source: &str, pad: f32) {
    if !pad.is_finite() {
        c.err("motion.derived_duration", format!("beat `{beat}` pad is not finite"), beat);
    }
    let starts: Vec<TimeRef> = match c.perf.source(source) {
        Some((_, Source::Locomotion(l))) if l.span.is_none() => l.from.iter().cloned().collect(),
        Some((_, Source::Leap(l))) => vec![l.takeoff.clone()],
        Some((_, Source::Steps(s))) => s.steps.iter().map(|s| s.at.clone()).collect(),
        _ => {
            c.err(
                "motion.derived_duration",
                format!("beat `{beat}` derives its duration from `{source}`, which is no locomotion source without a span, steps or leap source"),
                beat,
            );
            return;
        }
    };
    for s in starts {
        let Some(si) = c.beat_index(&s.beat) else { continue };
        let resolvable = si < bi || (si == bi && s.at == 0.0 && s.anchor == Anchor::Start && s.offset_s >= 0.0);
        if !resolvable {
            c.err("motion.derived_duration", format!("beat `{beat}` depends on `{source}`, whose start depends on the beat's own duration"), beat);
        }
    }
}

fn intent(c: &mut Checker) {
    let perf = c.perf;
    let intent = &perf.intent;
    let mut seen = BTreeSet::new();
    for r in &intent.must_read {
        c.id(&r.id, "read target", &mut seen, "motion.id");
        if c.beat_index(&r.beat).is_none() {
            c.err("motion.time_ref", format!("read target `{}` names no beat `{}`", r.id, r.beat), &r.id);
        }
    }
    let mut seen = BTreeSet::new();
    for a in &intent.arcs {
        c.id(&a.id, "arc", &mut seen, "motion.id");
        c.span(&a.span, "motion.arc", "motion.arc", &a.id);
    }
}

fn layers(c: &mut Checker) {
    let perf = c.perf;
    if let Some(first) = perf.layers.iter().find(|l| !l.mute) {
        if first.mode != LayerMode::Base {
            c.err("motion.layer", format!("the first unmuted layer `{}` is not a base layer", first.id), &first.id);
        }
    }
    let mut layer_ids = BTreeSet::new();
    let mut source_ids = BTreeSet::new();
    let mut pose_ids = BTreeSet::new();
    let mut step_ids = BTreeSet::new();
    for l in &perf.layers {
        c.id(&l.id, "layer", &mut layer_ids, "motion.id");
        c.patterns(&l.mask, "motion.layer", &l.id);
        if !l.weight.keys.is_empty() {
            c.track(&l.weight, &l.id);
            if l.weight.keys.iter().any(|k| !in_unit(k.value)) {
                c.err("motion.layer", format!("layer `{}` weight is outside 0..1", l.id), &l.id);
            }
        }
        c.style_keys(&l.style_exempt, &format!("layer `{}` style_exempt", l.id));
        for s in &l.sources {
            c.id(s.id(), "source", &mut source_ids, "motion.id");
            if let Some((span, bi, bo)) = s.span_fields() {
                if let Some(span) = span {
                    c.span(span, "motion.time_ref", "motion.source", s.id());
                }
                c.blend(bi, bo, "motion.source", s.id());
            }
            source(c, s, &mut pose_ids, &mut step_ids);
        }
    }
}

fn source(c: &mut Checker, s: &Source, pose_ids: &mut BTreeSet<String>, step_ids: &mut BTreeSet<String>) {
    match s {
        Source::Poses(p) => poses(c, p, pose_ids),
        Source::Keys(k) => {
            for (channel, t) in &k.tracks {
                c.track(t, &format!("{}/{channel}", k.id));
            }
        }
        Source::Cycle(cy) => {
            let decl = cycle_decl(&cy.cycle);
            match decl {
                None => c.err("motion.source", format!("source `{}`: unknown cycle `{}`", cy.id, cy.cycle), &cy.id),
                Some(d) => {
                    if !cy.channels.is_empty() && !d.takes_channels {
                        c.err("motion.source", format!("source `{}`: cycle `{}` takes no channels", cy.id, cy.cycle), &cy.id);
                    }
                }
            }
            c.patterns(&cy.channels, "motion.source", &cy.id);
            for (name, v) in &cy.params {
                if decl.is_some_and(|d| !d.params.contains(&name.as_str())) {
                    c.err("motion.cycle_param", format!("source `{}`: cycle `{}` declares no parameter `{name}`", cy.id, cy.cycle), &cy.id);
                }
                match v {
                    ParamValue::Value { value } => {
                        if !finite(*value) {
                            c.err("motion.cycle_param", format!("source `{}`: parameter `{name}` is not finite", cy.id), &cy.id);
                        }
                    }
                    ParamValue::Track { track } => {
                        if track.keys.is_empty() {
                            c.err("motion.cycle_param", format!("source `{}`: track parameter `{name}` has no keys", cy.id), &cy.id);
                        } else {
                            c.track(track, &format!("{}/{name}", cy.id));
                        }
                    }
                }
            }
            for sp in &cy.suppress {
                c.span(sp, "motion.time_ref", "motion.time_ref", &cy.id);
            }
            if cy.seed > MAX_SEED {
                c.err("motion.source", format!("source `{}`: seed is above 2^53", cy.id), &cy.id);
            }
        }
        Source::Gesture(g) => {
            if !GESTURES.contains(&g.gesture.as_str()) {
                c.err("motion.source", format!("source `{}`: unknown gesture `{}`", g.id, g.gesture), &g.id);
            }
            c.tref(&g.at, "motion.time_ref", "motion.source", &g.id);
            if !(g.duration.is_finite() && g.duration > 0.0) || g.params.values().any(|v| !v.is_finite()) {
                c.err("motion.source", format!("source `{}`: duration must be positive and parameters finite", g.id), &g.id);
            }
        }
        Source::Legacy(l) => {
            if !LEGACY_ANIMATIONS.contains(&l.animation.as_str()) {
                c.err("motion.source", format!("source `{}`: unknown legacy animation `{}`", l.id, l.animation), &l.id);
            }
        }
        Source::Locomotion(l) => {
            if l.span.is_some() == l.from.is_some() {
                c.err("motion.locomotion", format!("source `{}` needs exactly one of `span` and `from`", l.id), &l.id);
            }
            if let Some(f) = &l.from {
                c.tref(f, "motion.time_ref", "motion.source", &l.id);
            }
            if l.turn_rate.is_some_and(|r| !(r.is_finite() && r > 0.0)) {
                c.err("motion.locomotion", format!("source `{}`: turn_rate must be positive", l.id), &l.id);
            }
            if let Facing::Track { track } = &l.facing {
                if track.keys.is_empty() {
                    c.err("motion.locomotion", format!("source `{}`: the facing track has no keys", l.id), &l.id);
                } else {
                    c.track(track, &format!("{}/facing", l.id));
                }
            }
            for p in &l.pins {
                for r in [&p.time, &p.hold_until].into_iter().flatten() {
                    c.tref(r, "motion.time_ref", "motion.time_ref", &l.id);
                }
            }
        }
        Source::Steps(st) => steps(c, st, step_ids),
        Source::Leap(l) => {
            c.tref(&l.takeoff, "motion.time_ref", "motion.time_ref", &l.id);
            let ok = l.apex.is_finite()
                && l.apex > 0.0
                && l.hang.is_finite()
                && l.hang > 0.0
                && in_unit(l.tuck)
                && l.settle.is_none_or(|s| s.is_finite() && s >= 0.0)
                && l.push.values().chain(l.land.values()).all(|v| v.is_finite() && *v >= 0.0);
            if !ok {
                c.err("motion.leap", format!("leap `{}`: apex and hang must be positive, tuck in 0..1, settle, push and land non-negative", l.id), &l.id);
            }
        }
    }
}

fn poses(c: &mut Checker, p: &PoseSource, pose_ids: &mut BTreeSet<String>) {
    let ids: BTreeSet<&str> = p.keys.iter().map(|k| k.id.as_str()).collect();
    for k in &p.keys {
        c.id(&k.id, "pose key", pose_ids, "motion.id");
        let subject = format!("{}/{}", p.id, k.id);
        c.tref(&k.at, "motion.time_ref", "motion.time_ref", &subject);
        if k.pose.values().any(|v| !v.is_finite()) {
            c.err("motion.track", format!("{subject}: a pose value is not finite"), &subject);
        }
        c.interp(&k.interp, &subject);
        for (pattern, i) in &k.channel_interp {
            if let Err(m) = check_pattern(pattern) {
                c.err("motion.interp", format!("{subject}: {m}"), &subject);
            }
            c.interp(i, &subject);
        }
        for (pattern, v) in &k.offsets {
            if let Err(m) = check_pattern(pattern) {
                c.err("motion.source", format!("{subject}: {m}"), &subject);
            }
            if !v.is_finite() {
                c.err("motion.source", format!("{subject}: offset is not finite"), &subject);
            }
        }
        c.style_keys(&k.style_exempt, &format!("pose key `{subject}` style_exempt"));
        if let Some(base) = &k.base {
            if !ids.contains(base.as_str()) || base == &k.id {
                c.err("motion.pose_base", format!("{subject}: base `{base}` is not another key of the source"), &subject);
            }
        }
        let mut subjects = BTreeSet::new();
        for g in &k.goals {
            if !in_unit(g.weight) {
                c.err("motion.pose_goal", format!("{subject}: goal weight is outside 0..1"), &subject);
            }
            if g.control_or_landmark.is_empty() {
                c.err("motion.pose_goal", format!("{subject}: a goal names no control or landmark"), &subject);
            } else if !subjects.insert(g.control_or_landmark.as_str()) {
                c.err("motion.pose_goal", format!("{subject}: two goals on `{}`", g.control_or_landmark), &subject);
            }
        }
    }
    // A cycle of bases: follow each chain and stop when it revisits a key.
    let bases: BTreeMap<&str, &str> = p.keys.iter().filter_map(|k| k.base.as_deref().map(|b| (k.id.as_str(), b))).collect();
    for start in bases.keys() {
        let mut at = *start;
        let mut visited = BTreeSet::new();
        while let Some(&next) = bases.get(at) {
            if !visited.insert(at) {
                break;
            }
            if next == *start {
                c.err("motion.pose_base", format!("{}/{start}: the bases form a cycle", p.id), start);
                break;
            }
            at = next;
        }
    }
    if let Some(r) = &p.reference {
        if !ids.contains(r.as_str()) {
            c.err("motion.pose_reference", format!("source `{}`: reference `{r}` is not a key of the source", p.id), &p.id);
        }
    }
}

fn steps(c: &mut Checker, st: &StepsSource, step_ids: &mut BTreeSet<String>) {
    let mut intervals: BTreeMap<&str, Vec<(f32, f32, &str)>> = BTreeMap::new();
    for s in &st.steps {
        c.id(&s.id, "step", step_ids, "motion.id");
        c.tref(&s.at, "motion.time_ref", "motion.time_ref", &s.id);
        match &s.start {
            Some(StepTrigger::AfterStart { offset }) if !offset.is_finite() => {
                c.err("motion.step", format!("step `{}`: start offset is not finite", s.id), &s.id);
            }
            Some(StepTrigger::AfterLift { step, offset } | StepTrigger::AfterTouchDown { step, offset }) => {
                if !offset.is_finite() {
                    c.err("motion.step", format!("step `{}`: start offset is not finite", s.id), &s.id);
                }
                if step == &s.id || !st.steps.iter().any(|o| &o.id == step) {
                    c.err("motion.step", format!("step `{}`: start refers to `{step}`, not another step of the source", s.id), &s.id);
                }
            }
            _ => {}
        }
        if !(s.duration.is_finite() && s.duration > 0.0) {
            c.err("motion.step", format!("step `{}`: duration must be positive", s.id), &s.id);
        }
        if !(s.lift.is_finite() && s.lift >= 0.0) {
            c.err("motion.step", format!("step `{}`: lift is negative", s.id), &s.id);
        }
        c.ease(&s.ease, "motion.interp", &s.id);
        if let Some(h) = &s.hold_until {
            c.tref(h, "motion.time_ref", "motion.time_ref", &s.id);
        }
        let resolved = c.timeline.as_ref().and_then(|line| {
            let start = line.seconds(&s.at).ok()?;
            Some((start, s.hold_until.as_ref().and_then(|h| line.seconds(h).ok())))
        });
        let Some((start, hold)) = resolved else { continue };
        if s.start.is_some() {
            // Relative lift-offs resolve when the steps are planned.
            continue;
        }
        let landing = start + s.duration;
        if let Some(h) = hold {
            if h < landing {
                c.err("motion.step", format!("step `{}`: hold_until is before the landing", s.id), &s.id);
            }
        }
        intervals.entry(s.support.as_str()).or_default().push((start, landing, s.id.as_str()));
    }
    for (support, mut list) in intervals {
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in list.windows(2) {
            if pair[1].0 < pair[0].1 {
                c.err("motion.step", format!("steps `{}` and `{}` of `{support}` overlap", pair[0].2, pair[1].2), pair[1].2);
            }
        }
    }
}

fn constraints(c: &mut Checker) {
    let perf = c.perf;
    let mut seen = BTreeSet::new();
    for k in &perf.constraints {
        c.id(&k.id, "constraint", &mut seen, "motion.id");
        c.span(&k.span, "motion.time_ref", "motion.time_ref", &k.id);
        let mut bad = Vec::new();
        if !(k.tolerance.is_finite() && k.tolerance >= 0.0) {
            bad.push("negative tolerance");
        }
        if !(k.blend_in.is_finite() && k.blend_out.is_finite() && k.blend_in >= 0.0 && k.blend_out >= 0.0) {
            bad.push("negative blend");
        }
        if !in_unit(k.weight) {
            bad.push("weight outside 0..1");
        }
        match &k.spec {
            ConstraintSpec::LookAt { lead, head_share, .. } => {
                if [lead.eyes_s, lead.head_s, lead.neck_s].iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
                    bad.push("negative lead");
                }
                if !in_unit(*head_share) {
                    bad.push("head_share outside 0..1");
                }
            }
            ConstraintSpec::Level { axes, .. } if !axes.iter().any(|a| *a) => bad.push("level with no axis"),
            ConstraintSpec::Rest { on, offset_len, radius_len, .. } => {
                if on.is_empty() {
                    bad.push("rest on nothing");
                }
                if !(radius_len.is_finite() && *radius_len >= 0.0 && offset_len.iter().all(|v| v.is_finite())) {
                    bad.push("rest radius negative or offset not finite");
                }
            }
            _ => {}
        }
        if let Some((a, b)) = c.span_seconds(&k.span) {
            if k.blend_in + k.blend_out > b - a + 1e-6 {
                bad.push("blends longer than the span");
            }
        }
        for m in bad {
            c.err("motion.constraint", format!("constraint `{}`: {m}", k.id), &k.id);
        }
    }
}

fn dynamics(c: &mut Checker) {
    let perf = c.perf;
    let mut seen = BTreeSet::new();
    for d in &perf.dynamics {
        c.id(&d.id, "dynamic", &mut seen, "motion.id");
        if let Some(s) = &d.span {
            c.span(s, "motion.time_ref", "motion.time_ref", &d.id);
        }
        let ok = (0.1..=30.0).contains(&d.frequency_hz)
            && (0.05..=4.0).contains(&d.damping)
            && (0.0..=2.0).contains(&d.gain)
            && in_unit(d.falloff)
            && in_unit(d.drag)
            && in_unit(d.gravity)
            && d.blend_in.is_finite()
            && d.blend_out.is_finite()
            && d.blend_in >= 0.0
            && d.blend_out >= 0.0;
        if !ok {
            c.err("motion.dynamic", format!("dynamic `{}` has a parameter out of range", d.id), &d.id);
        }
    }
}

fn style(c: &mut Checker) {
    let beats = c.beats.clone();
    let found = validate_style(&c.perf.style, &beats);
    c.out.extend(found);
}

fn policies(c: &mut Checker) {
    let perf = c.perf;
    let mut seen = BTreeSet::new();
    for p in &perf.policies.limits {
        c.id(&p.id, "limit policy", &mut seen, "motion.policy");
        c.patterns(&p.channels, "motion.policy", &p.id);
        if let LimitMode::Allow { excess } = p.mode {
            if !(excess.is_finite() && excess > 0.0) {
                c.err("motion.policy", format!("policy `{}`: `allow.excess` must be positive", p.id), &p.id);
            }
        }
        if let Some(s) = &p.span {
            c.span(s, "motion.time_ref", "motion.time_ref", &p.id);
        }
    }
    let mut seen = BTreeSet::new();
    for e in &perf.policies.exceptions {
        c.id(&e.id, "exception", &mut seen, "motion.id");
        c.span(&e.span, "motion.time_ref", "motion.time_ref", &e.id);
        if e.reason.trim().is_empty() {
            c.err("motion.exception", format!("exception `{}` has no reason", e.id), &e.id);
        }
    }
}

fn scene(c: &mut Checker) {
    let perf = c.perf;
    c.out.extend(validate_scene(&perf.scene));
    for t in &perf.scene.targets {
        let Some(keys) = &t.track else { continue };
        for k in keys {
            c.tref(&k.at, "motion.time_ref", "motion.time_ref", &t.id);
        }
        let ordered = keys.windows(2).all(|w| {
            let (a, b) = (&w[0].at, &w[1].at);
            match (c.beat_index(&a.beat), c.beat_index(&b.beat)) {
                (Some(ia), Some(ib)) => crate::time::cmp_order_keys(a.order_key(ia), b.order_key(ib)) == std::cmp::Ordering::Less,
                _ => true,
            }
        });
        if !ordered {
            c.err("motion.scene", format!("target `{}` keys are out of order", t.id), &t.id);
        }
    }
}
