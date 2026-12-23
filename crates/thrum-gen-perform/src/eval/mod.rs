//! Sampling: control state from layers and style, then the pose solve with constraints,
//! followers and contacts.

pub(crate) mod constraints;
pub(crate) mod contacts;
pub(crate) mod layers;
pub(crate) mod solve;
pub(crate) mod style;

/// What takes part in one evaluation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EvalCtx {
    /// Constraints whose world-event rank is larger take no part.
    pub max_rank: u32,
    /// A constraint left out (the plant whose unconstrained position is wanted).
    pub exclude: Option<usize>,
    pub followers: bool,
    pub contacts: bool,
    /// Past the end: spans that reach the end stay as they were at the end.
    pub extrapolate: bool,
    /// Add the tabulated self-collision correction (docs/motion-evaluation.md section 6.7).
    pub collide: bool,
}

impl EvalCtx {
    pub fn full(rank: u32) -> EvalCtx {
        EvalCtx { max_rank: rank, exclude: None, followers: true, contacts: true, extrapolate: false, collide: true }
    }
    pub fn kinematic(rank: u32) -> EvalCtx {
        EvalCtx { max_rank: rank, exclude: None, followers: false, contacts: false, extrapolate: false, collide: true }
    }

    /// The time a window is read at: `t`, or the window's end when extrapolating past the end
    /// of the performance and the window reaches it.
    pub fn clamp(&self, w: &crate::util::Window, t: f32, total: f32) -> f32 {
        if self.extrapolate && t > total && w.to >= total - 1e-4 {
            t.min(w.to)
        } else {
            t
        }
    }
}
