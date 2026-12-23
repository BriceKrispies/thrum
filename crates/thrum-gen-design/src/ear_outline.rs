//! The outline of a pendant ear along its length, shared by the anatomy (which sizes the ear's
//! bones and the loft's sections from it) and the mesh (which samples it at every station of the
//! sweep, so the lobe's outline is the designed curve and not a polygon through the loft's few
//! control points).

/// The teardrop outline of a pendant ear: root width, where it is widest, its taper toward the tip
/// and how pointed the tip is (widths over the widest width, positions as fractions of the length).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Teardrop {
    pub root: f32,
    pub widest: f32,
    pub taper: f32,
    pub tip: f32,
}

/// The construction's own teardrop ([`pendant_width`]), used when the face vocabulary sets none of
/// its values.
pub const TEARDROP: Teardrop = Teardrop { root: 0.34, widest: 0.58, taper: 0.741_619_9, tip: 0.0 };

impl Teardrop {
    /// Width over the widest at `u` (0 root .. 1 tip).
    pub fn width(&self, u: f32) -> f32 {
        if *self == TEARDROP {
            return pendant_width(u);
        }
        let u = u.clamp(0.0, 1.0);
        let widest = self.widest.clamp(0.1, 0.95);
        if u <= widest {
            self.root + (1.0 - self.root) * (0.5 * std::f32::consts::PI * u / widest).sin().powf(1.2)
        } else {
            let k = (u - widest) / (1.0 - widest);
            // `taper` is the width at k = 0.75. The outline closes to the tip as a superellipse
            // through it, so the end is round however full the lobe (a lens or a broad oval, never
            // a flat cut); a pointed tip narrows the last part further.
            let n = superellipse_through(0.75, self.taper);
            (1.0 - k.clamp(0.0, 1.0).powf(n)).max(0.0).powf(1.0 / n) * (1.0 - self.tip * k * k)
        }
    }

    /// The outline as the four numbers a loft part carries (`Part::profile[3..7]`).
    pub fn to_array(&self) -> [f32; 4] {
        [self.root, self.widest, self.taper, self.tip]
    }

    /// The outline from a loft part's numbers, when all four are there and finite.
    pub fn from_slice(v: &[f32]) -> Option<Teardrop> {
        match v {
            [root, widest, taper, tip, ..] if [root, widest, taper, tip].iter().all(|x| x.is_finite()) => {
                Some(Teardrop { root: *root, widest: *widest, taper: *taper, tip: *tip })
            }
            _ => None,
        }
    }
}

/// The exponent `n` of the quarter superellipse `(1 - k^n)^(1/n)` that passes through `(k, w)`.
pub fn superellipse_through(k: f32, w: f32) -> f32 {
    let at = |n: f32| (1.0 - k.powf(n)).max(0.0).powf(1.0 / n);
    let (mut lo, mut hi) = (0.6f32, 12.0f32);
    let w = w.clamp(at(lo), at(hi));
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if at(mid) < w {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// The construction's own teardrop along the ear's length `u` (0 at the root fold, 1 at the tip):
/// a narrow fold, widest at about two thirds, closing round at the tip.
pub fn pendant_width(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    const WIDEST: f32 = 0.58;
    if u <= WIDEST {
        0.34 + 0.66 * (0.5 * std::f32::consts::PI * u / WIDEST).sin().powf(1.2)
    } else {
        let k = (u - WIDEST) / (1.0 - WIDEST);
        (1.0 - 0.8 * k * k).max(0.0).sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_teardrop_passes_through_its_taper_and_closes_round_at_the_tip() {
        for taper in [0.5, 0.66, 0.85] {
            let t = Teardrop { root: 0.3, widest: 0.62, taper, tip: 0.0 };
            let at = |k: f32| t.width(0.62 + k * (1.0 - 0.62));
            assert!((at(0.75) - taper).abs() < 1e-3, "taper {taper}: {}", at(0.75));
            assert!(at(1.0) < 1e-3, "the outline closes at the tip: {}", at(1.0));
            // Round, not cut: the outline still narrows steadily in the last tenth.
            assert!(at(0.9) > at(0.97) && at(0.97) > at(1.0));
            assert!((t.width(0.62) - 1.0).abs() < 1e-4);
            assert_eq!(Teardrop::from_slice(&t.to_array()), Some(t));
        }
    }
}
