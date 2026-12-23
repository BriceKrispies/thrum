//! An animal on a canvas: what the page says it is, and its place in the world. The meadow and the
//! yard both have one.
use thrum_beast::{Beast, Body, Coat, Mind, Mover, Shape};
use thrum_core::glam::Vec2;
use thrum_core::math::Xf;
use thrum_core::skeleton::Pose;
use thrum_core::{Mat4, Quat, Vec3};
use thrum_render::{CreatureLook, Renderer};
use thrum_stage::World;

/// The name of its mesh in the renderer.
pub const KEY: &str = "pet";

struct Animal {
    beast: Beast,
    shape: Shape,
    coat: Coat,
    body: Body,
    mover: Mover,
    pose: Option<Pose>,
    /// Seconds not yet shown, for looks in which things move in jerks.
    held: f32,
}

pub struct Pet {
    animal: Option<Animal>,
    pub mind: Mind,
}

fn read<'a, T: serde::Deserialize<'a>>(text: &'a str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|e| e.to_string())
}

impl Pet {
    pub fn new(at: Vec2, seed: u64) -> Pet {
        Pet { animal: None, mind: Mind::new(at, seed) }
    }

    pub fn body(&self) -> Option<&Body> {
        self.animal.as_ref().map(|a| &a.body)
    }

    /// Bring in an animal in place of the one there is, with its proportions and its coat.
    pub fn enter(&mut self, renderer: &mut Renderer, glb: &[u8], about: &str, shape: &str, coat: &str) -> Result<(), String> {
        let beast = Beast::read(glb, read(about)?)?;
        let (shape, coat): (Shape, Coat) = (read(shape)?, read(coat)?);
        let body = beast.body(&shape);
        self.animal = Some(Animal { beast, shape, coat, body, mover: Mover::default(), pose: None, held: 0.0 });
        self.mind.doing = None;
        self.dress(renderer);
        Ok(())
    }

    pub fn leave(&mut self, renderer: &mut Renderer) {
        if self.animal.take().is_some() {
            renderer.remove_creature(KEY);
        }
    }

    pub fn set_shape(&mut self, renderer: &mut Renderer, shape: &str) -> Result<(), String> {
        let shape: Shape = read(shape)?;
        if let Some(a) = self.animal.as_mut().filter(|a| a.shape != shape) {
            a.body = a.beast.body(&shape);
            a.shape = shape;
            a.mover.refit();
            a.pose = None;
            self.dress(renderer);
        }
        Ok(())
    }

    pub fn set_coat(&mut self, renderer: &mut Renderer, coat: &str) -> Result<(), String> {
        let coat = read(coat)?;
        if let Some(a) = &mut self.animal {
            a.coat = coat;
            self.dress(renderer);
        }
        Ok(())
    }

    pub fn set_nature(&mut self, nature: &str) -> Result<(), String> {
        self.mind.nature = read(nature)?;
        Ok(())
    }

    /// Do a move once. False if it has no such move.
    pub fn act(&mut self, name: &str) -> bool {
        let Some(a) = self.animal.as_ref().filter(|a| a.body.clips.contains_key(name)) else { return false };
        self.mind.act(&a.body, name);
        true
    }

    fn dress(&mut self, renderer: &mut Renderer) {
        if let Some(a) = &mut self.animal {
            a.beast.paint(&mut a.body, &a.coat);
            renderer.upload_creature(KEY, &a.body.mesh, CreatureLook::default());
        }
    }

    /// Move on by so many seconds: where it stands now, and its joints there. `hold` is how long each
    /// pose is kept.
    pub fn live(&mut self, world: &World, dt: f32, hold: f32) -> Option<(Xf, Vec<Mat4>)> {
        let a = self.animal.as_mut()?;
        self.mind.step(&a.body, world, dt);
        a.held += dt;
        if a.pose.is_none() || a.held >= hold {
            let doing = self.mind.doing.as_ref().map(|(m, t)| (m.as_str(), *t));
            a.pose = Some(a.mover.pose(&a.body, self.mind.speed, doing, a.held));
            a.held = 0.0;
        }
        let at = self.mind.at;
        let place = Xf::new(Vec3::new(at.x, world.ground(at), at.y), Quat::from_rotation_y(self.mind.yaw));
        let joints = a.pose.as_ref()?.skin_matrices(&a.body.skel, &place.to_mat4());
        Some((place, joints))
    }
}
