//! A stopwatch for build reports. `std`'s stops the program in a browser, where there is no such
//! clock; there everything reports as taking no time. Nothing that is simulated may depend on it.
#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant;

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Copy, Debug)]
pub struct Instant;

#[cfg(target_arch = "wasm32")]
impl Instant {
    #[allow(clippy::new_without_default)]
    pub fn now() -> Instant {
        Instant
    }
    pub fn elapsed(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
}
