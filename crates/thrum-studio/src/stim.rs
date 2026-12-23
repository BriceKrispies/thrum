//! Stimulus construction: positions relative to a creature, and click-to-place objects.
use serde_json::{json, Value};
use thrum_core::Vec3;
use thrum_sim::World;

/// Which object a click in the viewport places.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Armed {
    Ball,
    Food,
    Sound,
}

impl Armed {
    pub fn label(self) -> &'static str {
        match self {
            Armed::Ball => "ball",
            Armed::Food => "food",
            Armed::Sound => "sound",
        }
    }
}

/// A creature's position and heading as the stimulus buttons use them.
#[derive(Clone, Copy)]
pub struct Rel {
    pub pos: Vec3,
    pub fwd: Vec3,
    pub left: Vec3,
}

impl Rel {
    pub fn new(pos: Vec3, yaw: f32) -> Rel {
        Rel { pos, fwd: Vec3::new(yaw.sin(), 0.0, yaw.cos()), left: Vec3::new(yaw.cos(), 0.0, -yaw.sin()) }
    }
    pub fn at(&self, ahead: f32, side: f32) -> Vec3 {
        self.pos + self.fwd * ahead + self.left * side
    }
}

pub fn inject(stimulus: Value) -> (String, Value) {
    ("sim.inject".to_string(), json!({"stimulus": stimulus}))
}

fn ground(world: &World, p: Vec3, lift: f32) -> Vec3 {
    Vec3::new(p.x, world.env.terrain.height(p.x, p.z) + lift, p.z)
}

pub fn appear(world: &World, id: &str, kind: &str, p: Vec3, radius: f32, color: [f32; 3]) -> (String, Value) {
    let pos = ground(world, p, radius);
    inject(json!({"type": "object_appear", "object": {
        "id": id, "kind": kind, "pos": [pos.x, pos.y, pos.z], "radius": radius, "color": color, "solid": false
    }}))
}

pub fn mover(id: &str, to: Vec3, speed: f32) -> (String, Value) {
    // A short delay lets the object appear on the tick before it starts moving.
    let (m, mut p) = inject(json!({"type": "object_move", "id": id, "to": [to.x, to.y, to.z], "speed": speed}));
    p["delay"] = json!(0.05);
    (m, p)
}

pub fn remove(id: &str) -> (String, Value) {
    inject(json!({"type": "object_remove", "id": id}))
}

pub fn sound(p: Vec3, loudness: f32, label: &str) -> (String, Value) {
    inject(json!({"type": "sound", "pos": [p.x, p.y, p.z], "loudness": loudness, "label": label}))
}

pub fn startle(p: Vec3, intensity: f32) -> (String, Value) {
    inject(json!({"type": "startle", "pos": [p.x, p.y, p.z], "intensity": intensity}))
}

pub fn touch(creature: &str, part: &str, intensity: f32, gentle: bool) -> (String, Value) {
    inject(json!({"type": "touch", "creature": creature, "part": part, "intensity": intensity, "gentle": gentle}))
}

/// What a click at `p` on the ground places for the armed tool.
pub fn place(world: &World, armed: Armed, p: Vec3, n: u32) -> (String, Value) {
    match armed {
        Armed::Ball => appear(world, &format!("ball-{n}"), "ball", p, 0.04, [0.9, 0.3, 0.2]),
        Armed::Food => appear(world, &format!("food-{n}"), "food", p, 0.03, [0.4, 0.75, 0.25]),
        Armed::Sound => sound(p, 0.8, "click"),
    }
}
