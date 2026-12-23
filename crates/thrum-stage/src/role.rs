//! Who decides. A role looks at the stage and says what its actor wants; it never moves anyone.
use crate::actor::{Doing, Intent};
use crate::{Stage, STEP};
use thrum_core::glam::Vec2;

/// An ordinary walking pace (m/s).
const STROLL: f32 = 1.2;
/// Seconds a word with the player lasts, and before the next one.
const CHAT: f32 = 4.0;
const QUIET: f32 = 12.0;

#[derive(Clone, Debug)]
pub enum Role {
    /// Whoever holds the thumbstick.
    Player,
    /// Goes from spot to spot, does what is done there, and stops for a word with the player.
    Rounds { stops: Vec<(usize, f32)>, next: usize, busy: f32, way: Way, chat: f32 },
    /// Keeps the player company.
    Companion { way: Way, resting: bool },
}

/// A walk somewhere, under way.
#[derive(Clone, Debug, Default)]
pub struct Way {
    corners: Vec<Vec2>,
    to: Option<Vec2>,
    /// Seconds without getting anywhere.
    stuck: f32,
    /// Times a new way was looked for because of that.
    tries: u32,
    age: f32,
}

impl Way {
    /// The velocity that leads to `goal`, or none when there. Looks for a new way when the goal has
    /// moved or something is in the way.
    fn towards(&mut self, stage: &Stage, me: usize, goal: Vec2, speed: f32, near: f32) -> Option<Vec2> {
        let a = &stage.actors[me];
        let here = a.flat();
        if here.distance(goal) < near {
            *self = Way::default();
            return None;
        }
        self.age += STEP;
        self.stuck = if a.vel.length() < 0.25 * speed.min(a.kit.top) { self.stuck + STEP } else { 0.0 };
        let moved = self.to.is_none_or(|t| t.distance(goal) > 0.4) && (self.to.is_none() || self.age > 0.3);
        if moved || self.stuck > 1.0 {
            self.tries += u32::from(self.stuck > 1.0);
            self.corners = stage.world.path(here, goal).unwrap_or_default();
            (self.to, self.stuck, self.age) = (Some(goal), 0.0, 0.0);
        }
        while self.corners.len() > 1 && here.distance(self.corners[0]) < 0.25 {
            self.corners.remove(0);
        }
        let Some(to) = self.corners.first() else { return Some(Vec2::ZERO) };
        let mut dir = (*to - here).normalize_or_zero();
        // Step around people, all to the same side, so that two who meet do not mirror each other.
        for (i, o) in stage.actors.iter().enumerate() {
            let d = o.flat() - here;
            if i != me && d.length() < 1.3 && d.length() > 1e-3 && d.dot(dir) > 0.0 && o.flat().distance(goal) > near {
                dir += Vec2::new(dir.y, -dir.x) * (1.3 - d.length()) * 1.2;
            }
        }
        // Slow for the last step, so as to stop on the spot.
        let slow = if self.corners.len() == 1 { (here.distance(goal) / 0.5).clamp(0.4, 1.0) } else { 1.0 };
        Some(dir.normalize_or_zero() * speed * slow)
    }
}

impl Role {
    pub fn rounds(stops: Vec<(usize, f32)>) -> Role {
        Role::Rounds { stops, next: 0, busy: 0.0, way: Way::default(), chat: -QUIET }
    }

    pub fn companion() -> Role {
        Role::Companion { way: Way::default(), resting: true }
    }

    pub(crate) fn decide(&mut self, stage: &Stage, me: usize) -> Intent {
        let a = &stage.actors[me];
        let player = stage.player().filter(|p| *p != me).map(|p| &stage.actors[p]);
        let towards = |p: Vec2| {
            let d = p - a.flat();
            Some(d.x.atan2(d.y))
        };
        match self {
            Role::Player => {
                let i = &stage.input;
                let using = a.spot().is_some();
                Intent {
                    go: i.go.clamp_length_max(1.0) * a.kit.top,
                    brisk: true,
                    face: i.face,
                    jump: i.jump,
                    deed: i.deed.clone(),
                    spot: if i.use_spot && !using { stage.at_hand(me) } else { None },
                    leave: i.use_spot && using,
                    gesture: None,
                }
            }
            Role::Rounds { stops, next, busy, way, chat } => {
                let Some(&(spot, seconds)) = stops.get(*next % stops.len().max(1)) else { return Intent::default() };
                if let Doing::At { spot: at, leaving, .. } = a.doing {
                    if leaving.is_some() {
                        return Intent::default();
                    }
                    *busy += STEP;
                    let done = at != spot || *busy > seconds;
                    if done && at == spot {
                        (*next, *busy) = (*next + 1, 0.0);
                    }
                    return Intent { leave: done, ..Default::default() };
                }
                // A word with the player, if they come close; then not again for a while.
                *chat = (*chat - STEP).max(-QUIET);
                match player.filter(|p| p.flat().distance(a.flat()) < 1.7 && p.vel.length() < 0.8) {
                    Some(p) => {
                        if *chat <= -QUIET {
                            *chat = CHAT;
                        }
                        if *chat > 0.0 {
                            return Intent { face: towards(p.flat()), gesture: Some("talk".into()), ..Default::default() };
                        }
                    }
                    None => *chat = chat.min(0.0),
                }
                // Someone is there already, or there is no getting there: on to the next.
                if stage.taken(spot, me) || way.tries > 4 {
                    *way = Way::default();
                    *next += 1;
                    return Intent::default();
                }
                match way.towards(stage, me, stage.world.spots[spot].from, STROLL, 0.2) {
                    Some(go) => Intent { go, ..Default::default() },
                    None => Intent { spot: Some(spot), ..Default::default() },
                }
            }
            Role::Companion { way, resting } => {
                if a.spot().is_some() {
                    return Intent { leave: true, ..Default::default() };
                }
                let Some(p) = player else { return Intent::default() };
                let gap = p.flat().distance(a.flat());
                *resting = if *resting { gap < 2.6 } else { gap < 1.7 };
                if *resting {
                    *way = Way::default();
                    return Intent { face: towards(p.flat()), ..Default::default() };
                }
                // The further behind, the faster.
                let speed = STROLL + ((gap - 2.5) * 1.6).max(0.0) + if p.vel.length() > 2.0 { 1.0 } else { 0.0 };
                Intent { go: way.towards(stage, me, p.flat(), speed, 1.5).unwrap_or_default(), ..Default::default() }
            }
        }
    }
}
