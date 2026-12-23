//! Tool family: the physical body of a creature (docs/physics.md): inspection, the settle and
//! strength checks, learning goal skills and reading them back.
//!
//! The tools are thin wrappers around the functions below, which take the [`World`] directly so
//! they can be exercised without a GPU-backed session.
use crate::session::{Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use thrum_physics::{Goal, LearnConfig, SkillCache, SkillLearner};
use thrum_sim::World;

/// Parameters of `physics.inspect` and `physics.settle`.
#[derive(Deserialize, JsonSchema, Default)]
pub struct PhysicsRef {
    /// Creature id. Optional when exactly one creature is loaded.
    pub creature: Option<String>,
}

/// Parameters of `physics.skill`.
#[derive(Deserialize, JsonSchema, Default)]
pub struct SkillQuery {
    /// Creature id. Optional when exactly one creature is loaded.
    pub creature: Option<String>,
    /// Goal: `flip`, `stand` or `reach=<segment>@x,y,z`. Default `flip`.
    pub goal: Option<String>,
}

/// Parameters of `physics.learn`.
#[derive(Deserialize, JsonSchema, Default)]
pub struct Learn {
    /// Creature id. Optional when exactly one creature is loaded.
    pub creature: Option<String>,
    /// Goal: `flip`, `stand` or `reach=<segment>@x,y,z`. Default `flip`.
    pub goal: Option<String>,
    /// Rollouts the search may spend (default 240; each simulates the whole skill).
    pub budget: Option<usize>,
    /// Search seed (default 1). The same seed and budget learn the same skill.
    pub seed: Option<u64>,
    /// Keyframes of the motion (default 4).
    pub keyframes: Option<usize>,
    /// Length of the motion in seconds (default 2.5); one more second is simulated for the landing.
    pub duration: Option<f32>,
    /// Candidates per search generation (default: CMA-ES's own choice from the parameter count).
    pub population: Option<usize>,
}

fn pick(world: &World, id: &Option<String>) -> Result<String, ToolError> {
    match id {
        Some(id) => world.creature(id).map(|c| c.id.clone()).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`"))),
        None => match world.creatures.as_slice() {
            [c] => Ok(c.id.clone()),
            [] => Err(ToolError::invalid("no creature is loaded; call `creature.create` first")),
            _ => Err(ToolError::invalid("several creatures are loaded; pass `creature`")),
        },
    }
}

fn goal_of(text: &Option<String>) -> Result<Goal, ToolError> {
    Goal::parse(text.as_deref().unwrap_or("flip")).map_err(ToolError::invalid)
}

fn no_body(id: &str) -> ToolError {
    ToolError::failed(format!("creature `{id}` has no physical body (its body description could not be built)"))
}

/// `physics.inspect`: the body's segments, muscles, contacts and the last tick's diagnostics.
pub fn inspect(world: &World, p: PhysicsRef) -> ToolResult {
    let id = pick(world, &p.creature)?;
    let c = world.creature(&id).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`")))?;
    let desc = c.assets.physics.as_ref().ok_or_else(|| no_body(&id))?;
    let segments: Vec<Value> = desc
        .segments
        .iter()
        .map(|s| json!({"name": s.name, "mass_kg": s.mass, "length_m": s.length, "skin": s.skin, "median_section_m2": s.median_section}))
        .collect();
    let joints: Vec<Value> = desc
        .joints
        .iter()
        .map(|j| {
            json!({
                "name": j.name,
                "parent": desc.segments[j.parent].name,
                "child": desc.segments[j.child].name,
                "swing_rad": j.swing,
                "twist_rad": j.twist,
                "tau_max_nm": j.muscle.tau_max,
                "omega_max_rad_s": j.muscle.omega_max,
                "p_max_w": j.muscle.p_max,
            })
        })
        .collect();
    let live = match &c.physics {
        None => Value::Null,
        Some(ph) => {
            let b = &ph.body;
            let d = b.diagnostics();
            let contacts: Vec<Value> = b
                .contacts()
                .iter()
                .filter(|k| k.other.is_none())
                .map(|k| json!({"segment": desc.segments[k.segment].name, "point": [k.point.x, k.point.y, k.point.z], "impulse_ns": k.impulse, "depth_m": k.depth}))
                .collect();
            let com = b.center_of_mass();
            let root = b.root_transform();
            json!({
                "tick": b.tick(),
                "com": [com.x, com.y, com.z],
                "root_up": (root.r * thrum_core::Vec3::Y).to_array(),
                "max_segment_speed_m_s": b.max_segment_speed(),
                "contacts": contacts,
                "servo_positive_power_w": d.servo_positive_power,
                "servo_external_forces": d.servo_external_forces,
                "saturated_joints": d.joint_saturated.iter().filter(|n| **n > 0).count(),
                "balance": {
                    "lambda_trunk": d.balance_lambda_trunk,
                    "lambda_force": d.balance_lambda,
                    "lambda_servo": d.balance_lambda_servo,
                    "limit_trunk": format!("{:?}", d.balance_limit_trunk),
                    "limit_force": format!("{:?}", d.balance_limit_force),
                    "limit_servo": format!("{:?}", d.balance_limit_servo),
                    "force_n": d.balance_force.to_array(),
                    "trunk_torque_nm": d.balance_torque.to_array(),
                },
                "playing": ph.playback.as_ref().map(|pb| json!({"goal": pb.skill.goal.name(), "tick": pb.tick, "ticks": pb.skill.ticks()})),
                "skills": ph.library.skills.len(),
            })
        }
    };
    Ok(json!({
        "creature": id,
        "physics_mode": c.def.motor.physicality.runs_physical_body(),
        "physicality": c.def.motor.physicality.name(),
        "active": c.physics.is_some(),
        "total_mass_kg": desc.total_mass(),
        "segments": segments,
        "joints": joints,
        "live": live,
        "skill_library": c.skill_library_path().display().to_string(),
    }))
}

/// `physics.settle`: the strength and settle checks (simulated on the first call).
pub fn settle(world: &mut World, p: PhysicsRef) -> ToolResult {
    let id = pick(world, &p.creature)?;
    let c = world.creature_mut(&id).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`")))?;
    let report = c.assets.physics_report().cloned().ok_or_else(|| no_body(&id))?;
    let diagnostics: Vec<Value> =
        c.assets.gen_diagnostics.iter().filter(|d| d.code.starts_with("physics.")).map(|d| serde_json::to_value(d).unwrap_or(Value::Null)).collect();
    Ok(json!({"creature": id, "report": report, "diagnostics": diagnostics}))
}

/// The creature's skill library: the live one in physics mode, otherwise the file.
fn library(world: &World, id: &str) -> Result<SkillCache, ToolError> {
    let c = world.creature(id).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`")))?;
    match &c.physics {
        Some(ph) => Ok(ph.library.clone()),
        None => SkillCache::load(&c.skill_library_path()).map_err(ToolError::failed),
    }
}

/// `physics.skill`: the learnt skill for a goal on the creature's current body, or `null`.
pub fn skill(world: &World, p: SkillQuery) -> ToolResult {
    let id = pick(world, &p.creature)?;
    let goal = goal_of(&p.goal)?;
    let c = world.creature(&id).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`")))?;
    let desc = c.assets.physics.as_ref().ok_or_else(|| no_body(&id))?;
    let lib = library(world, &id)?;
    let found = lib.get(desc, &goal).map(|s| {
        json!({
            "goal": s.goal.name(),
            "score": s.score,
            "rest_score": s.rest_score,
            "achievement": s.achievement,
            "seed": s.seed,
            "budget": s.budget,
            "evaluations": s.evaluations,
            "duration_s": s.duration,
            "keyframes": s.keyframes,
            "desc_hash": format!("{:016x}", s.desc_hash),
        })
    });
    Ok(json!({"creature": id, "goal": goal.name(), "skill": found}))
}

/// `physics.learn`: learn a goal's skill on the creature's own body, store it in the creature's
/// skill library (live and on disk) and return what it achieved. Synchronous.
pub fn learn(world: &mut World, p: Learn) -> ToolResult {
    let id = pick(world, &p.creature)?;
    let goal = goal_of(&p.goal)?;
    let defaults = LearnConfig::default();
    let cfg = LearnConfig {
        keyframes: p.keyframes.unwrap_or(defaults.keyframes).clamp(1, 12),
        duration: p.duration.unwrap_or(defaults.duration).clamp(0.2, 10.0),
        budget: p.budget.unwrap_or(defaults.budget).clamp(1, 100_000),
        seed: p.seed.unwrap_or(defaults.seed),
        population: p.population.unwrap_or(defaults.population),
        ..defaults
    };
    let mut lib = library(world, &id)?;
    let c = world.creature_mut(&id).ok_or_else(|| ToolError::invalid(format!("unknown creature `{id}`")))?;
    let desc = c.assets.physics.clone().ok_or_else(|| no_body(&id))?;
    let t = std::time::Instant::now();
    let mut learner = SkillLearner::new(&desc, &c.assets.skeleton, &goal, &cfg).map_err(ToolError::failed)?;
    let dims = learner.dims();
    let skill = learner.learn().map_err(ToolError::failed)?;
    let seconds = t.elapsed().as_secs_f32();
    let out = json!({
        "creature": id,
        "goal": goal.name(),
        "score": skill.score,
        "rest_score": skill.rest_score,
        "achievement": skill.achievement,
        "evaluations": skill.evaluations,
        "parameters": dims,
        "seconds": seconds,
        "library": c.skill_library_path().display().to_string(),
    });
    lib.insert(skill);
    let path = c.skill_library_path();
    lib.save(&path).map_err(ToolError::failed)?;
    if let Some(ph) = c.physics.as_mut() {
        ph.library = lib;
    }
    Ok(out)
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "physics.inspect",
            "physics",
            "The creature's physical body: segments (mass, skin), joints (limits and muscle peak torque, speed and power), and in physics mode the live state: contacts, centre of mass, muscle power, balance scales and any skill playing.",
            PhysicsRef,
            |s: &mut Session, p| inspect(&s.world, p)
        ),
        tool!(
            "physics.settle",
            "physics",
            "The body's strength check (can each joint hold its static share of the weight) and settle check (released at rest, does it stay standing), simulated on the first call and cached.",
            PhysicsRef,
            |s: &mut Session, p| settle(&mut s.world, p)
        ),
        tool!(
            "physics.learn",
            "physics",
            "Learn a goal skill (flip, stand, reach=<segment>@x,y,z) on the creature's own physical body by a seeded search over keyframed muscle targets, store it in the creature's skill library (assets/skills/<id>.skills.json) and return what the body achieved. Synchronous: each rollout simulates the whole skill, so the default budget takes minutes in a release build and much longer in a debug build.",
            Learn,
            |s: &mut Session, p| learn(&mut s.world, p)
        ),
        tool!(
            "physics.skill",
            "physics",
            "The learnt skill for a goal on the creature's current body: its score, the score of lying still, and the achievement report; `skill` is null when none fits.",
            SkillQuery,
            |s: &mut Session, p| skill(&s.world, p)
        ),
    ]
}
