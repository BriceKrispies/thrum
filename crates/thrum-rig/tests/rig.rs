//! Rig integrity. Only the creature-free check lives here: thrum-rig has no `serde_json`
//! dev-dependency, so the shipped creature cannot be loaded from this crate's tests.
use proptest::prelude::*;
use thrum_core::glam::EulerRot;
use thrum_core::{Quat, Vec3};
use thrum_rig::swing_twist;

fn max_abs(q: Quat) -> f32 {
    q.x.abs().max(q.y.abs()).max(q.z.abs()).max(q.w.abs())
}

fn angle_error(a: Quat, b: Quat) -> f32 {
    max_abs(a - b).min(max_abs(a + b))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn swing_twist_recomposes_to_the_original(angles in prop::array::uniform3(-3.1f32..3.1)) {
        let q = Quat::from_euler(EulerRot::XYZ, angles[0], angles[1], angles[2]).normalize();
        let (swing, twist) = swing_twist(q, Vec3::Y);
        let recomposed = (swing * twist).normalize();
        prop_assert!(angle_error(recomposed, q) < 1e-4, "swing * twist = {recomposed:?}, expected {q:?}");
    }
}
