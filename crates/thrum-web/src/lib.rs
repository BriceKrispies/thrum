//! Animated humans in a browser, drawn by Thrum's own renderer over WebGPU: one to look at and dress
//! ([`Viewer`]), or several in a scene to walk about in ([`show::Show`]). The pages (`www/`) own the
//! controls and call `frame` once per animation frame.
//!
//! The motion is the animator's: clips from the character's file are played, looped and
//! cross-faded, and nothing is added to them. `scripts/characters/prepare.py` makes the files and
//! `scripts/web.py` builds and serves the page.
#![cfg(target_arch = "wasm32")]
mod clip;
#[cfg(feature = "creatures")]
mod nursery;
mod performer;
mod scenery;
mod screen;
mod show;
mod sight;
mod wardrobe;

use clip::{length, mix, sample};
use screen::Screen;
use sight::{field_of_view, FirstPerson};
use std::collections::BTreeMap;
use thrum_core::camera::Camera;
use thrum_core::skeleton::{Pose, Skeleton};
use thrum_core::{Mat4, Quat, Vec3};
use thrum_gltf::Clip;
use thrum_render::{CreatureDraw, CreatureLook, Lighting, PropDraw, PropShape, RenderMode, Scene};
use wardrobe::Wardrobe;
use wasm_bindgen::prelude::*;

/// Seconds one clip takes to fade into the next.
const FADE: f32 = 0.25;

fn js(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

/// A clip being played.
#[derive(Clone, Copy)]
struct Playing {
    clip: usize,
    /// Position in the clip, 0 to 1.
    at: f32,
    /// Ground speed of the clip at its own pace (m/s).
    ground: f32,
}

/// A one-off move laid over whatever is playing: a jump, a slide, a roll.
struct Act {
    clip: usize,
    /// Seconds since it began.
    t: f32,
    /// Per frame of the clip: the share of the walking speed kept, and the move's own speed (m/s).
    carry: Vec<f32>,
    travel: Vec<f32>,
    /// Stay on the last pose until something else is asked for (a death).
    hold: bool,
    /// 1 until something else is chosen, then falling to 0 as the move gives way to it.
    grip: f32,
    leaving: bool,
    /// The pose on screen when this move cut another one short: it fades in from there.
    from: Option<Pose>,
}

/// Seconds a move takes to take over, and to hand back.
const ACT_IN: f32 = 0.1;
const ACT_OUT: f32 = 0.25;

impl Act {
    fn weight(&self, length: f32) -> f32 {
        let w = (self.t / ACT_IN).min((length - self.t) / ACT_OUT).clamp(0.0, 1.0);
        w * w * (3.0 - 2.0 * w) * self.grip
    }
}

impl Character {
    /// The pose on screen.
    fn pose(&self) -> Pose {
        let mut pose = sample(&self.clips[self.now.clip], self.now.at);
        if let Some((p, w)) = self.before {
            pose = mix(&pose, &sample(&self.clips[p.clip], p.at), w * w * (3.0 - 2.0 * w));
        }
        if let Some(a) = &self.act {
            let whole = length(&self.clips[a.clip]);
            let under = a.from.as_ref().filter(|_| a.t < ACT_IN).unwrap_or(&pose);
            pose = mix(under, &sample(&self.clips[a.clip], a.t / whole), a.weight(whole));
        }
        pose
    }
}

fn along(curve: &[f32], at: f32) -> f32 {
    let x = at.clamp(0.0, 1.0) * curve.len().saturating_sub(1) as f32;
    let get = |i: usize| curve.get(i).copied().unwrap_or(0.0);
    get(x as usize) + (get((x as usize + 1).min(curve.len().max(1) - 1)) - get(x as usize)) * x.fract()
}

struct Character {
    skel: Skeleton,
    clips: Vec<Clip>,
    now: Playing,
    /// The clip being left and how much of it is still showing.
    before: Option<(Playing, f32)>,
    act: Option<Act>,
}

#[wasm_bindgen]
pub struct Viewer {
    screen: Screen,
    lighting: Lighting,
    character: Option<Character>,
    travelled: f32,
    time: f32,
    camera: Camera,
    wardrobe: Option<Wardrobe>,
    /// What is worn and held, by part name.
    worn: Vec<String>,
    /// Per material, the parts its mesh on the GPU was made of.
    drawn: BTreeMap<String, Vec<usize>>,
    /// Seen through the character's own eyes, looking this far left and up of straight ahead.
    first_person: Option<(f32, f32)>,
    sight: FirstPerson,
    /// How far the last frame moved on (s).
    stepped: f32,
}

#[wasm_bindgen]
impl Viewer {
    pub async fn create(canvas: web_sys::HtmlCanvasElement) -> Result<Viewer, JsValue> {
        let screen = Screen::create(canvas).await?;
        let camera = Camera { target: Vec3::Y * 0.9, yaw: 0.6, pitch: 0.12, distance: 4.6, fov_y: 0.5, ..Default::default() };
        let lighting = Lighting::preset("studio").ok_or_else(|| js("no studio lighting"))?;
        Ok(Viewer {
            screen,
            lighting,
            character: None,
            travelled: 0.0,
            time: 0.0,
            camera,
            wardrobe: None,
            worn: Vec::new(),
            drawn: BTreeMap::new(),
            first_person: None,
            sight: FirstPerson::default(),
            stepped: 0.0,
        })
    }

    /// Take on a body: its rig with all the moves (GLB), and its clothes and other parts. The clip
    /// carries on from where the last body was in it.
    pub fn load(&mut self, rig: Vec<u8>, parts: Vec<u8>, clip: &str, ground: f32) -> Result<(), JsValue> {
        let asset = thrum_gltf::import_glb(&rig).map_err(js)?;
        let skel = asset.skeleton.ok_or_else(|| js("the body has no skeleton"))?;
        let clips: Vec<Clip> = asset.clips.into_iter().filter(|c| !c.poses.is_empty()).collect();
        let index = clips.iter().position(|c| c.name == clip).ok_or_else(|| js(format!("no clip `{clip}`")))?;
        self.wardrobe = Some(Wardrobe::read(&parts, &skel).map_err(js)?);
        self.drawn.clear();
        let at = self.character.as_ref().map_or(0.0, |c| c.now.at);
        self.character = Some(Character { skel, clips, now: Playing { clip: index, at, ground }, before: None, act: None });
        self.dress();
        Ok(())
    }

    /// Put on these parts, and nothing else.
    pub fn wear(&mut self, parts: Vec<String>) {
        self.worn = parts;
        self.dress();
    }

    /// The surface of a material: JPEGs of its colour, normal map (may be empty) and packed
    /// roughness and metal, the colour multiplied by a tint.
    pub fn set_texture(&mut self, material: &str, color: &[u8], normal: &[u8], orm: &[u8], tint: Vec<f32>) -> Result<(), JsValue> {
        self.screen.set_texture(material, color, normal, orm, &tint)
    }

    /// See through the character's eyes, or from outside again.
    pub fn set_first_person(&mut self, on: bool) {
        self.first_person = on.then_some((0.0, 0.0));
        self.sight.reset();
        self.dress();
    }

    /// Fade to another clip of the same character. Walks keep their place in the stride.
    pub fn play(&mut self, clip: &str, ground: f32) -> Result<(), JsValue> {
        let c = self.character.as_mut().ok_or_else(|| js("no character"))?;
        let index = c.clips.iter().position(|k| k.name == clip).ok_or_else(|| js(format!("no clip `{clip}`")))?;
        if let Some(a) = &mut c.act {
            a.leaving = true;
        }
        if index != c.now.clip {
            let at = if c.now.ground > 0.0 && ground > 0.0 { c.now.at } else { 0.0 };
            c.before = Some((c.now, 1.0));
            c.now = Playing { clip: index, at, ground };
        }
        Ok(())
    }

    /// Do a one-off move over the current clip, then return to it. It cuts short any other.
    pub fn act(&mut self, clip: &str, carry: Vec<f32>, travel: Vec<f32>, hold: bool) -> Result<(), JsValue> {
        let c = self.character.as_mut().ok_or_else(|| js("no character"))?;
        let index = c.clips.iter().position(|k| k.name == clip).ok_or_else(|| js(format!("no clip `{clip}`")))?;
        let from = c.act.is_some().then(|| c.pose());
        c.act = Some(Act { clip: index, t: 0.0, carry, travel, hold, grip: 1.0, leaving: false, from });
        Ok(())
    }

    /// Whether a one-off move is running.
    pub fn acting(&self) -> bool {
        self.character.as_ref().is_some_and(|c| c.act.is_some())
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.screen.resize(width, height);
    }

    /// Move the first-person view between the eyes (0) and the chest (1).
    pub fn set_arms_view(&mut self, amount: f32) {
        self.sight.from = amount.clamp(0.0, 1.0);
    }

    /// Orbit by a drag, in radians.
    pub fn orbit(&mut self, yaw: f32, pitch: f32) {
        if let Some((y, p)) = &mut self.first_person {
            *y += yaw;
            *p = (*p - pitch).clamp(-1.35, 1.2);
            return;
        }
        self.camera.yaw += yaw;
        self.camera.pitch = (self.camera.pitch + pitch).clamp(-0.05, 1.4);
    }

    pub fn zoom(&mut self, factor: f32) {
        self.camera.distance = (self.camera.distance * factor).clamp(1.2, 12.0);
    }

    /// Look from an angle around the character: 0 its front, a quarter turn its left side.
    pub fn view_from(&mut self, yaw: f32) {
        self.camera.yaw = yaw;
        self.camera.pitch = 0.12;
    }

    /// Advance the animation by `seconds` (0 to hold the pose) and draw.
    pub fn frame(&mut self, seconds: f32) -> Result<(), JsValue> {
        // A phone that was asleep does not owe the whole nap.
        let dt = seconds.clamp(0.0, 0.1);
        self.stepped = dt;
        self.time += dt;
        if let Some(c) = &mut self.character {
            let step = |p: &mut Playing| {
                p.at = (p.at + dt / length(&c.clips[p.clip])).fract();
                p.ground
            };
            let mut speed = step(&mut c.now);
            if let Some((p, w)) = &mut c.before {
                let old = step(p);
                *w -= dt / FADE;
                speed += (old - speed) * w.max(0.0);
            }
            c.before = c.before.filter(|b| b.1 > 0.0);
            if let Some(a) = &mut c.act {
                let whole = length(&c.clips[a.clip]);
                a.t += dt;
                if a.leaving {
                    a.grip -= dt / ACT_OUT;
                }
                if a.hold {
                    a.t = a.t.min(whole - ACT_OUT);
                }
                let own = along(&a.carry, a.t / whole) * speed + along(&a.travel, a.t / whole);
                speed += (own - speed) * a.weight(whole);
                if a.t >= whole || a.grip <= 0.0 {
                    c.act = None;
                }
            }
            // The floor passes under a character that stays put, so it never runs out.
            self.travelled = (self.travelled + speed * dt) % 100.0;
        }
        self.draw();
        Ok(())
    }
}

impl Viewer {
    /// Bring the meshes on the GPU up to date with what is worn, material by material.
    fn dress(&mut self) {
        let Some(w) = &self.wardrobe else { return };
        let mut wanted = w.by_material(&self.worn, self.first_person.is_some());
        // What covers the skin changes its mesh too, so that counts as part of its list.
        let covers = w.covers(&self.worn);
        for (material, parts) in &mut wanted {
            if material.starts_with("skin") {
                parts.push(usize::MAX - covers as usize);
                parts.push(usize::from(self.first_person.is_some()));
            }
        }
        for (material, key) in &wanted {
            if self.drawn.get(material) != Some(key) {
                let mesh = w.mesh(material, &self.worn, self.first_person.is_some());
                self.screen.renderer.upload_creature(material, &mesh, CreatureLook::default());
            }
        }
        self.drawn = wanted;
    }

    /// Strips laid on the floor every half metre, sliding back as the character travels.
    fn floor(&self) -> Vec<PropDraw> {
        const STEP: f32 = 0.5;
        const REACH: i32 = 12;
        let half = REACH as f32 * STEP;
        let slide = self.travelled % STEP;
        let strip = |size: Vec3, x: f32, z: f32| PropDraw {
            shape: PropShape::Cube,
            model: Mat4::from_scale_rotation_translation(size, Quat::IDENTITY, Vec3::new(x, 0.0, z)),
            color: [0.3, 0.3, 0.29],
        };
        (-REACH..=REACH)
            .flat_map(|i| {
                let d = i as f32 * STEP;
                [strip(Vec3::new(0.004, 0.001, half), d, 0.0), strip(Vec3::new(half, 0.001, 0.004), 0.0, d - slide)]
            })
            .collect()
    }

    fn draw(&mut self) {
        let mut camera = self.camera;
        let joints = self.character.as_ref().map(|c| {
            let pose = c.pose();
            // Closing in goes for the face, which is what one closes in to see.
            let near = ((3.8 - camera.distance) / 2.4).clamp(0.0, 1.0);
            let face = self.wardrobe.as_ref().map_or(1.6, |w| pose.world(&c.skel)[w.head].t.y + 0.05);
            camera.target.y += (face - camera.target.y) * near;
            // Rise with a jump, though less than the jump does, so it still reads as one; and keep the
            // middle of the body in view when it falls or leans away.
            if let (Some(root), Some(rest)) = (pose.local.first(), c.skel.bones.first()) {
                camera.target.y += 0.7 * (root.t.y - rest.rest.t.y).max(0.0);
            }
            if let Some(hips) = pose.world(&c.skel).get(1) {
                camera.target += Vec3::new(hips.t.x, 0.0, hips.t.z) * 0.8;
            }
            if let (Some((yaw, pitch)), Some(w)) = (self.first_person, &self.wardrobe) {
                let (eyes, glance) = self.sight.look(&pose.world(&c.skel), w, self.stepped);
                let pitch = (pitch + glance).clamp(-1.4, 1.3);
                let ahead = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
                camera = Camera { target: eyes + ahead, yaw: yaw + std::f32::consts::PI, pitch: -pitch, distance: 1.0, near: 0.04, ..camera };
            }
            pose.skin_matrices(&c.skel, &Mat4::IDENTITY)
        });
        camera.fov_y = field_of_view(self.screen.aspect(), self.first_person.is_some(), camera.fov_y);
        let scene = Scene {
            camera,
            lighting: &self.lighting,
            mode: RenderMode::Lit,
            creatures: joints.iter().flat_map(|j| self.drawn.keys().map(move |k| CreatureDraw { key: k, joints: j, eyes: &[] })).collect(),
            props: self.floor(),
            lines: None,
            time: self.time,
            show_ground: true,
            reach: 1.0,
            focus: self.camera.target,
        };
        self.screen.show(&scene);
    }
}
