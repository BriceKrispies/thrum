//! A scene with characters in it, on a canvas. `thrum-stage` decides what happens; this shows it,
//! and turns the page's thumbstick and buttons into what the player wants.
use crate::performer::{Body, Cast, Performer};
use crate::pet::{self, Pet};
use crate::scenery;
use crate::screen::Screen;
use crate::sight::{field_of_view, FirstPerson};
use crate::{js, wardrobe};
use std::collections::BTreeMap;
use std::rc::Rc;
use thrum_beast::{Leader, Wish};
use thrum_core::camera::Camera;
use thrum_core::glam::Vec2;
use thrum_core::math::{wrap_angle, Xf};
use thrum_core::{Mat4, Quat, Vec3};
use thrum_render::{CreatureDraw, CreatureLook, Lighting, Look, RenderMode, Scene};
use thrum_stage::{Description, Doing, Stage, STEP};
use wasm_bindgen::prelude::*;

/// The view comes no nearer than this for something in between (m): better to look through a stall
/// than at the back of a head.
const CLOSEST: f32 = 2.6;

#[wasm_bindgen]
pub struct Show {
    screen: Screen,
    lighting: Lighting,
    stage: Stage,
    bodies: BTreeMap<String, Rc<Body>>,
    casts: BTreeMap<String, Rc<Cast>>,
    /// Who plays each actor; an actor without a character is not seen.
    players: Vec<Option<Performer>>,
    /// Meshes of what stands still.
    still: Vec<String>,
    /// Where everyone was a step ago, to draw between steps.
    before: Vec<(Vec3, f32)>,
    owed: f32,
    time: f32,
    stick: Vec2,
    /// The way the view faces, how far down it looks, and from how far.
    heading: f32,
    pitch: f32,
    distance: f32,
    /// The distance something in between leaves room for.
    room: f32,
    /// What the view follows, a little behind.
    follow: Option<Vec3>,
    /// Seconds since the view was last turned by hand.
    untouched: f32,
    inside: bool,
    first_person: FirstPerson,
    camera: Camera,
    pet: Pet,
    /// How far down the view looks to see over it (rad).
    over: f32,
    /// What the player was doing when last looked at, for the animal to join in as it begins.
    was: Option<&'static str>,
}

#[wasm_bindgen]
impl Show {
    /// Set a scene (JSON) with the things that stand about in it.
    pub async fn create(canvas: web_sys::HtmlCanvasElement, scene: &str, things: Vec<u8>) -> Result<Show, JsValue> {
        let d: Description = serde_json::from_str(scene).map_err(js)?;
        let stage = Stage::new(&d).map_err(js)?;
        let mut screen = Screen::create(canvas).await?;
        let land = d.land;
        scenery::lay(&mut screen.renderer, &land);
        let placed: Vec<(String, Xf)> = (d.things.iter())
            .map(|t| {
                let p = Vec2::from(t.at);
                (t.kind.clone(), Xf::new(Vec3::new(p.x, land.height(p) + t.lift, p.y), Quat::from_rotation_y(t.yaw.to_radians())))
            })
            .collect();
        let mut meshes = wardrobe::placed(&things, &placed).map_err(js)?;
        meshes.insert("plain".into(), scenery::plain(&d));
        let mut still = Vec::new();
        for (material, m) in &meshes {
            let key = format!("still/{material}");
            screen.renderer.upload_creature(&key, m, CreatureLook::default());
            screen.renderer.borrow_textures(&key, material);
            still.push(key);
        }
        let lighting = scenery::daylight(Look::Plain).ok_or_else(|| js("no daylight"))?;
        let heading = stage.player().map_or(0.0, |p| stage.actors[p].yaw);
        let players = stage.actors.iter().map(|_| None).collect();
        let before = stage.actors.iter().map(|a| (a.pos, a.yaw)).collect();
        Ok(Show {
            screen,
            lighting,
            stage,
            bodies: BTreeMap::new(),
            casts: BTreeMap::new(),
            players,
            still,
            before,
            owed: 0.0,
            time: 0.0,
            stick: Vec2::ZERO,
            heading,
            pitch: 0.24,
            distance: 4.6,
            room: 4.6,
            follow: None,
            untouched: 9.0,
            inside: false,
            first_person: FirstPerson::default(),
            camera: Camera::default(),
            pet: Pet::new(Vec2::ZERO, 1),
            over: 0.0,
            was: None,
        })
    }

    /// Bring in a body: its rig with all the moves, and everything it can wear.
    pub fn add_body(&mut self, id: &str, rig: Vec<u8>, parts: Vec<u8>) -> Result<(), JsValue> {
        self.bodies.insert(id.to_string(), Rc::new(Body::read(&rig, &parts).map_err(js)?));
        Ok(())
    }

    pub fn has_body(&self, id: &str) -> bool {
        self.bodies.contains_key(id)
    }

    pub fn set_texture(&mut self, key: &str, color: &[u8], normal: &[u8], orm: &[u8], tint: Vec<f32>) -> Result<(), JsValue> {
        self.screen.set_texture(key, color, normal, orm, &tint)
    }

    /// Bring in a character (JSON, see [`Cast`]), whose body and textures are there already.
    pub fn add_character(&mut self, id: &str, character: &str) -> Result<(), JsValue> {
        let cast = Cast::read(character, &self.bodies).map_err(js)?;
        self.casts.insert(id.to_string(), Rc::new(cast));
        Ok(())
    }

    /// Have an actor played by this character from now on. Nothing else about the actor changes.
    pub fn set_character(&mut self, actor: &str, character: &str) -> Result<(), JsValue> {
        let i = self.stage.index(actor).ok_or_else(|| js(format!("no actor `{actor}`")))?;
        let cast = self.casts.get(character).ok_or_else(|| js(format!("no character `{character}`")))?.clone();
        self.stage.set_kit(i, cast.kit.clone());
        for key in self.players[i].take().map(|p| p.keys()).unwrap_or_default() {
            self.screen.renderer.remove_creature(&key);
        }
        self.players[i] = Some(Performer::new(actor, cast));
        self.first_person.reset();
        Ok(())
    }

    /// Have an animal come along (see `Pet::enter`): it starts out beside the player.
    pub fn bring_pet(&mut self, glb: &[u8], about: &str, shape: &str, coat: &str, nature: &str) -> Result<(), JsValue> {
        let new = self.pet.body().is_none();
        self.pet.enter(&mut self.screen.renderer, glb, about, shape, coat).map_err(js)?;
        self.pet.set_nature(nature).map_err(js)?;
        if let Some(a) = self.stage.player().map(|p| &self.stage.actors[p]).filter(|_| new) {
            let beside = a.flat() + a.ahead().perp() * 1.6 + a.ahead() * 0.8;
            self.pet.mind.at = self.stage.world.push_out(beside, a.pos.y, 1.5, 0.4);
            self.pet.mind.yaw = wrap_angle(a.yaw + 0.5);
        }
        Ok(())
    }

    pub fn send_pet_away(&mut self) {
        self.pet.leave(&mut self.screen.renderer);
    }

    /// What the animal is to do: `heel`, `stay` or `own`. False if it is none of these.
    pub fn tell_pet(&mut self, what: &str) -> bool {
        self.pet.mind.wish = match what {
            "heel" => Wish::Heel,
            "stay" => Wish::Stay,
            "own" => Wish::Own,
            _ => return false,
        };
        true
    }

    /// Put someone else in charge of an actor: `player`, `companion` or one of the scene's rounds.
    pub fn set_role(&mut self, actor: &str, role: &str) -> Result<(), JsValue> {
        let i = self.stage.index(actor).ok_or_else(|| js(format!("no actor `{actor}`")))?;
        let was = self.stage.player();
        self.stage.set_role(i, role).map_err(js)?;
        if let Some(p) = self.stage.player().filter(|p| Some(*p) != was) {
            self.first_person.reset();
            self.heading = self.stage.actors[p].yaw;
        }
        Ok(())
    }

    /// Actors by name, and who is in charge of each: `id role id role …`.
    pub fn roles(&self) -> Vec<String> {
        self.stage.actors.iter().flat_map(|a| [a.id.clone(), a.role.clone()]).collect()
    }

    /// The thumbstick, each way from -1 to 1: right and forwards.
    pub fn stick(&mut self, right: f32, forwards: f32) {
        self.stick = Vec2::new(right, forwards).clamp_length_max(1.0);
    }

    pub fn jump(&mut self) {
        self.stage.input.jump = true;
    }

    /// A one-off move by name.
    pub fn deed(&mut self, name: &str) {
        self.stage.input.deed = Some(name.to_string());
    }

    pub fn use_spot(&mut self) {
        self.stage.input.use_spot = true;
    }

    /// What there is to do here: the name of the spot at hand, empty when there is none, or
    /// `Stop` while using one.
    pub fn at_hand(&self) -> String {
        let Some(p) = self.stage.player() else { return String::new() };
        match self.stage.actors[p].doing {
            Doing::At { .. } => "Stop".into(),
            Doing::Free => self.stage.at_hand(p).map_or(String::new(), |s| self.stage.world.spots[s].label.clone()),
            _ => String::new(),
        }
    }

    pub fn set_first_person(&mut self, on: bool) {
        self.inside = on;
        self.first_person.reset();
        if let Some(p) = self.stage.player().filter(|_| on) {
            self.heading = self.stage.actors[p].yaw;
            self.pitch = 0.0;
        } else {
            self.pitch = 0.24;
        }
    }

    /// Get a look ready ahead of its first use, which would otherwise stutter.
    pub fn prepare_look(&mut self, name: &str) {
        if let Some(look) = Look::parse(name) {
            self.screen.prepare(look);
        }
    }

    /// Draw everything in another look, by its name (see `Look`).
    pub fn set_look(&mut self, name: &str) -> Result<(), JsValue> {
        let look = Look::parse(name).ok_or_else(|| js(format!("no look `{name}`")))?;
        self.lighting = scenery::daylight(look).ok_or_else(|| js("no daylight"))?;
        self.screen.set_short_side(look.short_side());
        Ok(())
    }

    /// Turn the view by a drag, in radians.
    pub fn turn(&mut self, yaw: f32, pitch: f32) {
        self.heading = wrap_angle(self.heading + yaw);
        self.pitch = if self.inside { (self.pitch + pitch).clamp(-1.2, 1.3) } else { (self.pitch + pitch).clamp(-0.1, 1.2) };
        self.untouched = 0.0;
    }

    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(1.8, 11.0);
    }

    /// Draw at this share of the canvas's own resolution, for a phone that cannot keep up.
    pub fn set_detail(&mut self, detail: f32) {
        self.screen.set_detail(detail);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.screen.resize(width, height);
    }

    /// Where to write each actor's name: x and y across the canvas (0 to 1), and whether to.
    pub fn labels(&self) -> Vec<f32> {
        let aspect = self.screen.aspect();
        (self.stage.actors.iter().enumerate())
            .flat_map(|(i, a)| {
                let top = a.pos + Vec3::Y * 2.0;
                let near = top.distance(self.camera.eye()) < 14.0 && self.stage.player() != Some(i);
                match self.camera.project(top, aspect, 1.0).filter(|_| near) {
                    Some(p) => [p.x / aspect, p.y, 1.0],
                    None => [0.0; 3],
                }
            })
            .collect()
    }

    /// Move on by so many seconds and draw.
    pub fn frame(&mut self, seconds: f32) {
        // A phone that was asleep does not owe the whole nap.
        let dt = seconds.clamp(0.0, 0.1);
        self.time += dt;
        self.untouched += dt;
        let ahead = Vec2::new(self.heading.sin(), self.heading.cos());
        let right = Vec2::new(-ahead.y, ahead.x);
        self.stage.input.go = ahead * self.stick.y + right * self.stick.x;
        self.stage.input.face = self.inside.then_some(self.heading);
        self.owed += dt;
        while self.owed >= STEP {
            self.owed -= STEP;
            self.before = self.stage.actors.iter().map(|a| (a.pos, a.yaw)).collect();
            self.stage.step();
        }
        self.draw(dt);
    }
}

impl Show {
    fn draw(&mut self, dt: f32) {
        let u = self.owed / STEP;
        let me = self.stage.player();
        let mut places = Vec::new();
        for (i, a) in self.stage.actors.iter().enumerate() {
            let (p, yaw) = self.before[i];
            let place = Xf::new(p.lerp(a.pos, u), Quat::from_rotation_y(yaw + wrap_angle(a.yaw - yaw) * u));
            places.push(place);
            if let Some(player) = &mut self.players[i] {
                // Clay figures are moved by hand between pictures, twelve times a second.
                let hold = if self.lighting.look == Look::Clay { 1.0 / 12.0 } else { 0.0 };
                player.perform(a, &self.stage.world, &place, dt, hold);
                player.dress(&mut self.screen.renderer, self.inside && me == Some(i));
            }
        }
        if let Some(i) = me {
            self.aim(i, &places[i], dt);
        }
        let pet = self.live_pet(me, dt);
        self.camera.fov_y = field_of_view(self.screen.aspect(), self.inside, 0.75);
        let still = [Mat4::IDENTITY];
        let mut creatures: Vec<CreatureDraw> = self.still.iter().map(|k| CreatureDraw { key: k, joints: &still, eyes: &[] }).collect();
        for p in self.players.iter().flatten() {
            creatures.extend(p.drawn.keys().map(|k| CreatureDraw { key: k, joints: &p.joints, eyes: &[] }));
        }
        if let Some(joints) = &pet {
            creatures.push(CreatureDraw { key: pet::KEY, joints, eyes: &[] });
        }
        // The shadows cover what is ahead of the player rather than behind the view.
        let view = Vec3::new(self.heading.sin(), 0.0, self.heading.cos());
        let focus = me.map_or(Vec3::ZERO, |i| places[i].t) + view * 3.0;
        let scene = Scene {
            camera: self.camera,
            lighting: &self.lighting,
            mode: RenderMode::Lit,
            creatures,
            props: Vec::new(),
            lines: None,
            time: self.time,
            show_ground: true,
            // In whole steps, or the edges of shadows would crawl.
            focus: (focus * 4.0).round() / 4.0,
            reach: 6.0,
        };
        self.screen.show(&scene);
    }

    /// How steeply to look down at the player for the animal not to hide them.
    fn look_over(&self, at: Vec3) -> f32 {
        let Some(b) = self.pet.body() else { return 0.0 };
        let (from, back) = (Vec2::new(at.x, at.z), -Vec2::new(self.heading.sin(), self.heading.cos()));
        let mind = &self.pet.mind;
        let ahead = Vec2::new(mind.yaw.sin(), mind.yaw.cos());
        let top = self.stage.world.ground(mind.at) + b.height * 0.95 - (at.y - 0.35);
        (0..=6)
            .map(|k| mind.at + ahead * (b.middle + b.long * (k as f32 / 6.0 - 0.5) * 0.9) - from)
            // Behind the player, and across the line of sight.
            .filter(|p| p.dot(back) > 0.3 && p.dot(back) < self.distance && p.perp_dot(back).abs() < 0.3 + b.long * 0.13)
            .map(|p| (top / p.dot(back)).atan())
            .fold(0.0, f32::max)
            .min(1.05)
    }

    /// The animal goes with whoever is steered, and joins in what they do.
    fn live_pet(&mut self, me: Option<usize>, dt: f32) -> Option<Vec<Mat4>> {
        self.pet.mind.leader = me.map(|i| {
            let a = &self.stage.actors[i];
            let doing = match &a.doing {
                Doing::Air => Some("jump"),
                Doing::Once { asked, .. } if asked == "attack" => Some("attack"),
                _ => None,
            };
            let deed = doing.filter(|_| doing != self.was);
            self.was = doing;
            Leader { at: a.flat(), yaw: a.yaw, speed: a.vel.length(), deed }
        });
        let hold = if self.lighting.look == Look::Clay { 1.0 / 12.0 } else { 0.0 };
        self.pet.live(&self.stage.world, dt, hold).map(|(_, joints)| joints)
    }

    /// Point the camera: from inside the player, or from behind and above.
    fn aim(&mut self, i: usize, place: &Xf, dt: f32) {
        let behind = self.heading + std::f32::consts::PI;
        let base = Camera { near: 0.05, far: 90.0, ..self.camera };
        if let (true, Some(p)) = (self.inside, &self.players[i]) {
            let (eyes, glance) = self.first_person.look(&p.world, &p.cast.body.wardrobe, dt);
            let pitch = (glance - self.pitch).clamp(-1.4, 1.3);
            let eyes = place.point(eyes);
            let ahead = Vec3::new(self.heading.sin() * pitch.cos(), pitch.sin(), self.heading.cos() * pitch.cos());
            self.camera = Camera { target: eyes + ahead, yaw: behind, pitch: -pitch, distance: 1.0, near: 0.04, ..base };
            self.follow = None;
            return;
        }
        // Walking to the side swings the view round to follow, unless it was just turned by hand.
        if self.untouched > 0.8 && self.stick.length() > 0.2 {
            self.heading = wrap_angle(self.heading - self.stick.x * 1.1 * dt);
        }
        let want = place.t + Vec3::Y * 1.25;
        let at = self.follow.map_or(want, |f| f + (want - f) * (1.0 - (-dt / 0.07).exp()));
        self.follow = Some(at);
        // Look over the animal when it has got in between.
        self.over += (self.look_over(at) - self.over) * (1.0 - (-dt / 0.22).exp());
        let full = Camera { target: at, yaw: behind, pitch: self.pitch.max(self.over), distance: self.distance, ..base };
        // Come in front of whatever is in between: at once, and back out slowly.
        let room = self.distance * self.stage.world.sight(at, full.eye());
        self.room = if room < self.room { room } else { self.room + (room - self.room) * (1.0 - (-dt / 0.3).exp()) };
        self.camera = Camera { distance: self.room.max(CLOSEST.min(self.distance)), ..full };
    }
}
