//! Somebody in the scene: a place, a speed and something they are doing.
use crate::role::Role;
use crate::world::World;
use crate::STEP;
use std::collections::BTreeMap;
use thrum_core::glam::Vec2;
use thrum_core::math::{smoothstep, wrap_angle};
use thrum_core::Vec3;

/// The upright cylinder an actor takes up (m).
pub const RADIUS: f32 = 0.3;
pub const HEIGHT: f32 = 1.75;
const GRAVITY: f32 = 9.81;
/// Upward speed of a jump (m/s): high enough for a bench or a table, not a wall.
const LEAP: f32 = 3.7;
/// Gaining and losing speed for those who take their time (m/s²), steering in the air (m/s²) and turning (rad/s).
const PICK_UP: f32 = 11.0;
const SLOW_DOWN: f32 = 16.0;
const ADRIFT: f32 = 3.0;
const TURN: f32 = 9.0;
/// Turning for the brisk (rad/s): half way round in little more than a tenth of a second.
const WHIRL: f32 = 26.0;
/// Seconds into a move during which it can still be aimed.
const AIM: f32 = 0.15;
/// Seconds after a move is over during which asking again still counts as going on with it.
const GRACE: f32 = 0.35;

/// How long a move takes, and how it carries the actor along.
#[derive(Clone, Debug, Default)]
pub struct Deed {
    pub seconds: f32,
    /// Speed forwards over the course of it (m/s), evenly spaced.
    pub travel: Vec<f32>,
    /// Seconds in, when what matters is done and only recovery is left: from here another move, or
    /// walking off, may cut it short. Nothing may when absent.
    pub open: Option<f32>,
    /// What asking for the same thing again leads to, as one swing to the next.
    pub next: Option<String>,
    /// For something done at a spot: the seconds it takes to begin and to end it.
    pub enter: f32,
    pub exit: f32,
}

/// What a character is able to do.
#[derive(Clone, Debug)]
pub struct Kit {
    /// Top speed (m/s).
    pub top: f32,
    pub jumps: bool,
    /// Moves by name.
    pub deeds: BTreeMap<String, Deed>,
}

impl Default for Kit {
    fn default() -> Self {
        Kit { top: 5.0, jumps: true, deeds: BTreeMap::new() }
    }
}

/// What a role wants of its actor in one step.
#[derive(Clone, Debug, Default)]
pub struct Intent {
    /// Ground velocity (m/s).
    pub go: Vec2,
    /// Be at that speed at once, and stop as suddenly: for whoever answers to a thumb.
    pub brisk: bool,
    pub face: Option<f32>,
    pub jump: bool,
    pub deed: Option<String>,
    pub spot: Option<usize>,
    /// Finish at the spot in use.
    pub leave: bool,
    /// Keep doing this while standing still.
    pub gesture: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    /// On their feet.
    Free,
    /// Off the ground, whether by jumping or by falling.
    Air,
    /// A one-off move, `t` seconds in. `asked` is the name it was asked for by: the second swing of
    /// an `attack` is another deed, but still an attack. `then` is what was asked for meanwhile.
    Once { deed: String, t: f32, asked: String, then: Vec<String> },
    /// At a spot for `t` seconds, having stood at `came` before; and since when they are leaving.
    At { spot: usize, t: f32, came: (Vec2, f32), leaving: Option<f32> },
}

/// What there is to see of an actor's doings; a character has an animation for each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Showing<'a> {
    /// Standing, walking or running, by speed.
    Going,
    Airborne,
    Landing,
    Gesture(&'a str),
    /// A one-off move, so many seconds in.
    Once(&'a str, f32),
    /// At a spot: beginning, going on, or ending.
    Enter(&'a str),
    During(&'a str),
    Exit(&'a str),
}

#[derive(Clone, Debug)]
pub struct Actor {
    pub id: String,
    /// The name of who decides for them.
    pub role: String,
    pub(crate) mind: Role,
    pub kit: Kit,
    /// Their feet.
    pub pos: Vec3,
    /// 0 faces +Z.
    pub yaw: f32,
    /// Over the ground.
    pub vel: Vec2,
    pub doing: Doing,
    rise: f32,
    gesture: Option<String>,
    /// What they last did, what asking for it again would lead to, and seconds since.
    last: Option<(String, String, f32)>,
    /// Seconds since touching down.
    landed: f32,
}

impl Actor {
    pub fn new(id: &str, pos: Vec3, yaw: f32) -> Actor {
        Actor {
            id: id.to_string(),
            role: String::new(),
            mind: Role::Player,
            kit: Kit::default(),
            pos,
            yaw,
            vel: Vec2::ZERO,
            doing: Doing::Free,
            rise: 0.0,
            gesture: None,
            last: None,
            landed: 9.0,
        }
    }

    /// Where they are on the map.
    pub fn flat(&self) -> Vec2 {
        Vec2::new(self.pos.x, self.pos.z)
    }

    pub fn ahead(&self) -> Vec2 {
        Vec2::new(self.yaw.sin(), self.yaw.cos())
    }

    /// The spot they are using.
    pub fn spot(&self) -> Option<usize> {
        match self.doing {
            Doing::At { spot, .. } => Some(spot),
            _ => None,
        }
    }

    pub(crate) fn set_kit(&mut self, kit: Kit) {
        // A move the new character does not have cannot be finished.
        if matches!(&self.doing, Doing::Once { deed, .. } if !kit.deeds.contains_key(deed)) {
            self.doing = Doing::Free;
        }
        self.kit = kit;
    }

    pub fn showing<'a>(&'a self, world: &'a World) -> Showing<'a> {
        match &self.doing {
            Doing::Air => Showing::Airborne,
            Doing::Once { deed, t, .. } => Showing::Once(deed, *t),
            Doing::At { spot, t, leaving, .. } => {
                let action = world.spots[*spot].action.as_str();
                match leaving {
                    Some(_) => Showing::Exit(action),
                    None if *t < self.kit.deeds.get(action).map_or(0.0, |d| d.enter) => Showing::Enter(action),
                    None => Showing::During(action),
                }
            }
            Doing::Free if self.vel.length() > 0.15 => Showing::Going,
            Doing::Free if self.landed < 0.45 => Showing::Landing,
            Doing::Free => self.gesture.as_deref().map_or(Showing::Going, Showing::Gesture),
        }
    }

    /// `others` are where everyone else stands and how much of the giving way is this actor's.
    pub(crate) fn step(&mut self, world: &World, others: &[(Vec2, f32)], want: Intent) {
        self.landed += STEP;
        self.gesture = want.gesture.clone();
        let mut target = want.go.clamp_length_max(self.kit.top);
        let mut face = want.face.or_else(|| (target.length() > 0.05).then(|| target.x.atan2(target.y)));
        match &mut self.doing {
            Doing::At { spot, t, came, leaving } => {
                let s = &world.spots[*spot];
                let (enter, exit) = self.kit.deeds.get(&s.action).map_or((0.0, 0.0), |d| (d.enter, d.exit));
                let (enter, exit) = (enter.max(0.45), exit.max(0.35));
                *t += STEP;
                if leaving.is_none() && *t > enter && (want.leave || target.length() > 0.3) {
                    *leaving = Some(0.0);
                }
                // In from where they stood, and out again to where they can walk from.
                let (from, to, u) = match leaving {
                    None => (*came, (s.at, s.yaw), *t / enter),
                    Some(l) => {
                        *l += STEP;
                        ((s.at, s.yaw), (s.from, s.yaw), *l / exit)
                    }
                };
                let p = from.0.lerp(to.0, smoothstep(0.0, 1.0, u));
                self.yaw = wrap_angle(from.1 + wrap_angle(to.1 - from.1) * smoothstep(0.0, 0.6, u));
                self.pos = Vec3::new(p.x, world.ground(p), p.y);
                self.vel = Vec2::ZERO;
                if leaving.is_some() && u >= 1.0 {
                    self.doing = Doing::Free;
                }
                return;
            }
            Doing::Once { deed, t, asked, then } => {
                *t += STEP;
                let deeds = &self.kit.deeds;
                let open = |d: &str| deeds.get(d).and_then(|d| d.open).unwrap_or(f32::MAX);
                if let Some(more) = want.deed.filter(|d| deeds.contains_key(d)) {
                    // Presses are kept until there is room for them, each a step further along.
                    let step = then.last().unwrap_or(deed).clone();
                    if more != *asked {
                        *then = vec![more];
                    } else if let Some(next) = deeds.get(&step).and_then(|d| d.next.clone()) {
                        then.push(next);
                    } else if then.is_empty() && *t > open(deed) - GRACE {
                        // Past the last one it begins again, but not for presses left over from getting there.
                        then.push(more);
                    }
                }
                if *t >= open(deed) && !then.is_empty() {
                    let next = then.remove(0);
                    if !deeds.get(deed.as_str()).is_some_and(|d| d.next.as_ref() == Some(&next)) {
                        *asked = next.clone();
                    }
                    (*deed, *t) = (next, 0.0);
                }
                let (mut u, mut forward) = (1.0, 0.0);
                if let Some(d) = deeds.get(deed) {
                    u = (*t / d.seconds.max(STEP)).min(1.0);
                    forward = d.travel.get((u * d.travel.len() as f32) as usize).or(d.travel.last()).copied().unwrap_or(0.0);
                }
                let off = *t >= open(deed) && target.length() > 0.3;
                if u >= 1.0 || off {
                    self.last = deeds.get(deed).and_then(|d| d.next.clone()).map(|n| (asked.clone(), n, 0.0));
                    self.doing = Doing::Free;
                } else {
                    if *t > AIM {
                        face = None;
                    }
                    target = self.ahead() * forward;
                    self.vel = target;
                }
            }
            Doing::Free => {
                if let Some(spot) = want.spot {
                    self.doing = Doing::At { spot, t: 0.0, came: (self.flat(), self.yaw), leaving: None };
                    return;
                }
                if let Some((.., since)) = &mut self.last {
                    *since += STEP;
                }
                if let Some(asked) = want.deed.filter(|d| self.kit.deeds.contains_key(d)) {
                    let going_on = self.last.take().filter(|(was, _, since)| *was == asked && *since < GRACE).map(|(_, next, _)| next);
                    self.doing = Doing::Once { deed: going_on.unwrap_or_else(|| asked.clone()), t: 0.0, asked, then: Vec::new() };
                } else if want.jump && self.kit.jumps {
                    self.rise = LEAP;
                    self.doing = Doing::Air;
                }
            }
            Doing::Air => {}
        }
        let grip = match self.doing {
            Doing::Air => ADRIFT,
            _ if want.brisk => f32::INFINITY,
            _ if target.length() > self.vel.length() => PICK_UP,
            _ => SLOW_DOWN,
        };
        self.vel += (target - self.vel).clamp_length_max((grip * STEP).min(f32::MAX));
        if let Some(f) = face {
            let off = wrap_angle(f - self.yaw);
            let (share, most) = if want.brisk { (0.6, WHIRL * STEP) } else { (0.25, TURN * STEP) };
            self.yaw = wrap_angle(self.yaw + (off * share).clamp(-most, most));
        }

        // Over the ground, out of whatever that runs into, then up or down.
        let was = self.flat();
        let mut p = was + self.vel * STEP;
        for (o, share) in others {
            let d = p - *o;
            if d.length() < 2.0 * RADIUS {
                p += d.normalize_or(Vec2::X) * (2.0 * RADIUS - d.length()) * *share;
            }
        }
        // In short stretches, so that a dash cannot come out at the far side of something thin.
        let (to, n) = (p, (p.distance(was) / 0.1).ceil().max(1.0));
        p = was;
        for _ in 0..n as usize {
            p = world.push_out(p + (to - was) / n, self.pos.y, HEIGHT, RADIUS);
        }
        // Running into a wall is not running.
        let went = (p - was) / STEP;
        if self.vel.length() > 0.1 && went.length() < self.vel.length() {
            self.vel = self.vel.lerp(went, 0.3);
        }
        let stand = world.support(p, self.pos.y);
        let mut y = self.pos.y;
        if self.doing == Doing::Air {
            self.rise -= GRAVITY * STEP;
            y += self.rise * STEP;
            if y <= stand && self.rise <= 0.0 {
                (y, self.rise, self.landed, self.doing) = (stand, 0.0, 0.0, Doing::Free);
            }
        } else if stand < y - 0.25 {
            // Over the edge of something.
            (self.rise, self.doing) = (0.0, Doing::Air);
        } else {
            y = stand;
        }
        self.pos = Vec3::new(p.x, y, p.y);
    }
}
