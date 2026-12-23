//! Travelling sources: which sources travel, their world-event starts, the planning calls into
//! `thrum-gen-locomotion`, and the resolution of derived beat durations from planned ends.

use crate::compile::fold::TravelKind;
use std::collections::BTreeMap;
use thrum_gen_core::{OntogenError, Result, RigData};
use thrum_gen_locomotion::{leap_start, plan, plan_leap, plan_steps, LeapRequest, MotionPlan, PlanRequest, RootSample, StartState, StepsRequest};
use thrum_gen_motion::{Duration, GestureSource, Landing, Layer, LeapSource, Performance, Placement, ResolvedBeat, Scene, Source, Style, Timeline, Timing};
use thrum_gen_rig::Articulation;

/// A travelling source of a selected layer (or the leap of a `hop` gesture).
#[derive(Clone, Debug)]
pub(crate) struct Travel {
    /// Index among the compiled (selected) layers.
    pub layer: usize,
    pub order: usize,
    pub source: Source,
    pub kind: TravelKind,
}

impl Travel {
    pub fn id(&self) -> &str {
        self.source.id()
    }
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            TravelKind::Locomotion => "locomotion",
            TravelKind::Steps => "steps",
            TravelKind::Leap => "leap",
        }
    }
}

/// The leap a `hop` gesture expands to (docs/motion-evaluation.md section 4.2): `<id>.leap`,
/// taking off 0.3 of the gesture's duration after its `at`.
pub(crate) fn hop_leap(g: &GestureSource) -> LeapSource {
    let p = |k: &str, d: f32| g.params.get(k).copied().unwrap_or(d);
    let (dist, dir) = (p("distance", 1.0), p("direction_deg", 0.0).to_radians());
    LeapSource {
        id: format!("{}.leap", g.id),
        takeoff: g.at.shifted(0.3 * g.duration),
        landing: Landing::Displacement { dx: dist * dir.sin(), dz: dist * dir.cos(), turn_deg: 0.0 },
        apex: p("height", 0.6),
        hang: p("hang", 1.0),
        push: BTreeMap::new(),
        land: BTreeMap::new(),
        tuck: 0.5,
        settle: None,
    }
}

/// The travelling sources of the selected layers, in layer then source order.
pub(crate) fn travels(layers: &[&Layer]) -> Vec<Travel> {
    let mut out = Vec::new();
    let mut order = 0usize;
    for (li, l) in layers.iter().enumerate() {
        for s in &l.sources {
            order += 1;
            let kind = match s {
                Source::Locomotion(_) => TravelKind::Locomotion,
                Source::Steps(_) => TravelKind::Steps,
                Source::Leap(_) => TravelKind::Leap,
                Source::Gesture(g) if g.gesture == "hop" => {
                    out.push(Travel { layer: li, order, source: Source::Leap(hop_leap(g)), kind: TravelKind::Leap });
                    continue;
                }
                _ => continue,
            };
            out.push(Travel { layer: li, order, source: s.clone(), kind });
        }
    }
    out
}

/// The start of a travelling source's world event and its explicit end, on `timeline`
/// (`None` while a time it needs is not resolved yet).
pub(crate) fn start_of(t: &Travel, timeline: &Timeline) -> Option<(f32, Option<f32>)> {
    match &t.source {
        Source::Locomotion(l) => match (&l.span, &l.from) {
            (Some(s), _) => Some((timeline.seconds_unchecked(&s.from).ok()?, Some(timeline.seconds_unchecked(&s.to).ok()?))),
            (None, Some(f)) => Some((timeline.seconds_unchecked(f).ok()?, None)),
            _ => None,
        },
        Source::Steps(s) => {
            let mut first: Option<f32> = None;
            for st in &s.steps {
                let t = timeline.seconds_unchecked(&st.at).ok()?;
                first = Some(first.map_or(t, |f: f32| f.min(t)));
            }
            first.map(|f| (f, None))
        }
        Source::Leap(l) => leap_start(l, timeline).ok().map(|t| (t, None)),
        _ => None,
    }
}

/// Seconds given to the first unresolved beat while the sources before it are planned.
const PROVISIONAL: f32 = 1.0e4;

/// True when the start (or explicit end) of a travelling source reads `beat` beyond its very
/// start.
fn needs_beat(t: &Travel, beat: &str) -> bool {
    let inside = |r: &thrum_gen_motion::TimeRef| r.beat == beat && !(r.at == 0.0 && r.anchor == thrum_gen_motion::Anchor::Start && r.offset_s >= 0.0);
    match &t.source {
        Source::Locomotion(l) => l.span.as_ref().is_some_and(|s| inside(&s.from) || s.to.beat == beat) || l.from.as_ref().is_some_and(inside),
        Source::Steps(s) => s.steps.iter().any(|st| inside(&st.at)),
        Source::Leap(l) => inside(&l.takeoff),
        _ => false,
    }
}

/// What planning one travelling source produced.
pub(crate) struct Planned {
    pub plan: MotionPlan,
    /// The planned end that derived durations read: a locomotion plan's end, a leap's or a
    /// steps source's last touch-down.
    pub planned_end: f32,
    pub hang: Option<(f32, f32)>,
    /// A leap's push-off start, take-off and landing.
    pub leap: Option<(f32, f32, f32)>,
}

pub(crate) struct PlanInput<'a> {
    pub art: &'a Articulation,
    pub rig: &'a RigData,
    pub scene: &'a Scene,
    pub style: &'a Style,
    pub timeline: &'a Timeline,
}

/// Plan one travelling source from a start state at `t0`; `root` is the root over time for
/// steps, which do not move it themselves.
pub(crate) fn plan_travel(input: &PlanInput, t: &Travel, start: StartState, t0: f32, t1: Option<f32>, root: Option<&[RootSample]>) -> Result<Planned> {
    match &t.source {
        Source::Locomotion(src) => {
            let plan = plan(&PlanRequest {
                articulation: input.art,
                rig: input.rig,
                scene: input.scene,
                timeline: input.timeline,
                source: src,
                style: input.style,
                start,
                t0,
                t1,
            })?;
            let planned_end = t0 + plan.duration;
            Ok(Planned { plan, planned_end, hang: None, leap: None })
        }
        Source::Steps(src) => {
            let plan = plan_steps(&StepsRequest {
                articulation: input.art,
                rig: input.rig,
                scene: input.scene,
                timeline: input.timeline,
                source: src,
                style: input.style,
                start,
                t0,
                root,
            })?;
            let planned_end = plan.footfalls.iter().map(|f| f.touch_down).fold(t0, f32::max);
            Ok(Planned { plan, planned_end, hang: None, leap: None })
        }
        Source::Leap(src) => {
            let leap = plan_leap(&LeapRequest {
                articulation: input.art,
                rig: input.rig,
                scene: input.scene,
                timeline: input.timeline,
                source: src,
                style: input.style,
                start,
            })?;
            let planned_end = leap.plan.footfalls.iter().map(|f| f.touch_down).fold(leap.landing, f32::max);
            Ok(Planned { plan: leap.plan, planned_end, hang: leap.hang_exception, leap: Some((leap.push_start, leap.takeoff, leap.landing)) })
        }
        other => Err(OntogenError::new("motion.source", format!("`{}` is not a travelling source", other.id())).subject(other.id())),
    }
}

/// The beats resolved left to right as far as the derived durations known in `planned` allow.
/// Returns the timeline and whether every beat resolved.
fn partial(timing: &Timing, style: &Style, planned: &BTreeMap<String, f32>) -> Result<(Timeline, bool)> {
    let tempo = style.value("tempo");
    let mut line = Timeline::default();
    for beat in &timing.beats {
        let start = line.total;
        let d = match &beat.duration {
            Duration::Fixed { seconds } => seconds / (tempo * style.value(&format!("tempo.{}", beat.id))),
            Duration::Derived { source, pad } => match planned.get(source) {
                Some(end) => end + pad - start,
                None => return Ok((line, false)),
            },
        };
        if !(d.is_finite() && d > 0.0) {
            return Err(OntogenError::new("motion.derived_duration", format!("beat `{}` resolves to {d} s", beat.id))
                .subject(beat.id.as_str())
                .hint("a derived duration must be positive: its source must end after the beat starts"));
        }
        line.beats.push(ResolvedBeat { id: beat.id.clone(), start, duration: d, warp: beat.warp.clone() });
        line.total = start + d;
    }
    Ok((line, true))
}

/// The start state of the first event: the compile option, else at rest at `Performance.start`
/// on the ground.
pub(crate) fn initial_state(perf: &Performance, option: Option<&StartState>) -> StartState {
    match option {
        Some(s) => s.clone(),
        None if perf.start_state.is_some() => {
            perf.start_state.as_ref().map(crate::snapshot::locomotion_start).unwrap_or_else(|| StartState::at_rest(perf.start.clone()))
        }
        None => {
            let p = perf.start.position;
            StartState::at_rest(Placement { position: [p[0], perf.scene.height(p[0], p[2]), p[2]], heading_deg: perf.start.heading_deg })
        }
    }
}

/// Resolve the timeline: fixed beats directly; with derived beats, the travelling sources are
/// planned in event order (each from the end state of the one before) as soon as their start
/// resolves, and each planned end resolves the beat that names it.
pub(crate) fn resolve_timeline(
    perf: &Performance,
    style: &Style,
    input: &PlanInput,
    ts: &[Travel],
    start: Option<&StartState>,
    ends: Option<&BTreeMap<String, f32>>,
) -> Result<(Timeline, BTreeMap<String, usize>)> {
    if !perf.timing.beats.iter().any(|b| matches!(b.duration, Duration::Derived { .. })) {
        return Ok((Timeline::fixed(&perf.timing, style)?, BTreeMap::new()));
    }
    if let Some(ends) = ends {
        let (line, complete) = partial(&perf.timing, style, ends)?;
        if complete {
            return Ok((line, BTreeMap::new()));
        }
    }
    let mut pending: BTreeMap<String, usize> = BTreeMap::new();
    let mut planned: BTreeMap<String, f32> = BTreeMap::new();
    let mut done = vec![false; ts.len()];
    let mut state: Option<(f32, StartState)> = None;
    loop {
        let (mut line, complete) = partial(&perf.timing, style, &planned)?;
        if complete {
            return Ok((line, pending));
        }
        // The first unresolved beat enters provisionally, long enough for anything read from
        // it; only sources that start at its very start may be planned against it.
        let next_beat = &perf.timing.beats[line.beats.len()];
        line.beats.push(ResolvedBeat { id: next_beat.id.clone(), start: line.total, duration: PROVISIONAL, warp: next_beat.warp.clone() });
        line.total += PROVISIONAL;
        let next = ts
            .iter()
            .enumerate()
            .filter(|(i, t)| !done[*i] && !needs_beat(t, &next_beat.id))
            .filter_map(|(i, t)| start_of(t, &line).map(|s| (i, s)))
            .min_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(ts[a.0].layer.cmp(&ts[b.0].layer)).then(ts[a.0].id().cmp(ts[b.0].id())));
        let Some((i, (t0, t1))) = next else {
            return Err(OntogenError::new("motion.derived_duration", "a derived beat names a source whose start depends on it")
                .hint("the source of a derived beat must start in an earlier beat, or at the start of its own beat"));
        };
        let p = PlanInput { timeline: &line, ..*input };
        // As in the walk: a plan that ends where this one starts hands over its end state;
        // after a gap the creature stands where the last plan left it.
        let start = match &state {
            Some((end, s)) if (end - t0).abs() <= 1e-3 => s.clone(),
            Some((_, s)) => StartState { velocity: [0.0; 2], yaw_rate: 0.0, gait: None, ..s.clone() },
            None => initial_state(perf, start),
        };
        let planned_one = plan_travel(&p, &ts[i], start, t0, t1, None)?;
        planned.insert(ts[i].id().to_string(), planned_one.planned_end);
        pending.insert(ts[i].id().to_string(), line.beats.len() - 1);
        let end = planned_one.plan.root.first().map_or(t0, |r| r.t) + planned_one.plan.duration;
        state = Some((end, planned_one.plan.end_state.clone()));
        done[i] = true;
    }
}

impl<'a> Clone for PlanInput<'a> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<'a> Copy for PlanInput<'a> {}
