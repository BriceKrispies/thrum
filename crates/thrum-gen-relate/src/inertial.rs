//! Inertialization (docs/motion-relationships.md section 5.5): the single pure function that turns
//! the difference between what a body was doing and what a new source says into offsets that decay
//! without crossing zero. A bridge carries no offsets; the stage calls [`inertialize`] at a switch
//! and the continuity analysis calls it over the opening window, so the two cannot disagree.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_perform::ControlSnapshot;

/// Offsets smaller than this are no offset.
const EPS: f32 = 1e-6;
/// The decay rate of one channel is at most this many times the base rate.
const W_CAP: f32 = 8.0;
/// Share of the reach slack the root offset may use.
const ROOT_SHARE: f32 = 0.8;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InertialContext {
    /// The relationship's `timing.settle_s`, else the graph's `inertial_settle_s`.
    pub settle_s: f32,
    /// Effector channels owned by a plant or a step in the new source: no offset.
    pub owned: BTreeSet<String>,
    /// The channel limits of the limit policy.
    pub limits: BTreeMap<String, [f32; 2]>,
    /// How far the root may move before a planted support leaves its reach shell, in metres.
    pub root_slack_m: f32,
    /// Half the body length in metres (bounds the heading offset).
    pub half_body_m: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelOffset {
    /// Offset at the switch.
    pub x0: f32,
    /// Offset rate at the switch.
    pub v0: f32,
    /// Decay rate, 1/s.
    pub w: f32,
}

impl ChannelOffset {
    pub fn at(&self, t: f32) -> f32 {
        let t = t.max(0.0);
        (self.x0 + (self.v0 + self.w * self.x0) * t) * (-self.w * t).exp()
    }
    pub fn rate_at(&self, t: f32) -> f32 {
        let t = t.max(0.0);
        let c = self.v0 + self.w * self.x0;
        (c - self.w * (self.x0 + c * t)) * (-self.w * t).exp()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootOffset {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub heading_deg: f32,
    pub heading_rate: f32,
    pub w: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inertial {
    pub channels: BTreeMap<String, ChannelOffset>,
    pub root: RootOffset,
    /// What was limited: `rate_limited:<channel>`, `root_bounded`, `limited:<channel>`.
    pub dropped: Vec<String>,
}

impl Inertial {
    /// Every channel's offset `t` seconds after the switch.
    pub fn at(&self, t: f32) -> BTreeMap<String, f32> {
        self.channels.iter().map(|(k, o)| (k.clone(), o.at(t))).collect()
    }

    /// The root's offset `t` seconds after the switch.
    pub fn root_at(&self, t: f32) -> RootOffset {
        let t = t.max(0.0);
        let w = self.root.w;
        let f = |x0: f32, v0: f32| (x0 + (v0 + w * x0) * t) * (-w * t).exp();
        let g = |x0: f32, v0: f32| {
            let c = v0 + w * x0;
            (c - w * (x0 + c * t)) * (-w * t).exp()
        };
        let r = &self.root;
        RootOffset {
            position: [f(r.position[0], r.velocity[0]), f(r.position[1], r.velocity[1]), f(r.position[2], r.velocity[2])],
            velocity: [g(r.position[0], r.velocity[0]), g(r.position[1], r.velocity[1]), g(r.position[2], r.velocity[2])],
            heading_deg: f(r.heading_deg, r.heading_rate),
            heading_rate: g(r.heading_deg, r.heading_rate),
            w,
        }
    }
}

/// The decay rate and starting rate of one offset that must not cross zero: when `x0` and `v0`
/// oppose, the rate rises to `-v0 / x0` (so `v0 + w x0 = 0` at worst) and is capped at `8 w`,
/// beyond which `v0` is reduced. Returns `(w_channel, v0, rate_limited)`.
fn decay(x0: f32, v0: f32, w: f32) -> (f32, f32, bool) {
    if x0 * v0 < 0.0 {
        let need = -v0 / x0;
        if need > W_CAP * w {
            return (W_CAP * w, -W_CAP * w * x0, true);
        }
        return (w.max(need), v0, false);
    }
    (w, v0, false)
}

/// The rate of an output from its last three samples, `(3 y_t - 4 y_{t-dt} + y_{t-2dt}) / (2 dt)`.
fn fit(y: [f32; 3], dt: f32) -> f32 {
    (3.0 * y[2] - 4.0 * y[1] + y[0]) / (2.0 * dt.max(1e-6))
}

/// The offsets that carry `prev` (the three most recent outputs of the body, at `t - 2 dt`,
/// `t - dt` and `t`) into `new` (the new source at `t`, with its rates).
pub fn inertialize(prev: &[ControlSnapshot; 3], dt: f32, new: &ControlSnapshot, ctx: &InertialContext) -> Inertial {
    let w = (100.0f32).ln() / ctx.settle_s.max(1e-3);
    let mut out = Inertial::default();
    for (name, &now) in &new.channels {
        if ctx.owned.contains(name) {
            continue;
        }
        let ys = [&prev[0], &prev[1], &prev[2]].map(|p| p.channels.get(name).copied());
        let [Some(a), Some(b), Some(c)] = ys else { continue };
        let mut x0 = c - now;
        let r = fit([a, b, c], dt);
        let mut v0 = r - new.rates.get(name).copied().unwrap_or(0.0);
        if let Some([lo, hi]) = ctx.limits.get(name) {
            let limited = (now + x0).clamp(*lo, *hi);
            if (limited - (now + x0)).abs() > EPS {
                out.dropped.push(format!("limited:{name}"));
            }
            x0 = limited - now;
        }
        if x0.abs() < EPS {
            continue;
        }
        let (wc, v, limited) = decay(x0, v0, w);
        v0 = v;
        if limited {
            out.dropped.push(format!("rate_limited:{name}"));
        }
        out.channels.insert(name.clone(), ChannelOffset { x0, v0, w: wc });
    }

    // The root: position and heading, bounded by the reach slack.
    let pos = |p: &ControlSnapshot, i: usize| p.root.position[i];
    let mut off = [0.0f32; 3];
    let mut vel = [0.0f32; 3];
    for i in 0..3 {
        off[i] = pos(&prev[2], i) - new.root.position[i];
        let r = fit([pos(&prev[0], i), pos(&prev[1], i), pos(&prev[2], i)], dt);
        vel[i] = r - new.root_rate.velocity[i];
    }
    let len = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
    let bound = ROOT_SHARE * ctx.root_slack_m.max(0.0);
    if len > bound && len > EPS {
        let k = bound / len;
        for o in &mut off {
            *o *= k;
        }
        out.dropped.push("root_bounded".into());
    }
    // One decay rate for the three axes: the largest any axis needs.
    let mut wr = w;
    for i in 0..3 {
        let (wc, v, limited) = decay(off[i], vel[i], w);
        wr = wr.max(wc);
        vel[i] = v;
        if limited {
            out.dropped.push("rate_limited:root".into());
        }
    }
    let mut dh = prev[2].root.heading_deg - new.root.heading_deg;
    let hr = fit([prev[0].root.heading_deg, prev[1].root.heading_deg, prev[2].root.heading_deg], dt) - new.root_rate.yaw_rate_deg;
    let hbound = (ROOT_SHARE * ctx.root_slack_m.max(0.0) / ctx.half_body_m.max(1e-3)).to_degrees();
    if ctx.root_slack_m > 0.0 && dh.abs() > hbound {
        dh = hbound * dh.signum();
        out.dropped.push("root_bounded".into());
    }
    let (wh, hr, limited) = decay(dh, hr, w);
    if limited {
        out.dropped.push("rate_limited:heading".into());
    }
    wr = wr.max(wh);
    out.root = RootOffset { position: off, velocity: vel, heading_deg: dh, heading_rate: hr, w: wr };
    out
}
