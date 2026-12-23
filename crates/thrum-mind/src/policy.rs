//! Compilation of behaviour policies and the default policy.
use std::collections::BTreeMap;
use thrum_core::def::{BehaviorDef, IntentDef, IntentKind};
use thrum_core::graph::{Arg, Compiled, GraphDoc, Handle, Node};
use thrum_core::CoreError;

/// The fixed input vocabulary of behaviour graphs, in order.
///
/// `focus.size` is the focus radius in metres and `focus.closing_speed` is in m/s;
/// `focus.distance` is in metres (99 with no focus); `body.speed` is a fraction of top speed.
pub const INPUTS: &[&str] = &[
    "trait.curiosity",
    "trait.caution",
    "trait.sociability",
    "trait.energy",
    "trait.confidence",
    "trait.excitability",
    "state.arousal",
    "state.fear",
    "state.fatigue",
    "state.mood",
    "state.curiosity",
    "state.attention",
    "focus.present",
    "focus.distance",
    "focus.threat",
    "focus.interest",
    "focus.novelty",
    "focus.familiarity",
    "focus.closing_speed",
    "focus.size",
    "focus.visible",
    "focus.is_creature",
    "focus.is_sound",
    "body.speed",
    "body.blocked",
    "body.arrived",
    "intent.time",
    "env.light",
    "env.noise",
    "state.playfulness",
    "body.flipping",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ParamKey {
    Speed,
    Standoff,
    Crouch,
    Lean,
    HeadHeight,
    Ears,
    Tail,
    TailWag,
    Attention,
    Distance,
    Radius,
}

impl ParamKey {
    fn parse(name: &str) -> Option<ParamKey> {
        Some(match name {
            "speed" => ParamKey::Speed,
            "standoff" => ParamKey::Standoff,
            "crouch" => ParamKey::Crouch,
            "lean" => ParamKey::Lean,
            "head_height" => ParamKey::HeadHeight,
            "ears" => ParamKey::Ears,
            "tail" => ParamKey::Tail,
            "tail_wag" => ParamKey::TailWag,
            "attention" => ParamKey::Attention,
            "distance" => ParamKey::Distance,
            "radius" => ParamKey::Radius,
            _ => return None,
        })
    }
}

/// A validated policy ready to evaluate.
#[derive(Clone, Debug)]
pub(crate) struct Policy {
    pub behavior: BehaviorDef,
    pub graph: Compiled,
    pub utilities: Vec<Handle>,
    pub params: Vec<Vec<(ParamKey, Handle)>>,
}

impl Policy {
    pub fn compile(b: &BehaviorDef) -> Result<Policy, CoreError> {
        if b.intents.is_empty() {
            return Err(CoreError::Invalid("behavior.intents is empty".into()));
        }
        for (name, v) in [("hysteresis", b.hysteresis), ("min_commit", b.min_commit), ("urgent_margin", b.urgent_margin)] {
            if !v.is_finite() || v < 0.0 {
                return Err(CoreError::Invalid(format!("behavior.{name} must be finite and non-negative")));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for i in &b.intents {
            if i.id.is_empty() || !seen.insert(i.id.as_str()) {
                return Err(CoreError::Invalid(format!("intent id `{}` is empty or duplicated", i.id)));
            }
        }
        let graph = Compiled::compile(&b.graph, INPUTS)?;
        let mut utilities = Vec::new();
        let mut params = Vec::new();
        for i in &b.intents {
            utilities.push(graph.handle(&i.utility).map_err(|e| CoreError::Graph(format!("intent `{}` utility: {e}", i.id)))?);
            let mut ps = Vec::new();
            for (name, arg) in &i.params {
                let key = ParamKey::parse(name).ok_or_else(|| CoreError::UnknownParam(format!("intent `{}` param `{name}`", i.id)))?;
                let h = graph.handle(arg).map_err(|e| CoreError::Graph(format!("intent `{}` param `{name}`: {e}", i.id)))?;
                ps.push((key, h));
            }
            params.push(ps);
        }
        Ok(Policy { behavior: b.clone(), graph, utilities, params })
    }
}

/// Validate a policy without installing it.
pub fn validate_policy(behavior: &BehaviorDef) -> Result<(), CoreError> {
    Policy::compile(behavior).map(|_| ())
}

// ------------------------------------------------------------ default policy

fn r(s: &str) -> Arg {
    Arg::Ref(s.to_string())
}
fn k(v: f32) -> Arg {
    Arg::Num(v)
}

struct Builder {
    nodes: BTreeMap<String, Node>,
}

impl Builder {
    fn put(&mut self, name: &str, n: Node) {
        self.nodes.insert(name.to_string(), n);
    }
    fn mul(&mut self, name: &str, a: Arg, b: Arg) {
        self.put(name, Node::Mul { a, b });
    }
    fn add(&mut self, name: &str, a: Arg, b: Arg) {
        self.put(name, Node::Add { a, b });
    }
    fn inv(&mut self, name: &str, a: Arg) {
        self.put(name, Node::Inv { a });
    }
    fn smooth(&mut self, name: &str, lo: f32, hi: f32, x: Arg) {
        self.put(name, Node::Smoothstep { lo: k(lo), hi: k(hi), x });
    }
    fn lerp(&mut self, name: &str, a: f32, b: f32, t: Arg) {
        self.put(name, Node::Lerp { a: k(a), b: k(b), t });
    }
}

fn intent(id: &str, kind: IntentKind, utility: &str, params: &[(&str, &str)]) -> IntentDef {
    IntentDef { id: id.to_string(), kind, utility: r(utility), params: params.iter().map(|(n, v)| (n.to_string(), r(v))).collect() }
}

/// The default policy, using every [`IntentKind`].
///
/// The arc it produces for a still, unfamiliar thing: watch it while it is very new
/// (longer for timid creatures), approach once the first wariness has worn off, inspect
/// it up close while it is still interesting, then lose interest. Anything alarming
/// (a threat estimate, or something closing fast) turns into backing away, and real
/// fear into flight. Every term reads traits, state or the attended percept, so two
/// personalities diverge on the same stimulus.
pub fn default_behavior() -> BehaviorDef {
    let mut g = Builder { nodes: BTreeMap::new() };
    let max = |g: &mut Builder, name: &str, a: Arg, b: Arg| g.put(name, Node::Max { a, b });
    let clamp01 = |g: &mut Builder, name: &str, x: Arg| g.put(name, Node::Clamp { x, lo: k(0.0), hi: k(1.0) });

    // Dispositions.
    g.mul("bold_a", r("trait.confidence"), k(0.55));
    g.mul("bold_b", r("trait.curiosity"), k(0.45));
    g.add("boldness", r("bold_a"), r("bold_b"));
    g.inv("unconfident", r("trait.confidence"));
    g.mul("shy_a", r("trait.caution"), k(0.6));
    g.mul("shy_b", r("unconfident"), k(0.4));
    g.add("timidity", r("shy_a"), r("shy_b"));
    g.mul("timidity_sq", r("timidity"), r("timidity"));

    // The encounter.
    g.smooth("very_new", 0.55, 0.95, r("focus.novelty"));
    g.mul("wary", r("very_new"), r("timidity"));
    g.smooth("threat_g", 0.22, 0.55, r("focus.threat"));
    g.smooth("fast", 0.25, 0.8, r("focus.closing_speed"));
    g.mul("fast_shy_a", r("fast"), r("timidity"));
    g.mul("fast_shy_b", r("fast_shy_a"), k(1.4));
    clamp01(&mut g, "fast_shy", r("fast_shy_b"));
    max(&mut g, "alarm", r("threat_g"), r("fast_shy"));
    g.inv("unalarmed", r("alarm"));
    g.smooth("fear_g", 0.25, 0.6, r("state.fear"));
    g.inv("calm", r("fear_g"));
    g.smooth("interest_g", 0.05, 0.3, r("focus.interest"));
    g.smooth("interest_close", 0.03, 0.2, r("focus.interest"));
    g.smooth("far", 0.32, 0.6, r("focus.distance"));
    g.smooth("near_s", 0.35, 0.75, r("focus.distance"));
    g.inv("near", r("near_s"));
    g.smooth("within_reach_s", 0.5, 1.4, r("focus.distance"));
    g.inv("within_reach", r("within_reach_s"));

    // Observe: hold position and watch. Strong for the very new and the mildly alarming.
    g.mul("observe_wary", r("wary"), k(0.5));
    g.mul("observe_alarm", r("alarm"), k(0.3));
    g.mul("observe_interest", r("interest_g"), k(0.25));
    g.add("observe_a", r("observe_wary"), r("observe_alarm"));
    g.add("observe_b", r("observe_a"), r("observe_interest"));
    g.add("observe_c", r("observe_b"), k(0.12));
    g.mul("u_observe", r("focus.present"), r("observe_c"));

    // Approach: interest, held back by wariness and alarm, scaled by boldness.
    g.lerp("approach_drive", 0.4, 1.0, r("boldness"));
    g.mul("wary_brake_a", r("wary"), k(1.2));
    clamp01(&mut g, "wary_brake_b", r("wary_brake_a"));
    g.inv("unwary", r("wary_brake_b"));
    g.mul("approach_a", r("interest_g"), r("far"));
    g.mul("approach_b", r("approach_a"), r("calm"));
    g.mul("approach_c", r("approach_b"), r("approach_drive"));
    g.mul("approach_d", r("approach_c"), r("unwary"));
    g.mul("approach_e", r("approach_d"), r("unalarmed"));
    g.mul("u_approach", r("focus.present"), r("approach_e"));

    // Investigate: close-range inspection while the thing is still interesting.
    g.mul("investigate_a", r("near"), r("interest_close"));
    g.mul("investigate_b", r("investigate_a"), r("calm"));
    g.mul("investigate_c", r("investigate_b"), r("unalarmed"));
    g.mul("investigate_d", r("investigate_c"), k(0.9));
    g.mul("u_investigate", r("focus.present"), r("investigate_d"));

    // Retreat: back away from something alarming that is within reach.
    g.lerp("retreat_gain", 0.55, 1.1, r("timidity"));
    g.mul("retreat_a", r("alarm"), r("within_reach"));
    g.mul("retreat_b", r("retreat_a"), r("retreat_gain"));
    g.mul("u_retreat", r("focus.present"), r("retreat_b"));

    // Flee: fear takes over.
    g.smooth("flee_a", 0.55, 0.85, r("state.fear"));
    g.mul("u_flee", r("flee_a"), k(1.2));

    // Rest: fatigue, when nothing is frightening.
    g.smooth("tired", 0.6, 0.9, r("state.fatigue"));
    g.mul("rest_a", r("tired"), r("calm"));
    g.mul("u_rest", r("rest_a"), k(0.8));

    // Wander: a built-up urge to explore with nothing to attend to.
    g.inv("unoccupied", r("focus.present"));
    g.smooth("restless", 0.5, 0.9, r("state.curiosity"));
    g.lerp("wander_energy", 0.3, 0.8, r("trait.energy"));
    g.mul("wander_a", r("unoccupied"), r("restless"));
    g.mul("u_wander", r("wander_a"), r("wander_energy"));

    // Backflip: a built-up urge to play, when nothing is frightening or tiring. Once the
    // leap has begun the intent holds until the landing.
    g.smooth("playful", 0.72, 0.9, r("state.playfulness"));
    g.inv("fresh", r("tired"));
    g.mul("backflip_a", r("playful"), r("calm"));
    g.mul("backflip_b", r("backflip_a"), r("fresh"));
    g.mul("backflip_c", r("backflip_b"), k(0.9));
    g.mul("backflip_hold", r("body.flipping"), k(2.0));
    g.put("u_backflip", Node::Max { a: r("backflip_c"), b: r("backflip_hold") });

    // Idle baseline.
    g.add("u_idle", k(0.22), k(0.0));

    // Motor parameters that depend on personality and the moment.
    g.lerp("p_approach_standoff", 0.3, 0.75, r("timidity_sq"));
    g.lerp("approach_speed_a", 0.35, 0.8, r("boldness"));
    g.mul("approach_speed_b", r("wary"), k(0.5));
    g.inv("approach_speed_c", r("approach_speed_b"));
    g.mul("p_approach_speed", r("approach_speed_a"), r("approach_speed_c"));
    g.mul("approach_crouch_a", r("wary"), k(0.45));
    g.mul("approach_crouch_b", r("timidity"), k(0.08));
    g.add("p_approach_crouch", r("approach_crouch_a"), r("approach_crouch_b"));
    g.lerp("p_investigate_speed", 0.2, 0.4, r("boldness"));
    g.lerp("p_retreat_distance", 0.6, 1.4, r("timidity"));
    g.lerp("p_retreat_speed", 0.45, 0.8, r("alarm"));
    g.lerp("p_flee_distance", 1.8, 3.0, r("timidity"));
    g.lerp("p_wander_speed", 0.25, 0.5, r("trait.energy"));
    g.lerp("p_wander_radius", 0.6, 1.5, r("trait.energy"));

    BehaviorDef {
        graph: GraphDoc { nodes: g.nodes },
        intents: vec![
            intent("idle", IntentKind::Idle, "u_idle", &[]),
            intent("observe", IntentKind::Observe, "u_observe", &[]),
            intent(
                "approach",
                IntentKind::Approach,
                "u_approach",
                &[("standoff", "p_approach_standoff"), ("speed", "p_approach_speed"), ("crouch", "p_approach_crouch")],
            ),
            intent("investigate", IntentKind::Investigate, "u_investigate", &[("speed", "p_investigate_speed")]),
            intent("retreat", IntentKind::Retreat, "u_retreat", &[("distance", "p_retreat_distance"), ("speed", "p_retreat_speed")]),
            intent("flee", IntentKind::Flee, "u_flee", &[("distance", "p_flee_distance")]),
            intent("rest", IntentKind::Rest, "u_rest", &[]),
            intent("wander", IntentKind::Wander, "u_wander", &[("speed", "p_wander_speed"), ("radius", "p_wander_radius")]),
            intent("backflip", IntentKind::Backflip, "u_backflip", &[]),
        ],
        hysteresis: 0.08,
        min_commit: 0.8,
        urgent_margin: 0.35,
    }
}
