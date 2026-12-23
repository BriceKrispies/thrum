//! Continuous internal state: arousal, fear, fatigue, mood, curiosity drive, attention.
use crate::sense::Impulses;
use crate::state::{MindState, Percept};
use thrum_core::def::{IntentKind, Personality};
use thrum_core::math::decay;
use thrum_core::trace::{Stage, TraceEvent};

pub(crate) struct StepIn<'a> {
    pub tick: u64,
    pub dt: f32,
    pub creature: &'a str,
    pub pers: &'a Personality,
    pub focus: Option<&'a Percept>,
    pub imp: Impulses,
    pub active: IntentKind,
    pub exertion: f32,
}

const HIGH: f32 = 0.5;
const LOW: f32 = 0.47;

fn crossing(flag: &mut bool, value: f32, name: &str, s: &StepIn, out: &mut Vec<TraceEvent>) {
    let cause = s.focus.map(|f| f.id.as_str()).unwrap_or("internal");
    if !*flag && value >= HIGH {
        *flag = true;
        out.push(
            TraceEvent::new(s.tick, s.creature, Stage::State, &format!("state.{name}_high"), format!("{name} rose to {value:.2}"))
                .cause(cause)
                .data(serde_json::json!({ "value": value })),
        );
    } else if *flag && value < LOW {
        *flag = false;
        out.push(
            TraceEvent::new(s.tick, s.creature, Stage::State, &format!("state.{name}_low"), format!("{name} fell to {value:.2}"))
                .cause(cause)
                .data(serde_json::json!({ "value": value })),
        );
    }
}

pub(crate) fn update_state(st: &mut MindState, s: &StepIn, out: &mut Vec<TraceEvent>) {
    let dt = s.dt;
    let p = s.pers;
    let (sal, thr, int, vis) = match s.focus {
        Some(f) => (f.salience, f.threat, f.interest, if f.visible { 1.0 } else { 0.5 }),
        None => (0.0, 0.0, 0.0, 0.0),
    };
    let startle_now = (s.imp.startle * (0.4 + 0.8 * p.excitability)).clamp(0.0, 1.0);

    // Arousal: quick rise with salience and startles, slow settle to the energy baseline.
    let mut base = 0.2 + 0.3 * p.energy;
    if s.active == IntentKind::Rest {
        base *= 0.5;
    }
    let drive = (sal * (0.5 + 0.7 * p.excitability)).clamp(0.0, 1.0);
    let target = base + (1.0 - base) * drive;
    let hl = if target > st.arousal { 0.3 / (0.5 + p.excitability) } else { 2.5 };
    st.arousal += (target - st.arousal) * decay(hl, dt);
    st.arousal = (st.arousal + 0.5 * startle_now).clamp(0.0, 1.0);

    // Fear: follows focus threat (quick up, a few seconds down), plus event kicks.
    let hl = if thr > st.fear { 0.5 } else { 2.5 };
    st.fear += (thr - st.fear) * decay(hl, dt);
    st.fear += s.imp.startle * 0.7 * (0.3 + 0.7 * p.caution) * (1.2 - p.confidence);
    st.fear = st.fear.clamp(0.0, 1.0);

    // Fatigue: effort and time awake tire; Rest recovers.
    if s.active == IntentKind::Rest {
        st.fatigue -= dt * 0.06;
    } else {
        st.fatigue += dt * (0.0015 + 0.02 * s.exertion.clamp(0.0, 1.0));
    }
    st.fatigue = st.fatigue.clamp(0.0, 1.0);

    // Mood: drifts with satisfied interest and gentle touch, minus fear.
    let engaged = matches!(s.active, IntentKind::Observe | IntentKind::Approach | IntentKind::Investigate);
    let satisfied = if engaged { int * 0.3 } else { 0.0 };
    st.mood += (0.2 - st.mood) * decay(30.0, dt);
    st.mood += dt * (satisfied * 0.5 - 0.15 * st.fear);
    st.mood += 0.15 * s.imp.gentle - 0.2 * s.imp.startle * 0.5;
    st.mood = st.mood.clamp(-1.0, 1.0);

    // Curiosity drive: builds while nothing interesting happens, spent by investigating.
    let bored = s.focus.is_none() || int < 0.2;
    if bored {
        st.curiosity += dt * 0.05 * (0.4 + 1.2 * p.curiosity);
    }
    match s.active {
        IntentKind::Investigate => st.curiosity -= dt * 0.2,
        IntentKind::Observe | IntentKind::Approach if !bored => st.curiosity -= dt * 0.1 * (0.5 + int),
        IntentKind::Wander => st.curiosity -= dt * 0.04,
        _ => {}
    }
    st.curiosity = st.curiosity.clamp(0.0, 1.0);

    // Playfulness: the urge to do something exuberant. It creeps up while the creature is
    // content and rested, jumps with gentle touch, and drains under fear.
    let zest = (0.4 + 1.2 * p.energy) * (0.5 + st.mood.max(0.0)) * (1.0 - st.fear) * (1.0 - st.fatigue);
    if s.active != IntentKind::Rest {
        st.playfulness += dt * 0.012 * zest;
    }
    st.playfulness += 0.45 * s.imp.gentle * (0.6 + 0.8 * p.excitability) - dt * 0.5 * st.fear - 0.3 * s.imp.startle;
    st.playfulness = st.playfulness.clamp(0.0, 1.0);

    // Attention: how locked onto the focus.
    let att_target = if s.focus.is_some() { (0.35 + 0.65 * sal).clamp(0.0, 1.0) * (0.5 + 0.5 * vis) } else { 0.0 };
    st.attention += (att_target - st.attention) * decay(0.3, dt);
    st.attention = st.attention.clamp(0.0, 1.0);

    let (f, a, t) = (st.fear, st.arousal, st.fatigue);
    crossing(&mut st.fear_high, f, "fear", s, out);
    crossing(&mut st.arousal_high, a, "arousal", s, out);
    crossing(&mut st.fatigue_high, t, "fatigue", s, out);
}
