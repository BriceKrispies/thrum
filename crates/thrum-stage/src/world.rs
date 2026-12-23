//! The place: its ground, what stands on it, and ways through.
use serde::Deserialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use thrum_core::glam::Vec2;
use thrum_core::math::smoothstep;
use thrum_core::rng::noise3;
use thrum_core::Vec3;

/// The highest ledge that is simply stepped onto (m).
pub const LEDGE: f32 = 0.3;
/// Size of a cell of the map that ways are looked for on (m), and the room kept to either side.
const CELL: f32 = 0.25;
const ROOM: f32 = 0.38;

/// A scene as written down.
#[derive(Clone, Debug, Deserialize)]
pub struct Description {
    pub land: Land,
    /// The kinds of thing in the scene: the room each takes up.
    #[serde(default)]
    pub kinds: BTreeMap<String, Kind>,
    #[serde(default)]
    pub things: Vec<Thing>,
    pub spots: Vec<SpotDescription>,
    /// Errands by name: spots, and the seconds spent at each.
    #[serde(default)]
    pub rounds: BTreeMap<String, Vec<(String, f32)>>,
    pub actors: Vec<Start>,
}

/// Rolling ground around a level middle, fenced in as a square.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Land {
    pub hills: f32,
    pub scale: f32,
    pub seed: u32,
    /// Radius of the level middle.
    pub level: f32,
    /// Distance from the middle to each fence.
    pub half: f32,
}

impl Land {
    pub fn height(&self, p: Vec2) -> f32 {
        let q = Vec3::new(p.x / self.scale, 0.37, p.y / self.scale);
        let n = noise3(self.seed, q) * 0.75 + noise3(self.seed.wrapping_add(7), q * 2.1) * 0.25;
        (n * 0.5 + 0.5).max(0.0) * self.hills * smoothstep(self.level, self.level + 5.0, p.length())
    }
}

/// The room a kind of thing takes up. One with neither `round` nor `half` is in nobody's way.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Kind {
    /// Radius.
    pub round: Option<f32>,
    /// Half its width and depth.
    pub half: Option<[f32; 2]>,
    /// Its middle, if that is not its origin.
    #[serde(default)]
    pub mid: [f32; 2],
    #[serde(default)]
    pub top: f32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Thing {
    pub kind: String,
    pub at: [f32; 2],
    /// Degrees.
    #[serde(default)]
    pub yaw: f32,
    /// Height above the ground it stands at.
    #[serde(default)]
    pub lift: f32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpotDescription {
    pub id: String,
    /// What using it is called, for a button; without one it is not offered to the player.
    #[serde(default)]
    pub label: String,
    pub at: [f32; 2],
    /// Where to walk to; the spot itself when absent.
    pub from: Option<[f32; 2]>,
    #[serde(default)]
    pub yaw: f32,
    pub action: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Start {
    pub id: String,
    pub at: [f32; 2],
    #[serde(default)]
    pub yaw: f32,
    pub role: String,
}

/// Something in the way: an upright cylinder or box.
#[derive(Clone, Copy, Debug)]
pub struct Solid {
    pub at: Vec2,
    pub yaw: f32,
    /// Half width and depth; a cylinder when absent.
    pub half: Option<Vec2>,
    pub round: f32,
    pub base: f32,
    pub top: f32,
}

/// Turn a ground vector (x, z) about the vertical, as a yaw turns a thing.
fn turn(v: Vec2, yaw: f32) -> Vec2 {
    let (s, c) = yaw.sin_cos();
    Vec2::new(v.x * c + v.y * s, v.y * c - v.x * s)
}

impl Solid {
    /// How far a point is outside (negative inside), and the way out.
    pub fn clearance(&self, p: Vec2) -> (f32, Vec2) {
        let Some(half) = self.half else {
            let d = p - self.at;
            return (d.length() - self.round, d.normalize_or(Vec2::X));
        };
        let q = turn(p - self.at, -self.yaw);
        let over = q.abs() - half;
        let side = Vec2::new(1f32.copysign(q.x), 1f32.copysign(q.y));
        let (d, n) = if over.x > 0.0 && over.y > 0.0 {
            (over.length(), over.normalize() * side)
        } else if over.x > over.y {
            (over.x, Vec2::X * side.x)
        } else {
            (over.y, Vec2::Y * side.y)
        };
        (d, turn(n, self.yaw))
    }
}

/// A place where something can be done.
#[derive(Clone, Debug)]
pub struct Spot {
    pub id: String,
    pub label: String,
    pub at: Vec2,
    pub from: Vec2,
    pub yaw: f32,
    pub action: String,
    /// Only for those who have it on their round.
    pub quiet: bool,
}

pub struct World {
    pub land: Land,
    pub solids: Vec<Solid>,
    pub spots: Vec<Spot>,
    /// Cells along a side of the map, and which of them are in the clear.
    side: usize,
    open: Vec<bool>,
}

impl World {
    pub fn new(d: &Description) -> Result<World, String> {
        let mut solids = Vec::new();
        for t in &d.things {
            let k = d.kinds.get(&t.kind).ok_or_else(|| format!("nothing says how big a `{}` is", t.kind))?;
            if k.round.is_none() && k.half.is_none() {
                continue;
            }
            let (origin, yaw) = (Vec2::from(t.at), t.yaw.to_radians());
            let base = d.land.height(origin) + t.lift;
            let (half, round) = (k.half.map(Vec2::from), k.round.unwrap_or(0.0));
            solids.push(Solid { at: origin + turn(Vec2::from(k.mid), yaw), yaw, half, round, base, top: base + k.top });
        }
        let spots = (d.spots.iter())
            .map(|s| Spot {
                id: s.id.clone(),
                label: s.label.clone(),
                at: Vec2::from(s.at),
                from: Vec2::from(s.from.unwrap_or(s.at)),
                yaw: s.yaw.to_radians(),
                action: s.action.clone(),
                quiet: s.label.is_empty(),
            })
            .collect();
        let side = (2.0 * d.land.half / CELL) as usize;
        let mut w = World { land: d.land, solids, spots, side, open: Vec::new() };
        w.open = (0..side * side).map(|i| w.fits(w.middle(i), ROOM)).collect();
        Ok(w)
    }

    pub fn spot(&self, id: &str) -> Option<usize> {
        self.spots.iter().position(|s| s.id == id)
    }

    pub fn ground(&self, p: Vec2) -> f32 {
        self.land.height(p)
    }

    /// The height to stand at for someone whose feet are at `feet`: the ground, or the top of what
    /// they are over.
    pub fn support(&self, p: Vec2, feet: f32) -> f32 {
        let tops = self.solids.iter().filter(|s| s.top <= feet + LEDGE && s.clearance(p).0 <= 0.0).map(|s| s.top);
        tops.fold(self.ground(p), f32::max)
    }

    /// The nearest place clear of everything and inside the fence, for a body this wide and tall.
    pub fn push_out(&self, mut p: Vec2, feet: f32, height: f32, radius: f32) -> Vec2 {
        let edge = Vec2::splat(self.land.half - radius);
        for _ in 0..8 {
            let mut moved = false;
            for s in self.solids.iter().filter(|s| s.top > feet + LEDGE && s.base < feet + height) {
                let (d, out) = s.clearance(p);
                if d < radius - 1e-4 {
                    p += out * (radius - d);
                    moved = true;
                }
            }
            p = p.clamp(-edge, edge);
            if !moved {
                break;
            }
        }
        p
    }

    /// How much of the way from one point to another can be seen, 0 to 1.
    pub fn sight(&self, from: Vec3, to: Vec3) -> f32 {
        let n = ((to - from).length() / 0.1).ceil().max(1.0) as usize;
        let hit = (1..=n).find(|i| {
            let p = from.lerp(to, *i as f32 / n as f32);
            let q = Vec2::new(p.x, p.z);
            p.y < self.ground(q) + 0.12 || self.solids.iter().any(|s| p.y > s.base && p.y < s.top && s.clearance(q).0 < 0.12)
        });
        hit.map_or(1.0, |i| (i - 1) as f32 / n as f32)
    }

    /// Room to stand on the ground.
    fn fits(&self, p: Vec2, room: f32) -> bool {
        let g = self.ground(p);
        p.abs().max_element() < self.land.half - room && self.solids.iter().all(|s| s.top <= g + LEDGE || s.base > g + 1.8 || s.clearance(p).0 > room)
    }

    /// Whether one can walk straight there.
    pub fn clear(&self, a: Vec2, b: Vec2) -> bool {
        let n = ((b - a).length() / 0.12).ceil().max(1.0) as usize;
        (0..=n).all(|i| self.fits(a.lerp(b, i as f32 / n as f32), ROOM - 0.06))
    }

    fn middle(&self, cell: usize) -> Vec2 {
        Vec2::new((cell % self.side) as f32 + 0.5, (cell / self.side) as f32 + 0.5) * CELL - Vec2::splat(self.land.half)
    }

    fn nearest_open(&self, p: Vec2) -> Option<usize> {
        let away = |i: &usize| self.middle(*i).distance_squared(p);
        let best = (0..self.open.len()).filter(|i| self.open[*i]).min_by(|a, b| away(a).total_cmp(&away(b)))?;
        (away(&best) < 4.0).then_some(best)
    }

    /// Corners of a way from `a` to `b`, ending at `b`; none when there is no way.
    pub fn path(&self, a: Vec2, b: Vec2) -> Option<Vec<Vec2>> {
        if self.clear(a, b) {
            return Some(vec![b]);
        }
        let (start, goal) = (self.nearest_open(a)?, self.nearest_open(b)?);
        let mut cost = vec![u32::MAX; self.open.len()];
        let mut back = vec![usize::MAX; self.open.len()];
        let ahead = |i: usize| (self.middle(i).distance(self.middle(goal)) / CELL * 10.0) as u32;
        let mut queue = BinaryHeap::from([Reverse((ahead(start), start))]);
        cost[start] = 0;
        while let Some(Reverse((guess, i))) = queue.pop() {
            if i == goal {
                break;
            }
            if guess > cost[i] + ahead(i) {
                continue;
            }
            let (x, z) = ((i % self.side) as isize, (i / self.side) as isize);
            let at = |x: isize, z: isize| {
                let inside = x >= 0 && z >= 0 && x < self.side as isize && z < self.side as isize;
                inside.then(|| z as usize * self.side + x as usize).filter(|k| self.open[*k])
            };
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let Some(k) = at(x + dx, z + dz) else { continue };
                // No squeezing past corners.
                if dx != 0 && dz != 0 && (at(x + dx, z).is_none() || at(x, z + dz).is_none()) {
                    continue;
                }
                let c = cost[i] + if dx != 0 && dz != 0 { 14 } else { 10 };
                if c < cost[k] {
                    (cost[k], back[k]) = (c, i);
                    queue.push(Reverse((c + ahead(k), k)));
                }
            }
        }
        if cost[goal] == u32::MAX {
            return None;
        }
        let mut cells = vec![b];
        let mut i = goal;
        while i != start {
            cells.push(self.middle(i));
            i = back[i];
        }
        cells.push(self.middle(start));
        cells.reverse();
        // Keep only the corners: go as far ahead as one can walk straight.
        let (mut out, mut here, mut i) = (Vec::new(), a, 0);
        while i < cells.len() {
            let far = (i..cells.len()).rev().find(|k| self.clear(here, cells[*k])).unwrap_or(i);
            here = cells[far];
            out.push(here);
            i = far + 1;
        }
        Some(out)
    }
}
