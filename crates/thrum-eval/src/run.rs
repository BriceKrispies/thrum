//! Running a scenario against a creature definition and judging the outcome.
use crate::metrics::{MetricsAccumulator, MotionMetrics};
use crate::scenario::{Expectation, Scenario};
use crate::score::{score, Scores};
use crate::EvalError;
use serde::{Deserialize, Serialize};
use thrum_core::def::CreatureDef;
use thrum_core::trace::TraceEvent;
use thrum_core::Vec3;
use thrum_sim::{compare, summarize, Sample, World, DT};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActorResult {
    pub id: String,
    /// Head revision id of the creature definition that ran.
    pub revision: String,
    pub metrics: MotionMetrics,
    /// `BehaviorSummary` as JSON.
    pub behavior: serde_json::Value,
    pub scores: Scores,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExpectationResult {
    pub expectation: Expectation,
    pub passed: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub format_version: u32,
    pub scenario: String,
    /// Base definition id.
    pub creature: String,
    pub ticks: u64,
    pub final_hash: String,
    /// `Some` when the scenario was run twice.
    pub deterministic: Option<bool>,
    pub actors: Vec<ActorResult>,
    pub expectations: Vec<ExpectationResult>,
    pub passed: bool,
    /// `BehaviorDiff` for each `Differs` expectation.
    pub differences: Vec<serde_json::Value>,
}

pub struct RunOutput {
    pub result: ScenarioResult,
    pub trace: Vec<TraceEvent>,
    pub world: World,
}

fn sim_err(e: impl std::fmt::Display) -> EvalError {
    EvalError::Sim(e.to_string())
}

fn actor_index(scenario: &Scenario, suffix: &str) -> Option<usize> {
    scenario.actors.iter().position(|a| a.id_suffix == suffix)
}

/// A stimulus aimed at a creature may name a scenario actor by its id suffix (empty for the
/// actor without one), since the library does not know the creature's id; it is resolved to
/// `<def.id><suffix>`.
fn for_actors(kind: &thrum_core::world::StimulusKind, scenario: &Scenario, def: &CreatureDef) -> thrum_core::world::StimulusKind {
    use thrum_core::world::StimulusKind as K;
    let resolve = |c: &String| if actor_index(scenario, c).is_some() { format!("{}{}", def.id, c) } else { c.clone() };
    match kind {
        K::Direct { creature, drive } => K::Direct { creature: resolve(creature), drive: drive.clone() },
        K::Act { creature, action } => K::Act { creature: resolve(creature), action: *action },
        K::Steer { creature, to, speed } => K::Steer { creature: resolve(creature), to: *to, speed: *speed },
        other => other.clone(),
    }
}

/// Build the world for a scenario without stepping it.
pub fn setup(scenario: &Scenario, def: &CreatureDef) -> Result<World, EvalError> {
    if scenario.actors.is_empty() {
        return Err(EvalError::Invalid(format!("scenario `{}` has no actors", scenario.id)));
    }
    for e in &scenario.expect {
        let refs: Vec<&str> = match e {
            Expectation::TimeIn { actor, .. }
            | Expectation::Never { actor, .. }
            | Expectation::EndsWithin { actor, .. }
            | Expectation::EndsBeyond { actor, .. } => vec![actor.as_str()],
            Expectation::Differs { a, b } => vec![a.as_str(), b.as_str()],
            Expectation::MetricAtMost { .. } => vec![],
        };
        for r in refs {
            if actor_index(scenario, r).is_none() {
                return Err(EvalError::Invalid(format!("scenario `{}` expects on unknown actor `{r}`", scenario.id)));
            }
        }
    }
    let mut world = World::new();
    world.env = scenario.env.clone();
    for a in &scenario.actors {
        let mut d = def.clone();
        d.id = format!("{}{}", def.id, a.id_suffix);
        let id = d.id.clone();
        world.add_creature(d, Vec3::from(a.pos), a.yaw).map_err(sim_err)?;
        for (path, value) in &a.overrides {
            world.set_param(&id, path, *value, "scenario").map_err(sim_err)?;
        }
    }
    for s in &scenario.stimuli {
        world.inject_at(s.tick, for_actors(&s.kind, scenario, def));
    }
    Ok(world)
}

fn seconds_in(samples: &[Sample], intents: &[String]) -> f32 {
    samples.iter().filter(|s| intents.contains(&s.intent)).count() as f32 * DT
}

fn ground_distance(p: Vec3, q: [f32; 3]) -> f32 {
    ((p.x - q[0]).powi(2) + (p.z - q[2]).powi(2)).sqrt()
}

fn evaluate(scenario: &Scenario, world: &World, actors: &[ActorResult], differences: &mut Vec<serde_json::Value>) -> Vec<ExpectationResult> {
    let mut out = Vec::new();
    for e in &scenario.expect {
        let (passed, detail) = match e {
            Expectation::TimeIn { actor, intents, min_seconds } => match actor_index(scenario, actor) {
                Some(i) => {
                    let t = seconds_in(&world.history[i], intents);
                    (t >= *min_seconds, format!("{t:.2} s in [{}], needed at least {min_seconds:.2} s", intents.join(", ")))
                }
                None => (false, format!("unknown actor `{actor}`")),
            },
            Expectation::Never { actor, intents } => match actor_index(scenario, actor) {
                Some(i) => {
                    let t = seconds_in(&world.history[i], intents);
                    (t == 0.0, format!("{t:.2} s in [{}], needed none", intents.join(", ")))
                }
                None => (false, format!("unknown actor `{actor}`")),
            },
            Expectation::EndsWithin { actor, point, distance } | Expectation::EndsBeyond { actor, point, distance } => match actor_index(scenario, actor) {
                Some(i) => match world.history[i].last() {
                    Some(last) => {
                        let d = ground_distance(last.pos, *point);
                        if matches!(e, Expectation::EndsWithin { .. }) {
                            (d <= *distance, format!("ended {d:.2} m from the point, needed within {distance:.2} m"))
                        } else {
                            (d >= *distance, format!("ended {d:.2} m from the point, needed beyond {distance:.2} m"))
                        }
                    }
                    None => (false, "no samples recorded".to_string()),
                },
                None => (false, format!("unknown actor `{actor}`")),
            },
            Expectation::Differs { a, b } => match (actor_index(scenario, a), actor_index(scenario, b)) {
                (Some(i), Some(j)) => {
                    let diff = compare(&world.history[i], &world.history[j]);
                    let detail = diff.summary.clone();
                    let passed = diff.different;
                    differences.push(serde_json::to_value(&diff).unwrap_or(serde_json::Value::Null));
                    (passed, detail)
                }
                _ => (false, format!("unknown actor `{a}` or `{b}`")),
            },
            Expectation::MetricAtMost { metric, max } => {
                if !crate::metrics::MotionMetrics::names().contains(&metric.as_str()) {
                    (false, format!("unknown metric `{metric}`"))
                } else {
                    let mut worst: Option<f32> = None;
                    for a in actors {
                        if let Some(v) = a.metrics.get(metric) {
                            worst = Some(worst.map_or(v, |w| w.max(v)));
                        }
                    }
                    match worst {
                        Some(v) => (v <= *max, format!("{metric} = {v:.5}, needed at most {max:.5}")),
                        None => (true, format!("{metric} was not measured")),
                    }
                }
            }
        };
        out.push(ExpectationResult { expectation: e.clone(), passed, detail });
    }
    out
}

/// Fraction of expectations that passed (1 when there are none).
pub(crate) fn pass_fraction(expectations: &[ExpectationResult]) -> f32 {
    if expectations.is_empty() {
        1.0
    } else {
        expectations.iter().filter(|e| e.passed).count() as f32 / expectations.len() as f32
    }
}

/// Run a scenario to completion. `on_tick` is called after every tick.
pub fn run(scenario: &Scenario, def: &CreatureDef, on_tick: &mut dyn FnMut(&World)) -> Result<RunOutput, EvalError> {
    let mut world = setup(scenario, def)?;
    let mut accs: Vec<MetricsAccumulator> = scenario.actors.iter().map(|_| MetricsAccumulator::new()).collect();
    let ticks = scenario.ticks();
    for _ in 0..ticks {
        world.step();
        for (acc, c) in accs.iter_mut().zip(world.creatures.iter()) {
            acc.push(&c.frame.diag, &c.intent);
        }
        on_tick(&world);
    }

    let mut actors = Vec::new();
    for (i, acc) in accs.iter().enumerate() {
        let c = &world.creatures[i];
        let behavior = serde_json::to_value(summarize(&world.history[i]))?;
        let metrics = acc.finish();
        actors.push(ActorResult { id: c.id.clone(), revision: c.revisions.head().id.clone(), scores: score(&metrics, 1.0, true), metrics, behavior });
    }
    let mut differences = Vec::new();
    let expectations = evaluate(scenario, &world, &actors, &mut differences);
    let frac = pass_fraction(&expectations);
    for a in &mut actors {
        a.scores = score(&a.metrics, frac, true);
    }
    let passed = expectations.iter().all(|e| e.passed);
    tracing::debug!(scenario = %scenario.id, creature = %def.id, ticks, passed, "scenario finished");
    let result = ScenarioResult {
        format_version: thrum_core::FORMAT_VERSION,
        scenario: scenario.id.clone(),
        creature: def.id.clone(),
        ticks: world.tick,
        final_hash: format!("{:016x}", world.state_hash()),
        deterministic: None,
        actors,
        expectations,
        passed,
        differences,
    };
    let trace = world.trace.clone();
    Ok(RunOutput { result, trace, world })
}

/// Run twice and set `deterministic` from equal final hashes and equal metrics.
pub fn run_checked(scenario: &Scenario, def: &CreatureDef) -> Result<RunOutput, EvalError> {
    let mut first = run(scenario, def, &mut |_| {})?;
    let second = run(scenario, def, &mut |_| {})?;
    let same = first.result.final_hash == second.result.final_hash
        && first.result.actors.len() == second.result.actors.len()
        && first.result.actors.iter().zip(second.result.actors.iter()).all(|(a, b)| a.metrics == b.metrics);
    first.result.deterministic = Some(same);
    if !same {
        let frac = pass_fraction(&first.result.expectations);
        for a in &mut first.result.actors {
            a.scores = score(&a.metrics, frac, false);
        }
    }
    Ok(first)
}
