//! What an animal does with itself: its own ideas, a ball, and what it is told.
use crate::Body;
use serde::{Deserialize, Serialize};
use thrum_core::glam::Vec2;
use thrum_core::math::wrap_angle;
use thrum_core::rng::Rng;
use thrum_core::Vec3;
use thrum_stage::World;

/// From not at all (0) to very (1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nature {
    /// Runs where others walk, and soon has enough of standing about.
    pub lively: f32,
    /// Goes to see what is new, and stays with it.
    pub playful: f32,
    /// Not put off by a fright.
    pub bold: f32,
}

impl Default for Nature {
    fn default() -> Self {
        Nature { lively: 0.5, playful: 0.6, bold: 0.5 }
    }
}

/// What it is bent on.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    /// Whatever it likes.
    Own,
    Stay,
    /// Go somewhere at a share of its top speed.
    Go(Vec2, f32),
    /// Round and round at a share of its top speed.
    Ring(f32),
    Play,
    /// Keep away from the ball.
    Shun,
    Graze,
    /// Keep by its [`Leader`].
    Heel,
}

/// Whom it goes with: where they are, how fast they go (m/s) and what they have just begun to do.
#[derive(Clone, Debug, Default)]
pub struct Leader {
    pub at: Vec2,
    pub yaw: f32,
    pub speed: f32,
    pub deed: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
pub struct Ball {
    pub pos: Vec3,
    pub vel: Vec3,
    pub radius: f32,
}

impl Ball {
    fn roll(&mut self, world: &World, dt: f32) {
        self.vel.y -= 9.81 * dt;
        // The meadow is a shallow bowl to a ball: it does not get lost at the far fence.
        let out = Vec2::new(self.pos.x, self.pos.z);
        let back = -out.normalize_or_zero() * (out.length() - 6.5).clamp(0.0, 5.0) * 2.2 * dt;
        (self.vel.x, self.vel.z) = (self.vel.x + back.x, self.vel.z + back.y);
        self.pos += self.vel * dt;
        let p = Vec2::new(self.pos.x, self.pos.z);
        let q = world.push_out(p, self.pos.y - self.radius, self.radius * 2.0, self.radius);
        if q != p {
            let out = (q - p).normalize_or_zero();
            let v = Vec2::new(self.vel.x, self.vel.z);
            let v = v - out * (1.6 * v.dot(out)).min(0.0);
            (self.pos.x, self.pos.z, self.vel.x, self.vel.z) = (q.x, q.y, v.x, v.y);
        }
        let floor = world.ground(q) + self.radius;
        if self.pos.y < floor {
            self.pos.y = floor;
            self.vel.y = if self.vel.y < -0.6 { -self.vel.y * 0.5 } else { 0.0 };
            let drag = (-1.1 * dt).exp();
            (self.vel.x, self.vel.z) = (self.vel.x * drag, self.vel.z * drag);
        }
    }
}

pub struct Mind {
    pub nature: Nature,
    pub wish: Wish,
    pub at: Vec2,
    pub yaw: f32,
    pub speed: f32,
    /// A move being done, and for how many seconds.
    pub doing: Option<(String, f32)>,
    pub ball: Option<Ball>,
    pub leader: Option<Leader>,
    /// Off after them, until it is close again.
    trailing: bool,
    /// The way round what is in between, for where, and seconds until it is thought over.
    route: Vec<Vec2>,
    goal: Vec2,
    rethink: f32,
    rng: Rng,
    /// Where its own fancy takes it, and how fast; and seconds until the next one.
    fancy: Option<(Vec2, f32)>,
    bored: f32,
    /// Seconds of running from a fright, and from where.
    fright: f32,
    from: Vec2,
}

impl Mind {
    pub fn new(at: Vec2, seed: u64) -> Mind {
        Mind {
            nature: Nature::default(),
            wish: Wish::Own,
            at,
            yaw: 0.6,
            speed: 0.0,
            doing: None,
            ball: None,
            leader: None,
            trailing: false,
            route: Vec::new(),
            goal: Vec2::MAX,
            rethink: 0.0,
            rng: Rng::fork(seed, "beast"),
            fancy: None,
            bored: 1.5,
            fright: 0.0,
            from: Vec2::ZERO,
        }
    }

    /// Do a move once, if it can.
    pub fn act(&mut self, body: &Body, name: &str) {
        if body.clips.contains_key(name) {
            self.doing = Some((name.to_string(), 0.0));
        }
    }

    /// There is a ball where there was none: whether it goes to look at once is up to how it is.
    pub fn noticed(&mut self) {
        self.fancy = None;
        self.bored = (1.0 - self.nature.playful) * 4.0;
    }

    /// Something bangs over there.
    pub fn startle(&mut self, from: Vec2) {
        self.doing = None;
        self.fright = 0.6 + 2.6 * (1.0 - self.nature.bold);
        self.from = from;
    }

    /// In a word, what it is up to.
    pub fn mood(&self) -> &'static str {
        match (&self.doing, &self.wish) {
            (Some((m, _)), _) => match m.as_str() {
                "eat" => "eating",
                "die" => "playing dead",
                "jump" => "leaping",
                _ => "pouncing",
            },
            _ if self.fright > 0.0 => "running for it",
            (_, Wish::Own) if self.after_ball() => "after the ball",
            (_, Wish::Own) if self.speed > 0.2 => "going its own way",
            (_, Wish::Own) => "taking it easy",
            (_, Wish::Play) => "after the ball",
            (_, Wish::Shun) => "keeping its distance",
            (_, Wish::Stay) => "waiting",
            (_, Wish::Graze) => "eating",
            (_, Wish::Heel) if self.trailing => "coming along",
            (_, Wish::Heel) => "keeping you company",
            _ => "doing as it was told",
        }
    }

    fn after_ball(&self) -> bool {
        self.fancy.is_none() && self.ball.is_some() && self.bored < 0.0
    }

    pub fn step(&mut self, body: &Body, world: &World, dt: f32) {
        if let Some(b) = &mut self.ball {
            b.roll(world, dt);
        }
        self.fright = (self.fright - dt).max(0.0);
        self.rethink -= dt;
        // What its leader does it does too, in its own way.
        if let (Wish::Heel, Some(l)) = (&self.wish, self.leader.clone()) {
            // Food can wait, company cannot.
            if self.doing.as_ref().is_some_and(|(m, _)| m == "eat") && l.at.distance(self.at) > 1.9 + body.long * 0.55 {
                self.doing = None;
            }
            if let Some(deed) = l.deed.filter(|_| self.doing.is_none() && l.at.distance(self.at) < 6.0) {
                self.act(body, deed);
            }
        }
        let playing_dead = matches!(&self.doing, Some((m, _)) if m == "die");
        if let Some((name, t)) = &mut self.doing {
            *t += dt;
            // Down for a while, then up again as if nothing had been.
            if *t > body.seconds(name) + if playing_dead { 2.5 } else { 0.0 } {
                self.doing = None;
            }
        }
        let go = if self.doing.as_ref().is_some_and(|(m, _)| m != "jump") { None } else { self.want(body, world, dt) };
        // A leap keeps the pace it is taken at.
        let leaping = self.doing.is_some() && self.speed > 0.3;
        let (way, speed) = go.unwrap_or((Vec2::ZERO, if leaping { self.speed } else { 0.0 }));
        let gather = if speed > self.speed { 7.0 } else { 9.0 } * (body.run / 4.0).max(0.4);
        self.speed += (speed - self.speed).clamp(-gather * dt, gather * dt);
        if way != Vec2::ZERO {
            // Tighter turns when slow.
            let off = wrap_angle(way.x.atan2(way.y) - self.yaw);
            let most = (5.5 - 2.5 * (self.speed / body.run).min(1.0)) * dt;
            self.yaw = wrap_angle(self.yaw + off.clamp(-most, most));
            // And it does not run where it is not looking.
            if off.abs() > 1.2 {
                self.speed = self.speed.min(body.walk * 0.8);
            }
        }
        let ahead = Vec2::new(self.yaw.sin(), self.yaw.cos());
        // Ways are found with room for a person: anything wider would stick at their corners.
        let radius = (body.long * 0.2).clamp(0.2, 0.32);
        self.at = world.push_out(self.at + ahead * self.speed * dt, world.ground(self.at), body.height, radius);
        // It gives way to its leader, all along its length.
        if let (Wish::Heel, Some(l)) = (&self.wish, &self.leader) {
            let along = (l.at - self.at).dot(ahead).clamp(body.middle - body.long * 0.35, body.middle + body.long * 0.35);
            let near = self.at + ahead * along;
            let gap = body.long * 0.13 + 0.3;
            if l.at.distance(near) < gap {
                let aside = (near - l.at).normalize_or(ahead.perp()) * (gap - l.at.distance(near));
                self.at = world.push_out(self.at + aside, world.ground(self.at), body.height, radius);
            }
        }
        // It has a body: a ball in its way is nudged aside, never inside it.
        if let Some(b) = self.ball.as_mut().filter(|b| b.pos.y < world.ground(self.at) + body.height * 0.8) {
            let p = Vec2::new(b.pos.x, b.pos.z);
            let along = (p - self.at).dot(ahead).clamp(body.middle - body.long * 0.3, body.middle + body.long * 0.3);
            let near = self.at + ahead * along;
            let gap = body.long * 0.13 + b.radius;
            if p.distance(near) < gap {
                let out = (p - near).normalize_or(ahead.perp());
                let q = near + out * gap;
                let v = Vec2::new(b.vel.x, b.vel.z);
                let v = v + out * (self.speed * 0.6 + 0.5 - v.dot(out)).max(0.0);
                (b.pos.x, b.pos.z, b.vel.x, b.vel.z) = (q.x, q.y, v.x, v.y);
            }
        }
    }

    /// Which way to go for getting there, round what stands in between.
    fn way(&mut self, to: Vec2, world: &World) -> Vec2 {
        if world.clear(self.at, to) {
            self.route.clear();
            return (to - self.at).normalize_or_zero();
        }
        if self.rethink <= 0.0 || self.goal.distance(to) > 1.5 {
            (self.goal, self.rethink) = (to, 0.6);
            self.route = world.path(self.at, to).unwrap_or_default();
        }
        while self.route.first().is_some_and(|p| p.distance(self.at) < 0.35) {
            self.route.remove(0);
        }
        (self.route.first().copied().unwrap_or(to) - self.at).normalize_or_zero()
    }

    /// Keep near whoever it goes with, no closer than suits its size, and as fast as they go.
    fn heel(&mut self, body: &Body, world: &World, dt: f32) -> Option<(Vec2, f32)> {
        let l = self.leader.clone()?;
        let far = l.at.distance(self.at);
        let room = 1.0 + body.long * 0.55;
        // At their side, a little ahead, where they can see it; on whichever side it is already.
        let ahead = Vec2::new(l.yaw.sin(), l.yaw.cos());
        let here = if (self.at - l.at).dot(ahead.perp()) < 0.0 { -1.0 } else { 1.0 };
        let place = |side: f32, front: f32| l.at + ahead.perp() * side * (0.8 + body.long * 0.3) + ahead * front;
        // Or on the other, or level with them, when something is there already.
        let front = 0.5 + body.long * 0.3;
        let free = [place(here, front), place(-here, front), place(here, 0.0), place(-here, 0.0)].into_iter().find(|p| world.clear(l.at, *p));
        let to = free.unwrap_or(l.at);
        let off = if free.is_some() { to.distance(self.at) } else { (far - room).max(0.0) };
        let moving = l.speed > 0.3;
        // It goes all the way to its place before it stops, or it would stand between them and the view.
        self.trailing = off
            > if self.trailing {
                if moving {
                    0.15
                } else {
                    0.4
                }
            } else {
                0.8
            };
        if self.trailing {
            self.bored = 4.0;
            // Short legs go all the faster; one left far behind makes up for it somehow.
            let most = body.run * 1.9 + (l.speed - body.run * 1.9).max(0.0) * 0.9 + (far - 5.0).max(0.0) * 1.5;
            let speed = (l.speed.max(body.walk * 0.8) + (off - 0.3) * 1.6).clamp(body.walk * 0.6, most.max(body.walk));
            return Some((self.way(to, world), speed));
        }
        // Waiting: it looks at them, and after a while has a bite to eat.
        self.bored -= dt;
        if self.bored < 0.0 {
            self.bored = self.rng.range(6.0, 14.0);
            self.act(body, "eat");
        }
        let to = l.at - self.at;
        if wrap_angle(to.x.atan2(to.y) - self.yaw).abs() > 1.1 && l.speed < 0.3 {
            return Some((to.normalize_or_zero(), body.walk * 0.5));
        }
        None
    }

    /// The way it wants to go and how fast (m/s), or nowhere.
    fn want(&mut self, body: &Body, world: &World, dt: f32) -> Option<(Vec2, f32)> {
        let reach = world.land.half - 2.0;
        let pace = |share: f32| if share < 0.45 { body.walk * (share / 0.35).clamp(0.6, 1.25) } else { body.run * share.clamp(0.6, 1.0) };
        let towards = |to: Vec2, from: Vec2| (to - from).normalize_or_zero();
        if self.fright > 0.0 {
            let mut away = towards(self.at, self.from);
            if (self.at + away * 2.0).abs().max_element() > reach {
                away = towards(Vec2::ZERO, self.at);
            }
            return Some((away, body.run));
        }
        let ball = self.ball.map(|b| Vec2::new(b.pos.x, b.pos.z));
        match self.wish.clone() {
            Wish::Stay => None,
            Wish::Graze => {
                self.act(body, "eat");
                None
            }
            Wish::Go(to, share) => {
                if to.distance(self.at) < 0.35 + body.long * 0.3 {
                    self.wish = Wish::Stay;
                    return None;
                }
                Some((self.way(to, world), pace(share)))
            }
            Wish::Ring(share) => {
                let r = 5.0 + body.long;
                let out = self.at.length().max(0.1);
                let along = Vec2::new(self.at.y, -self.at.x) / out;
                Some(((along + self.at / out * ((r - out) * 0.4).clamp(-0.6, 0.6)).normalize_or(along), pace(share)))
            }
            Wish::Heel => self.heel(body, world, dt),
            Wish::Play => self.play(body, ball?),
            Wish::Shun => {
                let b = ball?;
                if b.distance(self.at) > 5.0 {
                    return None;
                }
                let away = towards(self.at, b);
                let turned = if (self.at + away * 2.0).abs().max_element() > reach { Vec2::new(away.y, -away.x) } else { away };
                Some((turned, body.run * 0.8))
            }
            Wish::Own => {
                self.bored -= dt;
                if let Some((to, share)) = self.fancy {
                    if to.distance(self.at) > 0.6 + body.long * 0.3 {
                        return Some((self.way(to, world), pace(share)));
                    }
                    self.fancy = None;
                    self.bored = self.rng.range(1.5, 7.0) * (1.6 - self.nature.lively);
                    return None;
                }
                if self.bored > 0.0 {
                    return None;
                }
                if let Some(b) = ball {
                    // It keeps at it for as long as it is that sort of animal.
                    if self.bored > -14.0 * self.nature.playful {
                        return self.play(body, b);
                    }
                }
                if self.rng.f32() < 0.35 {
                    self.act(body, "eat");
                    self.bored = self.rng.range(1.0, 4.0);
                    return None;
                }
                let to = Vec2::from_angle(self.rng.range(0.0, std::f32::consts::TAU)) * self.rng.range(1.0, 7.5);
                if world.path(self.at, to).is_none() {
                    return None;
                }
                self.fancy = Some((to, if self.rng.f32() < self.nature.lively * 0.8 { 0.8 } else { 0.35 }));
                None
            }
        }
    }

    /// Run at the ball, and send it off when there.
    fn play(&mut self, body: &Body, ball: Vec2) -> Option<(Vec2, f32)> {
        let nose = self.at + Vec2::new(self.yaw.sin(), self.yaw.cos()) * (body.middle + body.long * 0.42);
        let gap = ball - nose;
        // One it can catch up with: not the one it has just sent off.
        let still = self.ball.is_some_and(|b| b.vel.length() < self.speed + 1.2);
        if gap.length() < 0.35 + body.long * 0.1 && still {
            self.act(body, "attack");
            let turn = self.rng.range(-0.7, 0.7);
            let way = Vec2::from_angle(turn).rotate(Vec2::new(self.yaw.sin(), self.yaw.cos()));
            let hard = self.rng.range(3.0, 5.0) + 2.0 * self.nature.lively;
            if let Some(b) = &mut self.ball {
                b.vel = Vec3::new(way.x * hard, 2.2, way.y * hard);
            }
            return None;
        }
        // Too near to turn onto it: go on past and come round.
        let d = ball - self.at;
        let off = wrap_angle(d.x.atan2(d.y) - self.yaw).abs();
        if d.length() < body.long * 0.7 && off > 0.9 {
            return Some((Vec2::new(self.yaw.sin(), self.yaw.cos()), body.walk));
        }
        let share = if d.length() < body.long + 1.0 { body.walk * 1.2 } else { body.run };
        Some((d.normalize_or_zero(), share))
    }
}
