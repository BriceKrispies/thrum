//! Debounce for the timeline scrubber: dragging the slider must not rewind the creature on every
//! frame, only once the value has stopped moving (or when the drag is released).

/// Frames the slider value must stay unchanged before the scrub is applied.
pub const STABLE_FRAMES: u32 = 6;

#[derive(Clone, Debug)]
pub struct ScrubDebounce {
    needed: u32,
    value: Option<u64>,
    stable: u32,
    fired: bool,
}

impl ScrubDebounce {
    pub fn new(needed: u32) -> ScrubDebounce {
        ScrubDebounce { needed, value: None, stable: 0, fired: false }
    }

    /// Call once per frame with the slider's current value. Returns `Some(value)` exactly once, on
    /// the frame the value has been unchanged for `needed` frames since it last changed.
    pub fn frame(&mut self, value: u64) -> Option<u64> {
        if self.value != Some(value) {
            self.value = Some(value);
            self.stable = 0;
            self.fired = false;
            return None;
        }
        self.stable += 1;
        if !self.fired && self.stable >= self.needed {
            self.fired = true;
            return Some(value);
        }
        None
    }

    /// The drag ended: apply the value now unless it already was.
    pub fn release(&mut self, value: u64) -> Option<u64> {
        self.value = Some(value);
        self.stable = 0;
        if self.fired {
            return None;
        }
        self.fired = true;
        Some(value)
    }
}

impl Default for ScrubDebounce {
    fn default() -> Self {
        ScrubDebounce::new(STABLE_FRAMES)
    }
}
