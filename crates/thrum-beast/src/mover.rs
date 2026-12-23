//! Plays an animal's clips: by how fast it goes, or a move it does once.
use crate::clip::{length, mix, sample};
use crate::Body;
use thrum_core::skeleton::Pose;

/// Seconds one clip takes to fade into the next.
const FADE: f32 = 0.2;

#[derive(Default)]
pub struct Mover {
    now: String,
    t: f32,
    from: Option<(Pose, f32)>,
    pose: Option<Pose>,
}

impl Mover {
    /// Start over, as when the body has changed under it. It keeps its place in the clip.
    pub fn refit(&mut self) {
        (self.from, self.pose) = (None, None);
    }

    /// The pose at a speed over the ground, or of a `move` so many seconds in.
    pub fn pose(&mut self, body: &Body, speed: f32, once: Option<(&str, f32)>, dt: f32) -> Pose {
        let rest = if speed < 0.12 { "stand" } else { ["walk", "run"][usize::from(speed > body.walk + (body.run - body.walk) * 0.35)] };
        let known = once.filter(|(m, _)| body.clips.contains_key(*m));
        let name = known.map_or(rest, |(m, _)| m);
        if self.now != name {
            // A walk goes over into a run at the same place in the stride.
            let keep = [self.now.as_str(), name].iter().all(|m| matches!(*m, "walk" | "run"));
            let place = if keep { self.t / length(&body.clips[&self.now]) } else { 0.0 };
            self.from = self.pose.take().map(|p| (p, 1.0));
            (self.now, self.t) = (name.to_string(), place * length(&body.clips[name]));
        }
        let clip = &body.clips[name];
        let whole = length(clip);
        self.t = match known {
            Some((_, t)) => t.min(whole),
            None => {
                let rate = match name {
                    "walk" => speed / body.walk,
                    "run" => speed / body.run,
                    _ => 1.0,
                };
                (self.t + dt * rate.clamp(0.3, 2.6)) % whole
            }
        };
        let mut pose = sample(clip, self.t / whole);
        if let Some((p, w)) = &mut self.from {
            *w -= dt / FADE;
            if *w > 0.0 {
                pose = mix(&pose, p, *w * *w * (3.0 - 2.0 * *w));
            } else {
                self.from = None;
            }
        }
        self.pose = Some(pose.clone());
        pose
    }
}

/// Seconds a move takes.
impl Body {
    pub fn seconds(&self, name: &str) -> f32 {
        self.clips.get(name).map_or(0.0, length)
    }
}
