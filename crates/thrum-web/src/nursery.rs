//! A creature grown from numbers, on a floor with a ball. Body, skeleton, skin, mind and gait are all
//! made here from its definition, afresh whenever a number changes; there is no model and no
//! animation anywhere. The page turns sliders into numbers and passes on what the creature is told.
use crate::js;
use crate::screen::Screen;
use crate::sight::field_of_view;
use thrum_core::camera::Camera;
use thrum_core::def::CreatureDef;
use thrum_core::directive::{Drive, DriveGoal, Until};
use thrum_core::glam::EulerRot;
use thrum_core::math::wrap_angle;
use thrum_core::mesh::srgb_to_linear;
use thrum_core::world::{ObjectKind, StimulusKind, WorldObject};
use thrum_core::{Mat4, Quat, Vec3};
use thrum_render::{CreatureDraw, CreatureLook, Lighting, PropDraw, PropShape, RenderMode, Scene};
use thrum_sim::{ApplyError, Creature, CreatureAssets, World};
use wasm_bindgen::prelude::*;

const TICK: f32 = 1.0 / 60.0;
const BALL: f32 = 0.045;
/// How far from the middle anything is thrown (m), so that the floor never runs out.
const YARD: f32 = 2.6;

/// Grow the body of a definition (JSON). It takes a while, so the page has this done on a thread of
/// its own (creatures.worker.js) and hands the bytes to [`Nursery::become_`].
#[wasm_bindgen]
pub fn grow(definition: &str) -> Result<Vec<u8>, JsValue> {
    let def: CreatureDef = serde_json::from_str(definition).map_err(js)?;
    let body = CreatureAssets::build(&def, &mut Default::default()).map_err(|e| js(say(e)))?;
    body.to_bytes().map_err(js)
}

#[wasm_bindgen]
pub struct Nursery {
    screen: Screen,
    lighting: Lighting,
    world: World,
    /// Versions of the mesh and the look on the GPU.
    shown: (u64, u64),
    owed: f32,
    time: f32,
    camera: Camera,
    /// What the view follows.
    follow: Vec3,
    /// How far back the creature's size puts the view, as a multiple.
    room: f32,
}

fn say(e: ApplyError) -> String {
    e.errors.first().cloned().unwrap_or_else(|| "it would not hold together".into())
}

fn look_of(c: &Creature) -> CreatureLook {
    let e = &c.def.materials.eye;
    CreatureLook {
        sclera: srgb_to_linear(e.sclera),
        iris: srgb_to_linear(e.iris),
        pupil: srgb_to_linear(e.pupil),
        lid_color: c.assets.lid_color,
        eyes: c.assets.skeleton.eyes.iter().map(|e| [e.iris, e.pupil]).collect(),
        decals: c.assets.decals.iter().map(|d| (d.a.to_array(), d.b.to_array(), d.radius, d.color)).collect(),
        style: None,
    }
}

#[wasm_bindgen]
impl Nursery {
    pub async fn create(canvas: web_sys::HtmlCanvasElement) -> Result<Nursery, JsValue> {
        let screen = Screen::create(canvas).await?;
        let mut lighting = Lighting::preset("studio").ok_or_else(|| js("no studio lighting"))?;
        lighting.ground_color = [0.62, 0.55, 0.47];
        lighting.bg_bottom = [0.8, 0.72, 0.61];
        lighting.bg_top = [0.5, 0.53, 0.55];
        Ok(Nursery {
            screen,
            lighting,
            world: World::new(),
            shown: (u64::MAX, u64::MAX),
            owed: 0.0,
            time: 0.0,
            camera: Camera { yaw: 0.55, pitch: 0.2, distance: 1.75, fov_y: 0.5, near: 0.03, ..Default::default() },
            follow: Vec3::new(0.0, 0.18, 0.0),
            room: 1.0,
        })
    }

    /// Have the creature of a definition (JSON) in the body grown for it: the one there is, if it is
    /// the same kind, goes on with what it was doing; another takes its place. Returns why not, if
    /// that cannot be, and leaves things as they were.
    pub fn become_(&mut self, definition: &str, body: &[u8]) -> String {
        self.put_on(definition, body).err().unwrap_or_default()
    }

    /// Change its colours or its nature, which needs no new body.
    pub fn change(&mut self, definition: &str) -> String {
        let def: CreatureDef = match serde_json::from_str(definition) {
            Ok(d) => d,
            Err(e) => return e.to_string(),
        };
        let Some(c) = self.world.creatures.first_mut() else { return "there is no creature".into() };
        c.apply_def(def, "page", "page", Vec::new()).err().map_or(String::new(), say)
    }

    /// Tell it something in plain words. Returns what it took from them, or why it did not understand.
    pub fn tell(&mut self, text: &str) -> Result<String, JsValue> {
        let Some(c) = self.world.creatures.first() else { return Err(js("there is no creature")) };
        let id = c.id.clone();
        let mut t = thrum_mind::directive::translate(text).map_err(js)?;
        if t.sets_drive {
            self.point_out(&mut t.drive).map_err(js)?;
            self.world.inject(StimulusKind::Direct { creature: id.clone(), drive: None });
            self.world.inject(StimulusKind::Direct { creature: id.clone(), drive: Some(t.drive) });
        }
        for action in t.actions {
            self.world.inject(StimulusKind::Act { creature: id.clone(), action });
        }
        Ok(t.understood.join(", "))
    }

    /// Leave it to its own mind again.
    pub fn let_be(&mut self) {
        if let Some(id) = self.world.creatures.first().map(|c| c.id.clone()) {
            self.world.inject(StimulusKind::Direct { creature: id, drive: None });
        }
    }

    /// Throw the ball to where the screen is touched: across and down, 0 to 1.
    pub fn throw(&mut self, x: f32, y: f32) {
        let aspect = self.screen.aspect();
        let back = Camera { distance: self.camera.distance * self.room, ..self.camera }.view_proj(aspect).inverse();
        let ray = |z: f32| back.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, z));
        let (a, b) = (ray(0.1), ray(0.9));
        let d = b - a;
        // Above the horizon means as far as it goes.
        let t = if d.y < -1e-4 { -a.y / d.y } else { f32::MAX };
        let p = a + d * t.min(6.0 / d.length().max(1e-3));
        self.ball_to(Vec3::new(p.x, 0.0, p.z));
    }

    /// Make a start behind it.
    pub fn startle(&mut self) {
        if let Some(c) = self.world.creatures.first() {
            let behind = c.frame.root.t - c.frame.root.dir(Vec3::Z) * 0.6;
            self.world.inject(StimulusKind::Startle { pos: behind, intensity: 1.0 });
        }
    }

    /// What is on its mind, for the page to show.
    pub fn mood(&self) -> String {
        self.world.creatures.first().map_or(String::new(), |c| format!("{:?}", c.intent.kind).to_lowercase())
    }

    /// Look at it from in front, a little to one side.
    pub fn face(&mut self) {
        if let Some(c) = self.world.creatures.first() {
            self.camera.yaw = wrap_angle(c.frame.root.r.to_euler(EulerRot::YXZ).0 + 0.5);
        }
    }

    pub fn orbit(&mut self, yaw: f32, pitch: f32) {
        self.camera.yaw = wrap_angle(self.camera.yaw + yaw);
        self.camera.pitch = (self.camera.pitch + pitch).clamp(0.02, 1.3);
    }

    pub fn zoom(&mut self, factor: f32) {
        self.camera.distance = (self.camera.distance * factor).clamp(0.6, 4.0);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.screen.resize(width, height);
    }

    pub fn frame(&mut self, seconds: f32) {
        let dt = seconds.clamp(0.0, 0.1);
        self.time += dt;
        self.owed += dt;
        while self.owed >= TICK {
            self.owed -= TICK;
            self.world.step();
        }
        self.draw(dt);
    }
}

fn named(o: &WorldObject, word: &str) -> bool {
    o.id == word || format!("{:?}", o.kind).eq_ignore_ascii_case(word)
}

impl Nursery {
    fn put_on(&mut self, definition: &str, body: &[u8]) -> Result<(), String> {
        let def: CreatureDef = serde_json::from_str(definition).map_err(|e| e.to_string())?;
        let body = CreatureAssets::from_bytes(&def, body)?;
        if let Some(c) = self.world.creatures.first_mut().filter(|c| c.id == def.id) {
            return c.apply_with_body(def, "page", "page", Vec::new(), Some(body)).map(|_| ()).map_err(say);
        }
        // Whoever was here hands over their place, so that the view need not jump.
        let (at, yaw) = self.world.creatures.first().map_or((Vec3::ZERO, 0.5), |c| (c.frame.root.t, c.frame.root.r.to_euler(EulerRot::YXZ).0));
        let creature = Creature::with_body(def, at * Vec3::new(1.0, 0.0, 1.0), yaw, std::path::Path::new("."), Some(body)).map_err(say)?;
        let mut world = World::new();
        world.objects = std::mem::take(&mut self.world.objects);
        world.creatures.push(creature);
        world.history.push(Vec::new());
        self.world = world;
        self.shown = (u64::MAX, u64::MAX);
        Ok(())
    }

    fn ball_to(&mut self, to: Vec3) {
        let to = to.clamp_length_max(YARD) + Vec3::Y * BALL;
        if self.world.objects.iter().any(|o| o.id == "ball") {
            self.world.inject(StimulusKind::ObjectMove { id: "ball".into(), to, speed: 1.7 });
            return;
        }
        // The first one rolls in from the side of whoever is looking.
        let from = (self.camera.eye() * Vec3::new(1.0, 0.0, 1.0)).clamp_length_max(1.4) + Vec3::Y * BALL;
        let ball = WorldObject {
            id: "ball".into(),
            kind: ObjectKind::Ball,
            pos: from,
            vel: Vec3::ZERO,
            radius: BALL,
            color: [0.86, 0.2, 0.16],
            solid: true,
            target: Some(to),
            speed: 1.7,
        };
        self.world.inject(StimulusKind::ObjectAppear { object: ball });
    }

    /// Turn the words for things in a goal into the things: "here" is in front of whoever is looking,
    /// and a ball that is spoken of is there.
    fn point_out(&mut self, drive: &mut Drive) -> Result<(), String> {
        if let DriveGoal::Approach { target } = &drive.goal {
            if target == "here" {
                let eye = self.camera.eye() * Vec3::new(1.0, 0.0, 1.0);
                let to = self.follow * Vec3::new(1.0, 0.0, 1.0) + (eye - self.follow * Vec3::new(1.0, 0.0, 1.0)) * 0.45;
                drive.goal = DriveGoal::Travel { to: Some(to.clamp_length_max(YARD)), heading: None, toward: None };
                drive.until = Until::Arrived;
                return Ok(());
            }
        }
        let target = match &mut drive.goal {
            DriveGoal::Travel { toward: Some(t), .. } => t,
            DriveGoal::Approach { target } | DriveGoal::Avoid { target } | DriveGoal::Play { target } => target,
            _ => return Ok(()),
        };
        if let Some(o) = self.world.objects.iter().find(|o| named(o, target)) {
            *target = o.id.clone();
        } else if target == "ball" {
            // Beside it and a little nearer, where whoever is looking can see it.
            let (s, c) = self.camera.yaw.sin_cos();
            let at = self.follow + Vec3::new(c, 0.0, -s) * 0.4 + Vec3::new(s, 0.0, c) * 0.12;
            self.ball_to(Vec3::new(at.x, 0.0, at.z));
        } else {
            return Err(format!("there is no {target} here, only a ball"));
        }
        Ok(())
    }

    fn draw(&mut self, dt: f32) {
        let mut joints = Vec::new();
        let mut eyes = Vec::new();
        if let Some(c) = self.world.creatures.first() {
            if self.shown.0 != c.mesh_version {
                self.screen.renderer.upload_creature("it", &c.assets.mesh, look_of(c));
            } else if self.shown.1 != c.look_version {
                self.screen.renderer.set_look("it", look_of(c));
            }
            self.shown = (c.mesh_version, c.look_version);
            joints = c.skin_matrices();
            eyes = c.frame.eyes.clone();
            let (lo, hi) = c.assets.mesh.bounds();
            let want = c.frame.root.t * Vec3::new(1.0, 0.0, 1.0) + Vec3::Y * (hi.y - lo.y).clamp(0.1, 1.5) * 0.5;
            self.follow += (want - self.follow) * (1.0 - (-dt / 0.25).exp());
            let size = ((hi.y - lo.y) / 0.42).max((hi.z - lo.z) / 0.42).clamp(0.85, 2.2);
            self.room += (size - self.room) * (1.0 - (-dt / 0.3).exp());
        }
        self.camera.target = self.follow;
        self.camera.fov_y = field_of_view(self.screen.aspect(), false, 0.5);
        let props = (self.world.objects.iter())
            .map(|o| PropDraw {
                shape: PropShape::Sphere,
                model: Mat4::from_scale_rotation_translation(Vec3::splat(o.radius), Quat::IDENTITY, o.pos),
                color: srgb_to_linear(o.color),
            })
            .collect();
        let scene = Scene {
            camera: Camera { distance: self.camera.distance * self.room, ..self.camera },
            lighting: &self.lighting,
            mode: RenderMode::Lit,
            creatures: if joints.is_empty() { Vec::new() } else { vec![CreatureDraw { key: "it", joints: &joints, eyes: &eyes }] },
            props,
            lines: None,
            time: self.time,
            show_ground: true,
            focus: self.follow,
            reach: 1.0,
        };
        self.screen.show(&scene);
    }
}
