//! Binding an intention to a capability's template (docs/performer.md section 3.1): manner,
//! derived distance and bearing, constants and the target itself, mapped through
//! `clamp(scale * x + offset)`, clamped to the declared range and quantised to
//! `(max - min) / 64`.

use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_intent::{Intention, IntentionTarget, Reason};
use thrum_gen_motion::{BindSource, BindTarget, Capability, MotionTemplate, ParamDecl, Scene, Target};

/// Where the instance starts and what the scene holds, for derived sources and targets.
#[derive(Clone, Copy, Debug)]
pub struct BindContext<'a> {
    pub scene: &'a Scene,
    /// Live positions of scene targets by name (they override the scene's).
    pub live: &'a BTreeMap<String, [f32; 3]>,
    /// The start state's root, world.
    pub root: [f32; 3],
    /// The start heading, degrees (0 along +Z, positive toward +X).
    pub heading_deg: f32,
    /// The body's reference length, metres: `<slot>_stand_off` parameters are in these units.
    pub reference_length: f32,
}

/// What a capability's binds produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bound {
    /// Every declared parameter that a bind set, quantised.
    pub params: BTreeMap<String, f32>,
    /// Template slot -> the intention's target.
    pub targets: BTreeMap<String, IntentionTarget>,
    /// Template slot -> the scene target it instantiates to.
    pub scene_targets: BTreeMap<String, Target>,
    /// Manner keys a bind read.
    pub manner_read: BTreeSet<String>,
    /// Template slot -> metres the bound target was raised by (its radius: the point on top of
    /// it), so a live position of the same target can be raised alike.
    pub rise: BTreeMap<String, f32>,
}

/// `v` on the grid of `(max - min) / 64` from `min`, inside the declared range.
pub fn quantise_param(v: f32, decl: &ParamDecl) -> f32 {
    let (lo, hi) = (decl.min, decl.max);
    let step = (hi - lo) / 64.0;
    if step.is_nan() || step <= 0.0 || !v.is_finite() {
        return lo;
    }
    (lo + ((v.clamp(lo, hi) - lo) / step).round() * step).clamp(lo, hi)
}

/// Wrap degrees to `(-180, 180]`.
pub fn wrap_deg(d: f32) -> f32 {
    let w = (d + 180.0).rem_euclid(360.0) - 180.0;
    if w <= -180.0 {
        w + 360.0
    } else {
        w
    }
}

/// Metres on the ground plane from `root` to `p`.
pub fn distance_to(root: [f32; 3], p: [f32; 3]) -> f32 {
    (p[0] - root[0]).hypot(p[2] - root[2])
}

/// Degrees from the heading to the direction of `p`, signed, in `(-180, 180]`.
pub fn bearing_to(root: [f32; 3], heading_deg: f32, p: [f32; 3]) -> f32 {
    let (dx, dz) = (p[0] - root[0], p[2] - root[2]);
    if dx == 0.0 && dz == 0.0 {
        return 0.0;
    }
    wrap_deg(dx.atan2(dz).to_degrees() - heading_deg)
}

/// True when any bind needs the intention's target.
pub fn needs_target(cap: &Capability) -> bool {
    cap.binds.iter().any(|b| {
        matches!(b.from, BindSource::Target {} | BindSource::DistanceToTarget {} | BindSource::BearingToTarget {}) || matches!(b.to, BindTarget::Slot { .. })
    })
}

/// The scene target a template slot instantiates to.
pub fn resolve_target(target: &IntentionTarget, slot: &str, cap: &str, ctx: &BindContext) -> Result<Target, Reason> {
    match target {
        IntentionTarget::Scene { name } => {
            let found = ctx.scene.target(name).ok_or_else(|| Reason::new(Some(cap), "perform.target_unknown", format!("the scene has no target `{name}`")))?;
            let mut t = found.clone();
            if let Some(p) = ctx.live.get(name) {
                t.position = *p;
                t.track = None;
            }
            t.id = slot.to_string();
            Ok(t)
        }
        IntentionTarget::Point { position } => Ok(Target { id: slot.to_string(), position: *position, radius: 0.0, kind: "point".into(), track: None }),
    }
}

/// The world position of a target now.
pub fn target_position(target: &IntentionTarget, ctx: &BindContext) -> Option<[f32; 3]> {
    match target {
        IntentionTarget::Scene { name } => ctx.live.get(name).copied().or_else(|| ctx.scene.target(name).map(|t| t.position)),
        IntentionTarget::Point { position } => Some(*position),
    }
}

/// Bind `intention` to `cap` whose template is `template`. A bind that needs a target the
/// intention lacks is `perform.bind_target`; a target the scene cannot resolve is
/// `perform.target_unknown`; a bind to something the template does not declare is
/// `perform.binding`.
pub fn bind(cap: &Capability, template: &MotionTemplate, intention: &Intention, ctx: &BindContext) -> Result<Bound, Reason> {
    let id = cap.id.as_str();
    let mut out = Bound::default();
    let target = || {
        intention.target.as_ref().ok_or_else(|| Reason::new(Some(id), "perform.bind_target", format!("`{}` has no target and `{id}` binds one", intention.id)))
    };
    let position = |t: &IntentionTarget| {
        target_position(t, ctx).ok_or_else(|| Reason::new(Some(id), "perform.target_unknown", format!("the target of `{}` does not resolve", intention.id)))
    };
    for b in &cap.binds {
        let x = match &b.from {
            BindSource::Manner { key, default } => {
                out.manner_read.insert(key.clone());
                intention.manner_or(key, *default)
            }
            BindSource::DistanceToTarget {} => distance_to(ctx.root, position(target()?)?),
            BindSource::BearingToTarget {} => bearing_to(ctx.root, ctx.heading_deg, position(target()?)?),
            BindSource::Constant { value } => *value,
            BindSource::Target {} => {
                let t = target()?;
                position(t)?;
                f32::NAN
            }
        };
        match &b.to {
            BindTarget::Param { name } => {
                let decl = template
                    .params
                    .get(name)
                    .ok_or_else(|| Reason::new(Some(id), "perform.binding", format!("bind to `{name}`, which template `{}` does not declare", template.id)))?;
                if !x.is_finite() {
                    return Err(Reason::new(Some(id), "perform.binding", format!("the value bound to `{name}` is not a number")));
                }
                let mut v = b.scale * x + b.offset;
                if let Some([lo, hi]) = b.clamp {
                    v = v.clamp(lo.min(hi), hi.max(lo));
                }
                out.params.insert(name.clone(), quantise_param(v, decl));
            }
            BindTarget::Slot { name } => {
                if !template.slots.iter().any(|s| &s.name == name) {
                    return Err(Reason::new(Some(id), "perform.binding", format!("bind to slot `{name}`, which template `{}` does not declare", template.id)));
                }
                let t = target()?;
                out.scene_targets.insert(name.clone(), resolve_target(t, name, id, ctx)?);
                out.targets.insert(name.clone(), t.clone());
            }
        }
    }
    if let Some(s) = template.slots.iter().find(|s| !out.targets.contains_key(&s.name)) {
        return Err(Reason::new(Some(id), "perform.binding", format!("template slot `{}` is left unbound", s.name)));
    }
    // A bound target is aimed at on top: its position raised by its radius. A path ends at its
    // radius plus half the body length (the planner's stand-off, measured on the ground), so a
    // template parameter `<slot>_stand_off` (reference lengths, bound or at its default) widens
    // the radius the planner sees and stops the approach that much farther out.
    let l = if ctx.reference_length.is_finite() && ctx.reference_length > 0.0 { ctx.reference_length } else { 1.0 };
    for (slot, t) in out.scene_targets.iter_mut() {
        let rise = t.radius.max(0.0);
        t.position[1] += rise;
        out.rise.insert(slot.clone(), rise);
        let key = format!("{slot}_stand_off");
        if let Some(decl) = template.params.get(&key) {
            let v = out.params.get(&key).copied().unwrap_or(decl.default);
            t.radius = t.radius.max(0.0) + v.max(0.0) * l;
        }
    }
    Ok(out)
}

/// The radius of a target, metres (0 for a point).
pub fn target_radius(target: &IntentionTarget, ctx: &BindContext) -> f32 {
    match target {
        IntentionTarget::Scene { name } => ctx.scene.target(name).map_or(0.0, |t| t.radius.max(0.0)),
        IntentionTarget::Point { .. } => 0.0,
    }
}
