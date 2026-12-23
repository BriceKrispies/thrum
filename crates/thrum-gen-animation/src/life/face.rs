//! State to face: continuous mappings from the internal state to the face controls a creature
//! has. Each mapping is an offset from the face at the reference state (the bind face), so a
//! creature in the reference state shows its bind face. A creature without a control simply
//! skips that mapping.

use super::state::{State, REFERENCE};

/// Face control targets as fractions of each control's joint range (lids `-1` wide open to
/// `+1` closed; brows positive lowers, inner positive raises the inner end; jaw `0..1` open) and
/// ear angles in degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Face {
    pub lid_up: f32,
    pub lid_lo: f32,
    pub brow_lower: f32,
    pub brow_inner: f32,
    /// Mean jaw opening and the amplitude of panting on top of it.
    pub jaw: f32,
    pub pant: f32,
    /// Ears forward (positive) or back, and swung outward, in degrees.
    pub ear_fwd: f32,
    pub ear_out: f32,
}

impl Face {
    pub fn scaled(self, w: f32) -> Face {
        Face {
            lid_up: self.lid_up * w,
            lid_lo: self.lid_lo * w,
            brow_lower: self.brow_lower * w,
            brow_inner: self.brow_inner * w,
            jaw: self.jaw * w,
            pant: self.pant * w,
            ear_fwd: self.ear_fwd * w,
            ear_out: self.ear_out * w,
        }
    }
}

/// The face a state produces, with `effort` the body effort `0..1`.
///
/// * Upper lid: arousal lifts it (sympathetic tone widens the eye), fatigue lets it droop,
///   interest opens it a little more.
/// * Lower lid: contentment raises it (the soft, relaxed eye), arousal lowers it, fatigue
///   raises it slightly.
/// * Brows: interest and arousal lift them; displeasure while aroused knits them down.
/// * Inner brow ends: displeasure without arousal (worry, weariness) and fatigue raise them.
/// * Ears: arousal and interest prick them forward, displeasure lays them back, fatigue lets
///   them sag outward. (Turning toward the attended direction is the attention layer's.)
/// * Jaw: hard effort opens the mouth to breathe and pant; fatigue slackens it.
pub(crate) fn from_state(s: State, effort: f32) -> Face {
    let r = REFERENCE;
    let da = s.arousal - r.arousal;
    let interest = (s.curiosity - r.curiosity).max(0.0);
    let displeasure = (r.comfort - s.comfort).max(0.0);
    let content = (s.comfort - r.comfort).max(0.0);
    let jaw = 0.35 * (effort - 0.45).max(0.0) * (0.6 + s.arousal) + 0.06 * s.fatigue;
    Face {
        lid_up: -0.9 * da + 0.75 * s.fatigue - 0.25 * interest,
        lid_lo: 0.5 * content - 0.4 * da + 0.2 * s.fatigue,
        brow_lower: 1.2 * displeasure * s.arousal - 0.8 * interest - 0.5 * da,
        brow_inner: 0.9 * displeasure * (1.0 - s.arousal) + 0.5 * s.fatigue,
        jaw,
        pant: 0.3 * jaw,
        ear_fwd: 25.0 * da + 15.0 * (s.curiosity - r.curiosity) - 20.0 * displeasure,
        ear_out: 12.0 * s.fatigue,
    }
}
