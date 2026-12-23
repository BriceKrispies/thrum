//! The control state at a time: sources combined within each layer as weighted deviations
//! from neutral (cross-faded in overlapping blend windows), layers combined by mode, mask and
//! weight, absolute root channels by ownership, then the additive style attitudes, drivers
//! and attitude expansion (docs/motion-ir.md section 5, docs/motion-evaluation.md section 5).

use crate::compile::time::{StyleAt, AMPLITUDE, AMPLITUDE_SECONDARY, OVERLAP};
use crate::compiled::{CompiledPerformance, LegacySlot, SourceBody};
use crate::eval::style::{additive_attitudes, drivers, expand};
use crate::eval::EvalCtx;
use crate::mask::ChannelMask;
use crate::types::{BoneId, Contribution, ControlFrame, FollowerSample, Origin};
use crate::util::quat;
use thrum_gen_core::{AnimationRequest, JointKind};
use thrum_gen_motion::{LayerMode, MotionLevel};
use thrum_gen_rig::decompose_swing_twist;

/// Collects what happened to one channel, for `explain`.
pub(crate) struct Trace {
    pub channel: u32,
    pub entries: Vec<Contribution>,
}

impl Trace {
    #[allow(clippy::too_many_arguments)]
    pub fn push(&mut self, layer: &str, source: &str, origin: Option<Origin>, kind: &str, value: f32, weight: f32, note: String) {
        self.entries.push(Contribution { layer: layer.to_string(), source: source.to_string(), origin, kind: kind.to_string(), value, weight, note });
    }
}

/// Scratch buffers of one evaluation, kept per thread so a warm evaluation reuses them.
#[derive(Default)]
struct Scratch {
    dev: Vec<f32>,
    count: Vec<u32>,
    single: Vec<f32>,
    wsum: Vec<f32>,
    values: Vec<f32>,
    weights: Vec<(f32, bool)>,
    written: Vec<u32>,
    drivers: Vec<f32>,
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

fn reset<T: Copy>(v: &mut Vec<T>, n: usize, x: T) {
    v.clear();
    v.resize(n, x);
}

fn amplitude(level: MotionLevel, style: &StyleAt, exempt: u32) -> f32 {
    style.get(if level == MotionLevel::Primary { AMPLITUDE } else { AMPLITUDE_SECONDARY }, exempt)
}

/// Absolute values of a source's channels at `t` (aligned with `CSource::channels`).
fn source_values(cp: &CompiledPerformance, src: &crate::compiled::CSource, t: f32, style: &StyleAt, level: MotionLevel, out: &mut Vec<f32>) {
    out.clear();
    match &src.body {
        SourceBody::Tracks(tracks) => out.extend(tracks.iter().map(|tr| tr.sample(t))),
        SourceBody::Cycle(cy) => {
            out.resize(src.channels.len(), 0.0);
            cy.eval(t, style, out);
            let supp = cy.suppression(t);
            let a = amplitude(level, style, cy.exempt);
            for (i, &c) in src.channels.iter().enumerate() {
                let n = cp.table.neutral[c as usize];
                let mut d = out[i];
                if supp != 1.0 {
                    d *= supp;
                }
                if a != 1.0 && cp.amplitude_on[c as usize] {
                    d *= a;
                }
                out[i] = n + d;
            }
        }
        SourceBody::Legacy(lg) => {
            let req =
                AnimationRequest { animation: lg.animation.clone(), time: t - src.window.from, emotion: lg.emotion.clone(), ..AnimationRequest::default() };
            let pose = thrum_gen_animation::evaluate(&cp.rig, &cp.graph, &lg.params, &req).ok();
            let l = cp.art.reference_length.max(1e-6);
            let a = amplitude(level, style, 0);
            for (i, &(b, slot)) in lg.slots.iter().enumerate() {
                let c = src.channels[i] as usize;
                let n = cp.table.neutral[c];
                let Some(p) = &pose else {
                    out.push(n);
                    continue;
                };
                let bone = &cp.rig.bones[b];
                let rel = (quat(bone.bind_local.rotation).inverse() * quat(p.locals[b].rotation)).normalize();
                let v = match slot {
                    LegacySlot::SwingX | LegacySlot::SwingZ | LegacySlot::Twist => {
                        let d = decompose_swing_twist(rel.to_array());
                        match slot {
                            LegacySlot::SwingX => d[0],
                            LegacySlot::SwingZ => d[1],
                            _ => d[2],
                        }
                    }
                    LegacySlot::Rx => {
                        let r = if rel.w < 0.0 { -rel } else { rel };
                        (2.0 * r.x.atan2(r.w)).to_degrees()
                    }
                    LegacySlot::T(axis) => (p.locals[b].translation[axis] - bone.bind_local.translation[axis]) / l,
                };
                let v = if bone.joint.kind == JointKind::Fixed && !matches!(slot, LegacySlot::T(_)) { n } else { v };
                out.push(if a != 1.0 && cp.amplitude_on[c] { n * (1.0 - a) + v * a } else { v });
            }
        }
    }
}

/// The control frame at `t`.
pub(crate) fn control_frame(cp: &CompiledPerformance, t: f32, trace: Option<&mut Trace>, ctx: &EvalCtx) -> ControlFrame {
    let mut out = ControlFrame::default();
    control_frame_into(&mut out, cp, t, trace, ctx, None);
    out
}

/// The control frame at `t` written into `out`, reusing its buffers. With a mask, only the
/// sources that write a masked channel are evaluated, channels outside the mask are left at
/// neutral, and goals and followers are computed only when the mask asks for them.
pub(crate) fn control_frame_into(
    out: &mut ControlFrame,
    cp: &CompiledPerformance,
    t: f32,
    trace: Option<&mut Trace>,
    ctx: &EvalCtx,
    mask: Option<&ChannelMask>,
) {
    let mask = mask.filter(|m| !(m.is_all() && m.goals()));
    SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut s) => fill(out, cp, t, trace, ctx, mask, &mut s),
        Err(_) => fill(out, cp, t, trace, ctx, mask, &mut Scratch::default()),
    })
}

fn fill(out: &mut ControlFrame, cp: &CompiledPerformance, t: f32, mut trace: Option<&mut Trace>, ctx: &EvalCtx, mask: Option<&ChannelMask>, s: &mut Scratch) {
    let n = cp.table.len();
    let mask = mask.filter(|m| m.len() == n);
    let wanted = |src: &crate::compiled::CSource| mask.is_none_or(|m| src.channels.iter().any(|&c| m.bit(c)));
    let style = cp.style.at(t);
    let state = &mut out.values;
    state.clear();
    state.extend_from_slice(&cp.table.neutral);
    reset(&mut s.dev, n, 0.0);
    reset(&mut s.count, n, 0);
    reset(&mut s.single, n, 0.0);
    reset(&mut s.wsum, n, 0.0);
    for layer in &cp.layers {
        // Authored sources at the layer's weight, then the sources a plan generated at full
        // weight (plan tracks are exempt from layer weights).
        for generated in [false, true] {
            if generated && !layer.sources.iter().any(|s| s.generated) {
                continue;
            }
            let w_layer = if generated { 1.0 } else { layer.weight_at(t) };
            // Blend-window sums per channel.
            let mut weights = std::mem::take(&mut s.weights);
            weights.clear();
            weights.extend(layer.sources.iter().map(|src| {
                if src.generated == generated && wanted(src) {
                    (src.window.weight(ctx.clamp(&src.window, t, cp.duration)), src.window.in_blend(t))
                } else {
                    (0.0, false)
                }
            }));
            let mut any = false;
            for (src, &(w, blend)) in layer.sources.iter().zip(&weights) {
                if w > 0.0 {
                    any = true;
                    if blend {
                        for &c in &src.channels {
                            s.wsum[c as usize] += w;
                        }
                    }
                }
            }
            if !any {
                s.weights = weights;
                continue;
            }
            let mut written = std::mem::take(&mut s.written);
            written.clear();
            for (src, &(w, blend)) in layer.sources.iter().zip(&weights) {
                if w <= 0.0 {
                    continue;
                }
                let mut vals = std::mem::take(&mut s.values);
                source_values(cp, src, t, &style, layer.level, &mut vals);
                for (i, &c) in src.channels.iter().enumerate() {
                    let ci = c as usize;
                    let nv = cp.table.neutral[ci];
                    let wsum = s.wsum[ci];
                    let wc = if blend && wsum > 1.0 { w / wsum } else { w };
                    let v = vals[i];
                    if s.count[ci] == 0 {
                        written.push(c);
                    }
                    s.count[ci] += 1;
                    s.single[ci] = if wc == 1.0 { v } else { f32::NAN };
                    let d = if wc == 1.0 { v - nv } else { wc * (v - nv) };
                    s.dev[ci] += d;
                    if let Some(tr) = trace.as_deref_mut() {
                        if tr.channel == c {
                            let (origin, note) = describe_source(cp, src, i, t);
                            let scaled = match layer.mode {
                                LayerMode::Base | LayerMode::Add | LayerMode::Override => w_layer * d,
                            };
                            tr.push(&layer.id, &src.id, origin, src.kind, scaled, wc, format!("value {v}; {note}"));
                        }
                    }
                }
                s.values = vals;
            }
            for &c in &written {
                let ci = c as usize;
                let nv = cp.table.neutral[ci];
                let l = if s.count[ci] == 1 && !s.single[ci].is_nan() { s.single[ci] } else { nv + s.dev[ci] };
                let before = state[ci];
                state[ci] = match layer.mode {
                    LayerMode::Base => {
                        if w_layer == 1.0 {
                            l
                        } else {
                            nv + w_layer * (l - nv)
                        }
                    }
                    LayerMode::Add => before + w_layer * (l - nv),
                    LayerMode::Override => {
                        if w_layer == 1.0 {
                            l
                        } else {
                            before * (1.0 - w_layer) + l * w_layer
                        }
                    }
                };
                if let Some(tr) = trace.as_deref_mut() {
                    if tr.channel == c {
                        // What the layer did beyond its sources' scaled deviations: the reset of a
                        // base or override layer, and float rounding.
                        let planned = |k: &str| matches!(k, "locomotion" | "steps" | "leap");
                        let sources: f32 =
                            tr.entries.iter().filter(|e| e.layer == layer.id && e.kind != "layer" && planned(&e.kind) == generated).map(|e| e.value).sum();
                        let rest = (state[ci] - before) - sources;
                        if rest != 0.0 {
                            let mode = format!("{:?}", layer.mode).to_lowercase();
                            tr.push(&layer.id, "", None, "layer", rest, w_layer, format!("{mode} layer with weight {w_layer}"));
                        }
                    }
                }
                s.dev[ci] = 0.0;
                s.count[ci] = 0;
                s.single[ci] = 0.0;
            }
            for src in &layer.sources {
                for &c in &src.channels {
                    s.wsum[c as usize] = 0.0;
                }
            }
            s.weights = weights;
            s.written = written;
        }
    }
    // Absolute root channels by ownership.
    for (k, rc) in cp.root_channels.iter().enumerate() {
        if let Some(c) = rc.as_ref().filter(|&&c| mask.is_none_or(|m| m.bit(c))) {
            let v = cp.roots[k].value(t);
            if let Some(tr) = trace.as_deref_mut() {
                if tr.channel == *c {
                    let owner = cp.roots[k].seg_at(t).and_then(|s| s.owner).map(|o| &cp.roots[k].writers[o]);
                    let (src, origin) = owner.map_or(("start".to_string(), None), |w| (w.source.clone(), Some(cp.origins[w.origin as usize].clone())));
                    tr.push("", &src, origin, "root", v - state[*c as usize], 1.0, "absolute root channel".to_string());
                }
            }
            state[*c as usize] = v;
        }
    }
    additive_attitudes(cp, &style, state, &mut trace);
    drivers(cp, state, &mut s.drivers, &mut trace);
    expand(cp, state, &mut trace);
    if let Some(o) = &cp.opening {
        o.apply(t, state);
    }
    if let Some(m) = mask {
        for (c, v) in state.iter_mut().enumerate() {
            if !m.bit(c as u32) {
                *v = cp.table.neutral[c];
            }
        }
    }

    out.time = t;
    out.root = cp.root_at(t);
    if mask.is_none_or(|m| m.goals()) {
        out.goals = crate::eval::constraints::active_goals(cp, t, &out.values, &out.root, ctx);
        out.followers = if ctx.followers { follower_samples(cp, t, &style, &out.goals) } else { Vec::new() };
    } else {
        out.goals.clear();
        out.followers.clear();
    }
}

/// The origin and a note on the keys around `t`, for `explain`.
/// The origin and a note on the keys around `t` on the source's `channel`-th track; at a key's
/// own time the origin is that key.
fn describe_source(cp: &CompiledPerformance, src: &crate::compiled::CSource, channel: usize, t: f32) -> (Option<Origin>, String) {
    let origin = Some(cp.origins[src.origin as usize].clone());
    match &src.body {
        SourceBody::Tracks(tracks) => {
            let Some(tr) = tracks.get(channel) else {
                return (origin, String::new());
            };
            let (a, b) = tr.bracket(t);
            let fmt = |i: Option<usize>| {
                i.map(|i| {
                    let k = &tr.keys[i];
                    let o = &cp.origins[k.origin.index()];
                    format!("{} s ({} {})", k.t, o.kind, o.element)
                })
                .unwrap_or_else(|| "none".to_string())
            };
            let key_origin = a.or(b).map(|i| cp.origins[tr.keys[i].origin.index()].clone()).or(origin);
            if let Some(i) = a.filter(|&i| tr.keys[i].t == t) {
                return (key_origin, format!("at the key {}; next {}", fmt(Some(i)), fmt(b)));
            }
            (key_origin, format!("keys before {} and after {}", fmt(a), fmt(b)))
        }
        SourceBody::Cycle(cy) => (origin, format!("cycle `{}` at phase {}", cy.cycle, cy.phase_at(t))),
        SourceBody::Legacy(lg) => (origin, format!("legacy `{}` at {} s", lg.animation, t - src.window.from)),
    }
}

/// Follower states from the table, with each dynamic's display weight.
fn follower_samples(cp: &CompiledPerformance, t: f32, style: &StyleAt, goals: &[crate::types::ActiveGoal]) -> Vec<FollowerSample> {
    let Some(pos) = crate::dynamics::table_at(&cp.follower_rows, t) else {
        return Vec::new();
    };
    let overlap = style.values[OVERLAP];
    let mut out = Vec::with_capacity(pos.len());
    let mut i = 0;
    for d in &cp.followers.dynamics {
        let fade = d.fade(t);
        let mut g = d.gain * fade;
        if overlap != 1.0 {
            g *= overlap;
        }
        if g != 0.0 {
            if let Some(chain) = &d.chain {
                let x = cp.exclusion(chain, goals);
                if x != 0.0 {
                    g *= 1.0 - x;
                }
            }
        }
        for b in &d.bones {
            out.push(FollowerSample { dynamic: d.origin, bone: BoneId(b.0), position: pos.get(i).map_or([0.0; 3], |p| p.to_array()), weight: g });
            i += 1;
        }
    }
    out
}

impl CompiledPerformance {
    /// The largest effective weight of a reach or keep acting on a chain.
    pub(crate) fn exclusion(&self, chain: &str, goals: &[crate::types::ActiveGoal]) -> f32 {
        let mut x = 0.0f32;
        for g in goals {
            if !matches!(g.kind, crate::types::GoalKind::Reach | crate::types::GoalKind::Keep) {
                continue;
            }
            if let crate::types::GoalSubject::Effector { id } = &g.subject {
                if self.effectors.get(id.index()).is_some_and(|e| e == chain) {
                    x = x.max(g.weight.clamp(0.0, 1.0));
                }
            }
        }
        x
    }
}
