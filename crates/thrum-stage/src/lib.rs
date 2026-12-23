//! Characters in a scene, without a picture of either.
//!
//! * [`World`] answers questions about the place: how high is the ground here, am I blocked, how do
//!   I get there. It is made from the scene's description, never from what is drawn.
//! * [`Actor`] is somebody in it: where they are, how fast they go, what they are doing.
//! * [`Role`] decides what an actor wants: the player's thumb, a round of errands, following someone.
//! * [`Kit`] is all a character may say here: how fast it can go and how long its moves take. Moves
//!   have names (`attack`, `sit`), and each character has its own animation for a name.
//!
//! Replacing a role turns the player into an NPC; replacing a kit is half of changing a character,
//! the other half being the picture. Neither touches the rest.
mod actor;
mod role;
mod world;

pub use actor::{Actor, Deed, Doing, Intent, Kit, Showing, HEIGHT, RADIUS};
pub use role::Role;
pub use world::{Description, Land, Solid, Spot, Thing, World};

use std::collections::BTreeMap;
use thrum_core::glam::Vec2;
use thrum_core::Vec3;

/// Seconds in one step of the simulation.
pub const STEP: f32 = 1.0 / 60.0;

/// What the player asks for. The presses are used up by the next step.
#[derive(Clone, Debug, Default)]
pub struct Input {
    /// Ground direction in the world, at most 1 long; the length is how hard to go.
    pub go: Vec2,
    /// Look this way, whatever the direction walked.
    pub face: Option<f32>,
    pub jump: bool,
    pub deed: Option<String>,
    /// Use the spot at hand, or leave the one in use.
    pub use_spot: bool,
}

/// A scene under way.
pub struct Stage {
    pub world: World,
    pub actors: Vec<Actor>,
    pub input: Input,
    roles: BTreeMap<String, Role>,
}

impl Stage {
    /// Set the scene. Everyone starts with a plain kit until they are given their own.
    pub fn new(d: &Description) -> Result<Stage, String> {
        let world = World::new(d)?;
        let mut roles = BTreeMap::from([("player".to_string(), Role::Player), ("companion".to_string(), Role::companion())]);
        for (name, stops) in &d.rounds {
            let stops =
                stops.iter().map(|(spot, s)| world.spot(spot).map(|i| (i, *s)).ok_or_else(|| format!("round `{name}` goes to `{spot}`, which is not there")));
            roles.insert(name.clone(), Role::rounds(stops.collect::<Result<_, _>>()?));
        }
        let mut stage = Stage { world, actors: Vec::new(), input: Input::default(), roles };
        for a in &d.actors {
            let at = Vec2::from(a.at);
            stage.actors.push(Actor::new(&a.id, Vec3::new(at.x, stage.world.ground(at), at.y), a.yaw.to_radians()));
            stage.set_role(stage.actors.len() - 1, &a.role)?;
        }
        Ok(stage)
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.actors.iter().position(|a| a.id == id)
    }

    pub fn player(&self) -> Option<usize> {
        self.actors.iter().position(|a| a.role == "player")
    }

    /// Put someone else in charge of an actor. There is one player: whoever was it takes over what
    /// this actor was up to.
    pub fn set_role(&mut self, who: usize, role: &str) -> Result<(), String> {
        let mind = self.roles.get(role).ok_or_else(|| format!("there is no role `{role}`"))?.clone();
        if role == "player" {
            if let Some(old) = self.player().filter(|p| *p != who) {
                let was = if self.actors[who].role.is_empty() { "companion".to_string() } else { self.actors[who].role.clone() };
                self.actors[old].mind = self.roles[&was].clone();
                self.actors[old].role = was;
            }
        }
        self.actors[who].mind = mind;
        self.actors[who].role = role.to_string();
        Ok(())
    }

    /// Give an actor another character's abilities. It stays where it is.
    pub fn set_kit(&mut self, who: usize, kit: Kit) {
        self.actors[who].set_kit(kit);
    }

    /// The spot an actor could use from where it stands.
    pub fn at_hand(&self, who: usize) -> Option<usize> {
        let p = self.actors[who].flat();
        (self.world.spots.iter().enumerate())
            .map(|(i, s)| (i, s.from.distance(p).min(s.at.distance(p))))
            .filter(|(i, d)| *d < 1.3 && !self.world.spots[*i].quiet && !self.taken(*i, who))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Whether anyone but `who` is using a spot.
    pub fn taken(&self, spot: usize, who: usize) -> bool {
        self.actors.iter().enumerate().any(|(i, a)| i != who && a.spot() == Some(spot))
    }

    /// Move everything on by [`STEP`].
    pub fn step(&mut self) {
        for i in 0..self.actors.len() {
            let mut mind = std::mem::replace(&mut self.actors[i].mind, Role::Player);
            let intent = mind.decide(self, i);
            self.actors[i].mind = mind;
            let others: Vec<(Vec2, f32)> =
                (self.actors.iter().enumerate()).filter(|(k, _)| *k != i).map(|(_, a)| (a.flat(), if a.spot().is_some() { 1.0 } else { 0.5 })).collect();
            self.actors[i].step(&self.world, &others, intent);
        }
        self.input = Input { go: self.input.go, face: self.input.face, ..Default::default() };
    }
}
