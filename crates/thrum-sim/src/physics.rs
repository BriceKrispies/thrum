//! Physics mode (docs/physics.md, section 5): a creature whose `motor.physics` is on is also a
//! [`PhysicalBody`]. Each tick the kinematic motor proposes a pose, a [`Controller`] tracks it with
//! the body's muscles, and the creature's frame and the mind's feedback are read back from the
//! physical state. A goal intent (`Backflip` -> the `flip` goal) plays a learnt [`Skill`] from the
//! creature's skill library through the servos instead; without a fitting skill the body holds its
//! rest pose and a `physics.no_skill` trace event names the tool that learns one. Skills are never
//! learnt inside a tick.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thrum_core::def::IntentKind;
use thrum_core::hash::StateHasher;
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::Xf;
use thrum_core::skeleton::{Pose, Skeleton};
use thrum_core::trace::{Stage, TraceEvent};
use thrum_core::world::Terrain;
use thrum_core::{Quat, Vec3};
use thrum_physics::{Controller, ControllerState, Goal, PhysicalBody, PhysicalBodyDesc, Skill, SkillCache};

const TICK_DT: f32 = 1.0 / 60.0;

/// Where a creature's skill library lives under an asset root.
pub fn skill_library_path(asset_root: &Path, creature_id: &str) -> PathBuf {
    asset_root.join("assets").join("skills").join(format!("{creature_id}.skills.json"))
}

/// The goal an intent kind names, if any.
pub fn goal_of(kind: IntentKind) -> Option<Goal> {
    match kind {
        IntentKind::Backflip => Some(Goal::Flip),
        _ => None,
    }
}

/// A skill being played: the skill itself (so a snapshot resumes it even if the library changed)
/// and how many ticks of it have run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Playback {
    pub skill: Skill,
    pub tick: u32,
}

/// The serializable physical state of a creature, part of a simulation snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhysicsSnapshot {
    /// [`PhysicalBody::snapshot`] bytes.
    pub body: Vec<u8>,
    pub controller: ControllerState,
    #[serde(default)]
    pub playback: Option<Playback>,
    #[serde(default)]
    pub goal_done: bool,
    /// The skill library in force, so a replay plays the same skills whatever is on disk.
    #[serde(default)]
    pub skills: SkillCache,
}

/// What one physics tick produced.
pub struct PhysicsTick {
    pub root: Xf,
    pub pose: Pose,
    pub feedback: BodyFeedback,
    pub events: Vec<TraceEvent>,
}

/// A creature's physical body and what drives it.
pub struct PhysicsState {
    pub body: PhysicalBody,
    pub controller: Controller,
    /// Learnt skills of this creature, by body hash and goal.
    pub library: SkillCache,
    pub playback: Option<Playback>,
    /// The current goal intent has already been served (played, or found without a skill); the
    /// next one starts when the intent changes.
    pub goal_done: bool,
    rest: Pose,
}

impl PhysicsState {
    /// The body of `desc` standing at `pos` (on the terrain) facing `yaw`, servos on, at rest.
    pub fn new(desc: &PhysicalBodyDesc, skeleton: &Skeleton, terrain: &Terrain, pos: Vec3, yaw: f32, library: SkillCache) -> Result<Self, String> {
        if desc.bone_segment.len() != skeleton.bones.len() {
            return Err(format!("the physical body has {} bones, the skeleton {}", desc.bone_segment.len(), skeleton.bones.len()));
        }
        let ground = terrain.height(pos.x, pos.z);
        let root = Xf::new(Vec3::new(pos.x, ground + 0.01 - desc.lowest_point_y(), pos.z), Quat::from_rotation_y(yaw));
        let mut body = PhysicalBody::new(desc, terrain, root);
        body.set_servos(true);
        body.set_gravity_compensation(1.0);
        let controller = Controller::new(desc, skeleton);
        Ok(Self { body, controller, library, playback: None, goal_done: false, rest: skeleton.rest_pose() })
    }

    /// Hash of the physical state (body, controller and playback), bit-exact.
    #[allow(clippy::should_implement_trait)]
    pub fn hash(&self, h: &mut StateHasher) {
        self.body.hash(h);
        let c = self.controller.state();
        h.f32(c.omega).f32(c.deliverable).u32(c.balance as u32);
        match &self.playback {
            Some(p) => h.u32(1).u32(p.tick).f32(p.skill.score),
            None => h.u32(0),
        };
        h.u32(self.goal_done as u32);
    }

    pub fn snapshot(&self) -> PhysicsSnapshot {
        PhysicsSnapshot {
            body: self.body.snapshot(),
            controller: self.controller.state(),
            playback: self.playback.clone(),
            goal_done: self.goal_done,
            skills: self.library.clone(),
        }
    }

    /// Continue from a snapshot taken from a body of the same description.
    pub fn restore(&mut self, snap: &PhysicsSnapshot) -> Result<(), String> {
        self.body.restore(&snap.body)?;
        self.controller.restore_state(snap.controller);
        self.playback = snap.playback.clone();
        self.goal_done = snap.goal_done;
        self.library = snap.skills.clone();
        Ok(())
    }

    /// The skill the library holds for this body and `goal`.
    pub fn skill(&self, goal: &Goal) -> Option<&Skill> {
        self.library.get(self.body.desc(), goal)
    }

    /// One tick: track the motor's pose (or play the goal's skill, or hold rest without one),
    /// step the body, and read the frame and feedback back.
    pub fn tick(
        &mut self,
        tick: u64,
        creature: &str,
        intent: &MotorIntent,
        motor_pose: &Pose,
        motor_vel: Vec3,
        base: &BodyFeedback,
    ) -> Result<PhysicsTick, String> {
        let mut events = Vec::new();
        let goal = goal_of(intent.kind);
        if goal.is_none() {
            self.goal_done = false;
        }
        if let (Some(goal), None, false) = (&goal, &self.playback, self.goal_done) {
            match self.skill(goal).cloned() {
                Some(skill) => {
                    events.push(
                        TraceEvent::new(
                            tick,
                            creature,
                            Stage::Motor,
                            "physics.skill_start",
                            format!("plays its learnt `{}` skill ({:.1} s): {}", goal.name(), skill.duration + skill.tail, skill.achievement.summary),
                        )
                        .cause(intent.intent_id.clone()),
                    );
                    self.playback = Some(Playback { skill, tick: 0 });
                }
                None => {
                    events.push(
                        TraceEvent::new(
                            tick,
                            creature,
                            Stage::Motor,
                            "physics.no_skill",
                            format!(
                                "no `{}` skill for this body; it holds still. Learn one with physics.learn {{\"creature\": \"{creature}\", \"goal\": \"{}\"}}",
                                goal.name(),
                                goal.name()
                            ),
                        )
                        .cause(intent.intent_id.clone())
                        .data(serde_json::json!({ "goal": goal.name(), "tool": "physics.learn" })),
                    );
                    self.goal_done = true;
                }
            }
        }
        let mut flipping = false;
        if let Some(pb) = self.playback.as_mut() {
            // The skill was learnt with servos and gravity feed-forward only: no balance layer.
            let targets = pb.skill.targets_at(pb.tick as f32 * TICK_DT);
            self.body.set_balance_task(None);
            self.body.set_gravity_compensation(1.0);
            self.body.set_targets(&targets)?;
            self.body.step_tick();
            pb.tick += 1;
            if pb.tick as usize >= pb.skill.ticks() {
                events.push(
                    TraceEvent::new(tick, creature, Stage::Motor, "physics.skill_end", format!("finished its `{}` skill", pb.skill.goal.name()))
                        .cause(intent.intent_id.clone()),
                );
                self.playback = None;
                self.goal_done = true;
            } else {
                flipping = matches!(pb.skill.goal, Goal::Flip);
            }
        } else if goal.is_some() {
            // A goal without a skill (or just finished): hold the rest pose.
            self.controller.set_desired_velocity(Vec3::ZERO);
            self.controller.step(&mut self.body, &self.rest)?;
        } else {
            self.controller.set_desired_velocity(motor_vel);
            self.controller.step(&mut self.body, motor_pose)?;
        }
        if !self.body.is_finite() {
            return Err("the physical body's state is no longer finite".into());
        }
        let mut feedback = self.controller.feedback(&self.body, base);
        feedback.flipping = flipping;
        Ok(PhysicsTick { root: self.controller.root_transform(&self.body), pose: self.controller.pose(&self.body), feedback, events })
    }
}
