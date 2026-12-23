//! Motor-control parameters: bounded, named, overridable per creature and re-computable
//! every tick by the creature's motor graph.
use std::collections::BTreeMap;
use thrum_core::def::{MotorDef, ParamSpec};
use thrum_core::graph::{Arg, Compiled, Handle};
use thrum_core::CoreError;

const fn p(name: &'static str, min: f32, max: f32, default: f32, doc: &'static str) -> ParamSpec {
    ParamSpec { name, min, max, default, doc }
}

/// Every motor parameter. Lengths are fractions of leg length unless stated.
pub const SPECS: &[ParamSpec] = &[
    p("top_speed", 0.25, 2.0, 1.0, "top speed as a multiple of the Froude limit sqrt(froude_max g L)"),
    p("froude_max", 0.5, 12.0, 4.0, "Froude number of the fastest gallop (Fr_max); sets the top speed from leg length"),
    p("max_stride_hz", 1.0, 10.0, 3.2, "most strides per second; faster cadence becomes longer, floatier strides so the legs stay readable"),
    p("fr_walk", 0.2, 1.2, 0.35, "Froude number where walk gives way to trot (quadruped; JSON transitions.walk_to_trot)"),
    p("fr_canter", 1.2, 3.5, 1.5, "Froude number where trot gives way to canter (JSON gaits.canter.froude_band)"),
    p("fr_gallop", 1.6, 4.5, 2.5, "Froude number where canter gives way to gallop (JSON transitions.trot_to_gallop)"),
    p("gait_blend", 0.02, 1.0, 0.3, "Froude width over which one gait blends into the next"),
    p("gait_hysteresis", 0.0, 0.4, 0.08, "Froude margin before the reported gait changes"),
    p("duty_scale", 0.6, 1.4, 1.0, "multiplier on every gait's duty factor (share of the cycle a foot is down)"),
    p("spine_flex", 0.0, 2.5, 1.0, "spine flexion and extension through the canter and gallop stride"),
    p("head_counter", 0.0, 2.0, 1.0, "how far the head counter-rotates against the spine's stride motion"),
    p("lead_roll", 0.0, 2.5, 1.0, "roll of the girdles with the lateral pair in canter and gallop"),
    p("accel", 0.2, 12.0, 2.4, "acceleration in top speeds per second"),
    p("turn_rate", 0.5, 12.0, 3.6, "maximum body turn rate (rad/s)"),
    p("step_length", 0.2, 1.4, 1.0, "stride length as a multiple of the Alexander stride 2.3 L Fr^0.3"),
    p("step_height", 0.05, 0.8, 0.32, "foot lift at mid swing"),
    p("step_time", 0.08, 0.6, 0.22, "swing duration at rest (s); shortens with speed"),
    p("stance_width", 0.6, 1.8, 1.0, "lateral foot spacing multiplier"),
    p("bob", 0.0, 2.0, 1.0, "how strongly gait drives vertical body motion"),
    p("sway", 0.0, 2.5, 1.0, "weight shift towards the supporting feet"),
    p("lean_into_motion", 0.0, 2.5, 1.0, "body pitch with acceleration and roll into turns"),
    p("breath_rate", 0.1, 1.5, 0.42, "resting breaths per second"),
    p("breath_depth", 0.0, 2.5, 1.0, "breathing amplitude"),
    p("blink_interval", 0.8, 12.0, 3.4, "mean seconds between blinks"),
    p("head_speed", 0.3, 6.0, 2.4, "head tracking response (Hz)"),
    p("eye_speed", 2.0, 20.0, 9.0, "eye tracking response (Hz)"),
    p("head_share", 0.0, 1.0, 0.7, "share of a gaze shift taken by head and neck rather than eyes"),
    p("ear_liveliness", 0.0, 2.5, 1.0, "ear tracking, flicks and follow-through"),
    p("tail_liveliness", 0.0, 2.5, 1.0, "tail sway, wag and follow-through"),
    p("idle_drift", 0.0, 2.5, 1.0, "slow involuntary weight and posture drift when standing"),
    p("posture_speed", 0.3, 6.0, 1.8, "how quickly posture follows intention (Hz)"),
    p("arm_swing", 0.0, 2.5, 1.0, "arm counter-swing while walking"),
    p(
        "physics",
        0.0,
        1.0,
        0.0,
        "0 (default): locomotion is animated from the gait and its motion-capture reference, checked by the physics, and jumps run on the dynamic trunk; 1: the body is always the dynamic trunk, moved only by gravity and contacts",
    ),
];

/// Inputs available to a creature's motor graph, in order.
pub const GRAPH_INPUTS: &[&str] = &["arousal", "fear", "fatigue", "mood", "attention", "speed", "crouch"];

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Params {
    values: BTreeMap<&'static str, f32>,
}

impl Params {
    pub fn get(&self, name: &str) -> f32 {
        self.values.get(name).copied().unwrap_or(0.0)
    }
    pub fn all(&self) -> &BTreeMap<&'static str, f32> {
        &self.values
    }
}

/// A validated motor program: static parameter values plus compiled graph overrides.
#[derive(Clone, Debug)]
pub struct Program {
    base: Params,
    graph: Compiled,
    outputs: Vec<(&'static ParamSpec, Handle)>,
    slots: Vec<f32>,
}

impl Program {
    /// Validate and compile. Unknown parameter names, out-of-range values and graph
    /// errors are all rejected here, before anything becomes live.
    pub fn compile(def: &MotorDef) -> Result<Program, CoreError> {
        let mut values = BTreeMap::new();
        for s in SPECS {
            values.insert(s.name, s.default);
        }
        for (k, v) in &def.params {
            let spec = SPECS.iter().find(|s| s.name == k).ok_or_else(|| CoreError::UnknownParam(format!("motor.{k}")))?;
            if !v.is_finite() || *v < spec.min || *v > spec.max {
                return Err(CoreError::OutOfBounds { name: format!("motor.{k}"), value: *v, min: spec.min, max: spec.max });
            }
            values.insert(spec.name, *v);
        }
        let graph = Compiled::compile(&def.graph, GRAPH_INPUTS)?;
        // A graph node named after a parameter drives that parameter.
        let mut outputs = Vec::new();
        for s in SPECS {
            if def.graph.nodes.contains_key(s.name) {
                outputs.push((s, graph.handle(&Arg::Ref(s.name.to_string()))?));
            }
        }
        Ok(Program { base: Params { values }, graph, outputs, slots: Vec::new() })
    }

    /// Parameter values for this tick.
    pub fn eval(&mut self, inputs: &[f32; 7]) -> Params {
        let mut out = self.base.clone();
        if !self.outputs.is_empty() {
            self.graph.eval(inputs, &mut self.slots);
            for (spec, h) in &self.outputs {
                let v = self.graph.read(*h, inputs, &self.slots).clamp(spec.min, spec.max);
                out.values.insert(spec.name, v);
            }
        }
        out
    }

    pub fn base(&self) -> &Params {
        &self.base
    }
}
