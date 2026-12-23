//! Seeing from inside a character.
use crate::wardrobe::Wardrobe;
use thrum_core::math::Xf;
use thrum_core::Vec3;

pub struct FirstPerson {
    /// Where the view is from: 0 the eyes, 1 the chest, among the arms.
    pub from: f32,
    /// The place in the character's own frame, following a little behind so that jolts do not jar.
    eyes: Option<Vec3>,
    /// The view's own tilt towards the hands.
    glance: f32,
}

impl Default for FirstPerson {
    fn default() -> Self {
        FirstPerson { from: 1.0, eyes: None, glance: -0.35 }
    }
}

impl FirstPerson {
    /// Start afresh, as when stepping into someone else.
    pub fn reset(&mut self) {
        self.eyes = None;
    }

    /// Where the view is from, in the character's frame, and how far it tilts of itself. `world` is
    /// the pose in that frame.
    pub fn look(&mut self, world: &[Xf], w: &Wardrobe, dt: f32) -> (Vec3, f32) {
        // Between the eyes and a place in the chest, from where the arms come in at the sides.
        let chest = world[w.chest].t + Vec3::new(0.0, 0.1, 0.02);
        let at = world[w.head].point(w.eyes).lerp(chest, self.from);
        let eyes = self.eyes.map_or(at, |e| e + (at - e) * (1.0 - (-dt / 0.05).exp()));
        self.eyes = Some(eyes);
        // Glance towards the hands, unhurried: tilt so that the higher one sits low in the picture,
        // unless they hang too far down to be worth it.
        let up = (w.hands.iter()).map(|h| world[*h].t - eyes).filter(|d| d.z > 0.02).map(|d| d.y.atan2(d.z)).fold(f32::MIN, f32::max);
        let want = if up < -1.4 { -0.35 } else { (up + 0.54).clamp(-0.75, -0.15) } * self.from - 0.2 * (1.0 - self.from);
        self.glance += (want - self.glance) * (1.0 - (-dt / 0.5).exp());
        (eyes, self.glance)
    }
}

/// The vertical field of view for a screen of this shape. On a tall one the width is the tight side.
pub fn field_of_view(aspect: f32, inside: bool, usual: f32) -> f32 {
    if inside {
        // Wide, by the tighter side of the screen, as eyes are.
        let half = 0.62f32.tan();
        2.0 * if aspect < 1.0 { (half / aspect).atan().min(0.873) } else { 0.62 }
    } else if aspect < 0.7 {
        2.0 * ((0.5 * usual).tan() * 0.7 / aspect).atan()
    } else {
        usual
    }
}
