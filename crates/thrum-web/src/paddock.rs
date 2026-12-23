//! An animal in a meadow, made one of a kind by the page: other proportions, another coat, a nature.
//! What it is and does is in `thrum-beast`; this draws it. `scripts/characters/animals.py` makes the files.
use crate::js;
use crate::pet::{self, Pet};
use crate::scenery;
use crate::screen::Screen;
use crate::sight::field_of_view;
use thrum_beast::{Ball, Wish};
use thrum_core::camera::Camera;
use thrum_core::glam::Vec2;
use thrum_core::math::wrap_angle;
use thrum_core::{Mat4, Quat, Vec3};
use thrum_render::{CreatureDraw, CreatureLook, Lighting, Look, PropDraw, PropShape, RenderMode, Scene};
use thrum_stage::{Description, World};
use wasm_bindgen::prelude::*;

/// The ball, across half of it (m).
const BALL: f32 = 0.16;

#[wasm_bindgen]
pub struct Paddock {
    screen: Screen,
    lighting: Lighting,
    world: World,
    pet: Pet,
    camera: Camera,
    follow: Vec3,
    room: f32,
    time: f32,
}

#[wasm_bindgen]
impl Paddock {
    pub async fn create(canvas: web_sys::HtmlCanvasElement, scene: &str, seed: u32) -> Result<Paddock, JsValue> {
        let d: Description = serde_json::from_str(scene).map_err(js)?;
        let mut screen = Screen::create(canvas).await?;
        scenery::lay(&mut screen.renderer, &d.land);
        screen.renderer.upload_creature("plain", &scenery::plain(&d), CreatureLook::default());
        Ok(Paddock {
            screen,
            lighting: scenery::daylight(Look::Plain).ok_or_else(|| js("no daylight"))?,
            world: World::new(&d).map_err(js)?,
            pet: Pet::new(Vec2::ZERO, seed.into()),
            camera: Camera { yaw: 1.5, pitch: 0.17, distance: 3.3, near: 0.05, far: 90.0, ..Default::default() },
            follow: Vec3::ZERO,
            room: 1.0,
            time: 0.0,
        })
    }

    /// Let in an animal in place of the one there is, with its proportions and its coat.
    pub fn enter(&mut self, glb: &[u8], about: &str, shape: &str, coat: &str) -> Result<(), JsValue> {
        self.pet.enter(&mut self.screen.renderer, glb, about, shape, coat).map_err(js)
    }

    pub fn set_shape(&mut self, shape: &str) -> Result<(), JsValue> {
        self.pet.set_shape(&mut self.screen.renderer, shape).map_err(js)
    }

    pub fn set_coat(&mut self, coat: &str) -> Result<(), JsValue> {
        self.pet.set_coat(&mut self.screen.renderer, coat).map_err(js)
    }

    pub fn set_nature(&mut self, nature: &str) -> Result<(), JsValue> {
        self.pet.set_nature(nature).map_err(js)
    }

    /// Ask it for something. False if it is no such thing.
    pub fn wish(&mut self, what: &str) -> bool {
        self.pet.mind.wish = match what {
            "own" => Wish::Own,
            "stay" => Wish::Stay,
            "walk" => Wish::Ring(0.35),
            "run" => Wish::Ring(1.0),
            "graze" => Wish::Graze,
            "shun" => Wish::Shun,
            "play" => Wish::Play,
            "come" => {
                // Most of the way to whoever is looking.
                let eye = Camera { target: self.follow, distance: self.camera.distance * self.room, ..self.camera }.eye();
                Wish::Go(self.pet.mind.at.lerp(Vec2::new(eye.x, eye.z), 0.6), 0.8)
            }
            _ => return false,
        };
        self.pet.mind.doing = None;
        if matches!(what, "play" | "shun") && self.pet.mind.ball.is_none() {
            let ahead = Vec2::new(self.pet.mind.yaw.sin(), self.pet.mind.yaw.cos()) * 3.0;
            self.ball_to(self.pet.mind.at + ahead);
        }
        true
    }

    /// Do a move once. False if it has no such move.
    pub fn act(&mut self, name: &str) -> bool {
        self.pet.act(name)
    }

    /// Throw the ball to where the picture was tapped (0 to 1 across and down).
    pub fn throw(&mut self, x: f32, y: f32) {
        let back = self.view().view_proj(self.screen.aspect()).inverse();
        let ray = |z: f32| back.project_point3(Vec3::new(x * 2.0 - 1.0, 1.0 - y * 2.0, z));
        let (a, b) = (ray(0.1), ray(0.9));
        let d = (b - a).normalize_or(Vec3::NEG_Y);
        let ground = self.world.ground(self.pet.mind.at);
        // Above the horizon means as far as it goes.
        let t = if d.y < -1e-3 { (ground - a.y) / d.y } else { 12.0 };
        let p = a + d * t.clamp(0.0, 12.0 + self.room * 3.0);
        self.ball_to(Vec2::new(p.x, p.z).clamp_length_max(9.0));
        if matches!(self.pet.mind.wish, Wish::Stay | Wish::Go(..) | Wish::Ring(_) | Wish::Graze) {
            self.pet.mind.wish = Wish::Own;
        }
        self.pet.mind.noticed();
    }

    fn ball_to(&mut self, p: Vec2) {
        self.pet.mind.ball = Some(Ball { pos: Vec3::new(p.x, self.world.ground(p) + 1.4, p.y), vel: Vec3::ZERO, radius: BALL });
    }

    pub fn startle(&mut self) {
        let behind = Vec2::new(self.pet.mind.yaw.sin(), self.pet.mind.yaw.cos());
        self.pet.mind.startle(self.pet.mind.at - behind);
    }

    pub fn mood(&self) -> String {
        self.pet.mind.mood().to_string()
    }

    pub fn set_look(&mut self, name: &str) -> Result<(), JsValue> {
        let look = Look::parse(name).ok_or_else(|| js(format!("no look `{name}`")))?;
        self.lighting = scenery::daylight(look).ok_or_else(|| js("no daylight"))?;
        self.screen.set_short_side(look.short_side());
        Ok(())
    }

    /// Look at it from in front, a little to one side.
    pub fn face(&mut self) {
        self.camera.yaw = wrap_angle(self.pet.mind.yaw + 0.9);
    }

    pub fn orbit(&mut self, yaw: f32, pitch: f32) {
        self.camera.yaw = wrap_angle(self.camera.yaw + yaw);
        self.camera.pitch = (self.camera.pitch + pitch).clamp(0.02, 1.2);
    }

    pub fn zoom(&mut self, factor: f32) {
        self.camera.distance = (self.camera.distance * factor).clamp(1.3, 7.0);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.screen.resize(width, height);
    }

    fn view(&self) -> Camera {
        Camera { target: self.follow, distance: self.camera.distance * self.room, fov_y: field_of_view(self.screen.aspect(), false, 0.62), ..self.camera }
    }

    pub fn frame(&mut self, seconds: f32) {
        let dt = seconds.clamp(0.0, 0.1);
        self.time += dt;
        let live = self.pet.live(&self.world, dt, if self.lighting.look == Look::Clay { 1.0 / 12.0 } else { 0.0 });
        if let (Some((place, _)), Some(b)) = (&live, self.pet.body()) {
            let heart = place.t + place.dir(Vec3::Z) * b.middle + Vec3::Y * b.height * 0.5;
            self.follow += (heart - self.follow) * (1.0 - (-dt / 0.07).exp());
            self.room += (b.height.max(b.long * 0.8).max(0.6) - self.room) * (1.0 - (-dt / 0.25).exp());
        }
        let still = [Mat4::IDENTITY];
        let mut creatures = vec![CreatureDraw { key: "plain", joints: &still, eyes: &[] }];
        if let Some((_, joints)) = &live {
            creatures.push(CreatureDraw { key: pet::KEY, joints, eyes: &[] });
        }
        let ball = self.pet.mind.ball.map(|b| PropDraw {
            shape: PropShape::Sphere,
            model: Mat4::from_scale_rotation_translation(Vec3::splat(b.radius), Quat::IDENTITY, b.pos),
            color: [0.62, 0.05, 0.03],
        });
        let scene = Scene {
            camera: self.view(),
            lighting: &self.lighting,
            mode: RenderMode::Lit,
            creatures,
            props: ball.into_iter().collect(),
            lines: None,
            time: self.time,
            show_ground: true,
            focus: (self.follow * 4.0).round() / 4.0,
            reach: 6.0,
        };
        self.screen.show(&scene);
    }
}
