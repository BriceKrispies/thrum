//! The stance drop and the stride fit (docs/locomotion.md section 5): the reference body is
//! lowered so every support has working room at rest, and the stride is shortened in one step
//! when a stance sweep would not fit within reach from the lowered attachments.

use crate::footfall::reach_use;
use crate::pattern::GaitSpec;

/// The rest ratio (attachment-to-rest-contact over `reach_max`) the drop aims for.
pub const REST_RATIO_TARGET: f32 = 0.90;
/// Default `gait.drop_max`: the largest drop, as a share of the mean attachment height.
pub const DEFAULT_DROP_MAX: f32 = 0.12;
/// Share of `reach_max` a stance may use at touch-down and lift-off when the stride is fitted;
/// below the reach bound so the body tracks keep some room.
pub const FIT_REACH: f32 = 0.95;
/// The stride is never fitted below this share of the pattern's stride.
pub const MIN_STRIDE_FIT: f32 = 0.3;

/// The chosen drop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Drop {
    /// Metres.
    pub drop: f32,
    /// Mean attachment height over the rest contacts, metres.
    pub mean_height: f32,
    /// The cap, metres.
    pub max: f32,
}

fn offsets(s: &crate::pattern::SupInfo, drop: f32) -> (f32, f32, f32) {
    (s.rest[0] - s.attach[0], s.attach[1] - drop - s.rest[1], s.rest[2] - s.attach[2])
}

/// Choose the drop: the smallest `d >= 0` that brings every support's rest ratio to at most
/// [`REST_RATIO_TARGET`], capped at `drop_max_share` of the mean attachment height. Each
/// support's rest ratio and reach bound are set for the lowered attachments.
pub(crate) fn stance_drop(spec: &mut GaitSpec, drop_max_share: f32) -> Drop {
    let sup = &spec.topo.supports;
    let n = sup.len().max(1) as f32;
    let mean_height = (sup.iter().map(|s| s.attach[1] - s.rest[1]).sum::<f32>() / n).max(0.0);
    let max = drop_max_share.max(0.0) * mean_height;
    let mut need = 0.0f32;
    for s in sup {
        let (dx, v, dz) = offsets(s, 0.0);
        let room = (REST_RATIO_TARGET * s.reach_max).powi(2) - dx * dx - dz * dz;
        let d = if room > 0.0 { v - room.sqrt() } else { v };
        need = need.max(d);
    }
    let drop = if need > 0.0 { need.min(max) } else { 0.0 };
    for s in spec.topo.supports.iter_mut() {
        if drop > 0.0 {
            let (dx, v, dz) = offsets(s, drop);
            s.rest_ratio = (dx * dx + v * v + dz * dz).sqrt() / s.reach_max.max(1e-9);
            s.reach_use = reach_use(s.rest_ratio);
        }
    }
    Drop { drop, mean_height, max }
}

/// The longest stance sweep (touch-down to lift-off, along the direction of travel) every
/// support can make on flat ground with its contact within [`FIT_REACH`] of `reach_max` from the
/// lowered attachment at both ends.
pub(crate) fn available_sweep(spec: &GaitSpec, drop: f32) -> f32 {
    spec.topo
        .supports
        .iter()
        .map(|s| {
            let (dx, v, dz) = offsets(s, drop);
            let q = (FIT_REACH * s.reach_max).powi(2) - dx * dx - v * v;
            if q > 0.0 {
                2.0 * (q.sqrt() - dz.abs()).max(0.0)
            } else {
                0.0
            }
        })
        .fold(f32::INFINITY, f32::min)
}

/// The sweep the gait needs up to the cruise Froude number: the largest `stride * duty`.
pub(crate) fn needed_sweep(spec: &GaitSpec, fr_cruise: f32) -> f32 {
    (0..=32).map(|k| fr_cruise.max(0.0) * k as f32 / 32.0).map(|fr| spec.stride(fr) * spec.duty(fr)).fold(0.0f32, f32::max)
}

/// Fit the stride in one step: the factor `min(1, available / needed)` (not below
/// [`MIN_STRIDE_FIT`]) scales every stride of the gait.
pub(crate) fn fit_stride(spec: &mut GaitSpec, drop: f32, fr_cruise: f32) -> f32 {
    let needed = needed_sweep(spec, fr_cruise);
    let available = available_sweep(spec, drop);
    let fit = if needed <= available || needed <= 0.0 { 1.0 } else { (available / needed).max(MIN_STRIDE_FIT) };
    if fit < 1.0 {
        spec.stride_mult *= fit;
    }
    fit
}
