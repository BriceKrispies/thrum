//! Posture realisation (docs/performance-graph.md section 2.2): a fixed-iteration damped
//! least-squares solve for where the body and the touching supports go so that rests touch, limbs
//! stay inside their reach bands, supports are in their states and the body is balanced.
//!
//! Every evaluation is a full control-to-pose solve and one observation, so the residuals see what
//! the renderer sees: joint limits, reach shells and the limits of the inverse kinematics are
//! inside the loop, not assumed.

use crate::context::RelateContext;
use crate::measure::{measure_state, Measured, RootFrame, StateView};
use crate::reason::{Reason, ReasonKind};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_graph::{BodyBand, DestinationOverrides, Posture, ReachBand, ResolveEnv, Rest, Selector, SupportPlace, SupportState};
use thrum_gen_motion::Placement;
use thrum_gen_perform::observe_pose;
use thrum_gen_rig::{expand_attitudes_dense, solve_pose_planned, ControlState, DenseState, SolveOptions, SolveScratch};

/// Levenberg-Marquardt iterations. There is no early exit: the result is a pure function of the
/// inputs and the build target.
pub const ITERATIONS: u32 = 100;
/// Fore-aft places tried across each foot's band when the limbs are arranged.
const PLACE_SCAN: usize = 5;
/// Swivels tried at each girdle when the limbs are arranged, degrees (mirrored limbs take opposite signs).
const SWIVEL_SCAN: &[f64] = &[-80.0, -60.0, -40.0, -20.0, 0.0, 20.0, 40.0, 60.0, 80.0];
/// Clearance a limb joint keeps over the ground, as a share of its support's contact radius: the
/// joint centre of a limb lying down is about this far above the ground.
const JOINT_CLEARANCE: f32 = 0.5;
/// Weight of a hard term against the prior.
const HARD: f64 = 20.0;
/// Weight of the soft symmetry of mirrored supports.
const SYMMETRY: f64 = 4.0;
/// Weight of the prior: it only breaks ties where the constraints leave freedom.
const PRIOR: f64 = 0.05;
/// Highest reach ratio a touching support may be asked to take.
const REACH_CEILING: f32 = 0.97;
/// Margin of the balance rule, in `L`.
const BALANCE_MARGIN_LEN: f32 = 0.02;
/// Load a planted support must reach (above the 0.04 that makes it planted), and the load a
/// resting support that could bear weight must stay under.
const PLANTED_LOAD: f32 = 0.06;
const RESTING_LOAD: f32 = 0.015;
/// Clearance a free support must have, in `L`.
const FREE_CLEARANCE_LEN: f32 = 0.05;
/// Acceptance of the bands and the reach, in `L` (or ratio).
const ACCEPT: f32 = 1e-3;
/// A contact point further than this from its target counts as not reached, in `L`.
const REACH_ERR_LEN: f32 = 0.004;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RealisedBody {
    pub move_x: f32,
    pub move_y: f32,
    pub move_z: f32,
    pub pitch_deg: f32,
    pub roll_deg: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RealisedSupport {
    pub support: String,
    pub state: SupportState,
    /// World position the support is held at (ground height for touching supports).
    pub position: [f32; 3],
    pub fore_aft_len: f32,
    pub lateral_len: f32,
    pub reach_ratio: f32,
    /// Share of the weight, from the realised pose.
    pub load: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RealisedRest {
    pub id: String,
    pub centre: [f32; 3],
    pub clearance_len: f32,
    pub required: bool,
    pub touching: bool,
}

/// The largest residual of each group after the last iteration, in `L` (ratios for reach).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RealiseResiduals {
    pub rest_len: f32,
    pub reach: f32,
    pub bands: f32,
    pub balance_len: f32,
    pub contact_len: f32,
    pub iterations: u32,
    /// Deepest self-penetration beyond allowance, in `L`; 0 when the collision term is off.
    #[serde(default)]
    pub self_penetration_len: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RealisedPosture {
    pub posture: String,
    pub root: RootFrame,
    /// The control state: the posture's pose plus the solved channels.
    pub control: BTreeMap<String, f32>,
    pub body: RealisedBody,
    pub supports: Vec<RealisedSupport>,
    pub rests: Vec<RealisedRest>,
    pub residuals: RealiseResiduals,
    pub measured: Measured,
}

/// What `realise_attempt` returns: the best state found, and why it is not good enough (empty
/// when it is).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub realised: RealisedPosture,
    pub reasons: Vec<Reason>,
}

// ------------------------------------------------------------------ the posture as the solve sees it

struct Effective {
    pose: BTreeMap<String, f32>,
    /// State of each support; unnamed supports are planted.
    state: Vec<SupportState>,
    named: Vec<bool>,
    reach: Vec<Option<[f32; 2]>>,
    place: Vec<Option<([f32; 2], [f32; 2])>>,
    rests: Vec<Rest>,
    body: BodyBand,
    stable: bool,
}

fn intersect(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0].max(b[0]), a[1].min(b[1])]
}

fn reach_per_support(n: usize, bands: &[(Vec<usize>, [f32; 2])]) -> Vec<Option<[f32; 2]>> {
    let mut out: Vec<Option<[f32; 2]>> = vec![None; n];
    for (ix, b) in bands {
        for &s in ix {
            out[s] = Some(out[s].map_or(*b, |o| intersect(o, *b)));
        }
    }
    out
}

fn place_per_support(n: usize, bands: &[(Vec<usize>, [f32; 2], [f32; 2])]) -> Vec<Option<([f32; 2], [f32; 2])>> {
    let mut out: Vec<Option<([f32; 2], [f32; 2])>> = vec![None; n];
    for (ix, f, l) in bands {
        for &s in ix {
            out[s] = Some(match out[s] {
                Some((of, ol)) => (intersect(of, *f), intersect(ol, *l)),
                None => (*f, *l),
            });
        }
    }
    out
}

fn effective(ctx: &RelateContext, p: &Posture, o: &DestinationOverrides) -> Effective {
    let n = ctx.art.supports.len();
    let resolved = ctx.resolved_posture(&p.id).cloned().unwrap_or_else(|| ctx.resolve_other(p));
    let env = ResolveEnv::new(ctx.art).with_rests(ctx.graph.rest_ids());
    let sel = |s: &Selector| crate::context::support_indices(ctx.art, &env, s).0;

    let mut reach_bands: Vec<(Vec<usize>, [f32; 2])> = Vec::new();
    let replaced: Vec<usize> = o.reach.iter().flat_map(|b: &ReachBand| sel(&b.select)).collect();
    for (bi, b) in p.reach.iter().enumerate() {
        let ix: Vec<usize> = resolved.reach[bi].iter().copied().filter(|s| !replaced.contains(s)).collect();
        reach_bands.push((ix, b.ratio));
    }
    for b in &o.reach {
        reach_bands.push((sel(&b.select), b.ratio));
    }

    let mut place_bands: Vec<(Vec<usize>, [f32; 2], [f32; 2])> = Vec::new();
    let replaced: Vec<usize> = o.placement.iter().flat_map(|b: &SupportPlace| sel(&b.select)).collect();
    for (bi, b) in p.placement.iter().enumerate() {
        let ix: Vec<usize> = resolved.placement[bi].iter().copied().filter(|s| !replaced.contains(s)).collect();
        place_bands.push((ix, b.fore_aft_len, b.lateral_len));
    }
    for b in &o.placement {
        place_bands.push((sel(&b.select), b.fore_aft_len, b.lateral_len));
    }

    let mut pose = p.pose.clone();
    pose.extend(o.pose.iter().map(|(k, v)| (k.clone(), *v)));
    Effective {
        pose,
        state: resolved.state.iter().map(|s| s.unwrap_or(SupportState::Planted)).collect(),
        named: resolved.state.iter().map(Option::is_some).collect(),
        reach: reach_per_support(n, &reach_bands),
        place: place_per_support(n, &place_bands),
        rests: p.rests.iter().filter(|r| r.required).cloned().collect(),
        body: p.body.clone(),
        stable: p.stable,
    }
}

// ------------------------------------------------------------------ unknowns

#[derive(Clone, Copy, Debug, PartialEq)]
enum Var {
    MoveX,
    MoveY,
    MoveZ,
    Pitch,
    Roll,
    Fore(usize),
    Lat(usize),
    Swivel(usize),
    /// Bend of the trunk chain: how the spine lies so that rests along it meet the ground together.
    Trunk,
}

struct Solve<'c, 'a> {
    ctx: &'c RelateContext<'a>,
    eff: Effective,
    root: RootFrame,
    base: DenseState,
    vars: Vec<Var>,
    /// The dense index of each variable's channel.
    chan: Vec<usize>,
    lo: Vec<f64>,
    hi: Vec<f64>,
    x0: Vec<f64>,
    scale: Vec<f64>,
    h: Vec<f64>,
    scratch: SolveScratch,
    /// Dense indices of `pos.y` per support, and of the free-lift default.
    pos_y: Vec<Option<usize>>,
    pos_x: Vec<Option<usize>>,
    pos_z: Vec<Option<usize>>,
    /// Rig bone indices of each support's limb, root to tip.
    limb: Vec<Vec<usize>>,
    /// Only the terms that depend on the body and the rests: the first stage of a posture with rests.
    body_only: bool,
    /// Which unknowns the solve moves; the others stay where the start puts them.
    free: Vec<bool>,
    /// The self-collision proxies and the strength of their soft residual (0: off).
    collide: Option<(thrum_gen_rig::CollisionModel, f32)>,
}

/// Weight of the soft self-collision term against the hard terms (`HARD`).
const COLLIDE_WEIGHT: f64 = 6.0;

/// The strength of the realiser's self-collision residual: the `ONTOGEN_COLLIDE` environment
/// variable (`0` off, `1` full), else `DEFAULT_COLLIDE`.
fn collide_strength() -> f32 {
    std::env::var("ONTOGEN_COLLIDE").ok().and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(DEFAULT_COLLIDE).clamp(0.0, 1.0)
}

/// The default strength of the realiser's self-collision term.
const DEFAULT_COLLIDE: f32 = 0.0;

/// One evaluation: the residual vector and what it was made from.
struct Eval {
    r: Vec<f64>,
    measured: Measured,
    detail: Detail,
}

#[derive(Default)]
struct Detail {
    /// Per required rest: signed clearance, in `L`.
    rest: Vec<f32>,
    /// Per support: distance from the contact point to its target, `L`.
    contact: Vec<f32>,
    /// Per support with a band: (ratio, lo, hi, distance in metres).
    reach: Vec<Option<(f32, f32, f32, f32)>>,
    /// Targets, world, per support.
    target: Vec<Vec3>,
    height_excess: f32,
    fore_aft_excess: f32,
    pitch_excess: f32,
    roll_excess: f32,
    place_excess: Vec<f32>,
    balance_deficit: f32,
    /// Deepest overlap beyond allowance, in `L` (measured only with the collision term on).
    self_penetration_len: f32,
}

fn excess(v: f32, band: [f32; 2]) -> f32 {
    (band[0] - v).max(v - band[1]).max(0.0)
}

impl<'c, 'a> Solve<'c, 'a> {
    fn new(ctx: &'c RelateContext<'a>, eff: Effective, root: RootFrame, reasons: &mut Vec<Reason>) -> Solve<'c, 'a> {
        let art = ctx.art;
        let l = ctx.l;
        let table = &ctx.plan.table;
        let state = ControlState { values: eff.pose.clone() };
        let (mut base, unknown) = table.dense(&state);
        for u in unknown {
            reasons.push(
                Reason::new(format!("posture channel `{u}`"), ReasonKind::CapabilityMissing, 0.0, "this body has no such control channel; it is skipped")
                    .remedy("remove the channel from the posture's pose or add the control to the body"),
            );
        }
        let idx = |name: &str| table.index(name).map(|i| i as usize);

        // Free supports sit above their rest place unless the pose says where they are.
        let lift = ctx.graph.defaults.free_lift_len;
        let ns = art.supports.len();
        let (mut pos_x, mut pos_y, mut pos_z) = (vec![None; ns], vec![None; ns], vec![None; ns]);
        for (i, s) in art.supports.iter().enumerate() {
            pos_x[i] = idx(&format!("{}:pos.x", s.effector));
            pos_y[i] = idx(&format!("{}:pos.y", s.effector));
            pos_z[i] = idx(&format!("{}:pos.z", s.effector));
            if eff.state[i] == SupportState::Free && !eff.pose.contains_key(&format!("{}:pos.y", s.effector)) {
                if let Some(k) = pos_y[i] {
                    base.0[k] = lift;
                }
            }
        }

        let mut vars = Vec::new();
        let mut chan = Vec::new();
        let (mut lo, mut hi, mut x0, mut scale, mut h) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let range = |name: &str| art.channel(name).map(|(_, c)| (c.min as f64, c.max as f64)).unwrap_or((-1.0, 1.0));
        let b = &eff.body;
        let bind_h = art.body.height.max(1e-6) as f64;
        let mut add = |v: Var, name: &str, x: f64, scale_v: f64, step: f64, lim: Option<(f64, f64)>, vars: &mut Vec<Var>| {
            let Some(k) = idx(name) else { return };
            let (cl, ch) = range(name);
            let (a, z) = lim.map_or((cl, ch), |(a, z)| (a.max(cl), z.min(ch)));
            vars.push(v);
            chan.push(k);
            lo.push(a);
            hi.push(z.max(a));
            x0.push(x.clamp(a, z.max(a)));
            scale.push(scale_v);
            h.push(step);
        };
        let h_mid = 0.5 * (b.height[0] + b.height[1]) as f64;
        add(Var::MoveX, "body:move.x", 0.0, 1.0, 2e-3, None, &mut vars);
        add(Var::MoveY, "body:move.y", (h_mid - 1.0) * bind_h / l as f64, 1.0, 2e-3, None, &mut vars);
        add(Var::MoveZ, "body:move.z", 0.5 * (b.fore_aft_len[0] + b.fore_aft_len[1]) as f64, 1.0, 2e-3, None, &mut vars);
        add(Var::Pitch, "body:pitch", 0.5 * (b.pitch_deg[0] + b.pitch_deg[1]) as f64, 30.0, 0.2, None, &mut vars);
        add(Var::Roll, "body:roll", 0.5 * (b.roll_deg[0] + b.roll_deg[1]) as f64, 30.0, 0.2, None, &mut vars);
        if !eff.rests.is_empty() {
            if let Some(t) = art.trunk() {
                let name = format!("{t}:bend");
                let x = eff.pose.get(&name).copied().unwrap_or(0.0) as f64;
                add(Var::Trunk, &name, x, 0.5, 5e-3, None, &mut vars);
            }
        }
        for (i, s) in art.supports.iter().enumerate() {
            if !matches!(eff.state[i], SupportState::Planted | SupportState::Resting) {
                continue;
            }
            let (fb, lb) = eff.place[i].unwrap_or(([-1.0, 1.0], [-1.0, 1.0]));
            let widen = |b: [f32; 2]| ((b[0] - 0.2 * (b[1] - b[0])) as f64, (b[1] + 0.2 * (b[1] - b[0])) as f64);
            add(
                Var::Fore(i),
                &format!("{}:pos.z", s.effector),
                0.5 * (fb[0] + fb[1]) as f64,
                ((fb[1] - fb[0]) as f64).max(0.25),
                2e-3,
                Some(widen(fb)),
                &mut vars,
            );
            add(
                Var::Lat(i),
                &format!("{}:pos.x", s.effector),
                0.5 * (lb[0] + lb[1]) as f64,
                ((lb[1] - lb[0]) as f64).max(0.25),
                2e-3,
                Some(widen(lb)),
                &mut vars,
            );
            let sw = eff.pose.get(&format!("{}:swivel", s.effector)).copied().unwrap_or(0.0) as f64;
            add(Var::Swivel(i), &format!("{}:swivel", s.effector), sw, 45.0, 0.2, Some((-90.0, 90.0)), &mut vars);
        }
        let limb = art
            .supports
            .iter()
            .map(|s| art.control(&s.effector).map(|c| c.bones.iter().filter_map(|b| ctx.rig.bone_index(b)).collect()).unwrap_or_default())
            .collect();
        let free = vec![true; vars.len()];
        let strength = collide_strength();
        let collide = (strength > 0.0 && !art.proxies.is_empty())
            .then(|| (thrum_gen_rig::CollisionModel::new(art, ctx.rig, &thrum_gen_rig::CollideOptions::default()), strength));
        Solve {
            ctx,
            eff,
            root,
            base,
            vars,
            chan,
            lo,
            hi,
            x0,
            scale,
            h,
            scratch: SolveScratch::new(),
            pos_y,
            pos_x,
            pos_z,
            limb,
            body_only: false,
            free,
            collide,
        }
    }

    /// The starting points: the band midpoints, then the body at the low end of its height band and
    /// at either end of its pitch band, so a posture with a narrow basin is still found.
    fn starts(&self) -> Vec<Vec<f64>> {
        let ctx = self.ctx;
        let b = &self.eff.body;
        let bind_h = ctx.art.body.height.max(1e-6) as f64;
        let l = ctx.l as f64;
        let mut out = vec![self.x0.clone()];
        let at = |v: Var| self.vars.iter().position(|&w| w == v);
        let low_y = (f64::from(b.height[0]) * 1.1 - 1.0) * bind_h / l;
        let with = |changes: &[(Var, f64)]| {
            let mut x = self.x0.clone();
            for (v, val) in changes {
                if let Some(k) = at(*v) {
                    x[k] = val.clamp(self.lo[k], self.hi[k]);
                }
            }
            x
        };
        out.push(with(&[(Var::MoveY, low_y)]));
        out.push(with(&[(Var::MoveY, low_y), (Var::Pitch, f64::from(b.pitch_deg[0]))]));
        out.push(with(&[(Var::MoveY, low_y), (Var::Pitch, f64::from(b.pitch_deg[1]))]));
        out
    }

    /// `x` with the limbs of each girdle arranged: each girdle in turn tries every swivel of
    /// `SWIVEL_SCAN` (mirrored limbs to opposite signs) with the feet at `PLACE_SCAN` places
    /// across their fore-aft bands, and keeps the pair with the lowest cost; two passes. A limb
    /// folded against the ground has a few separate ways to do it (the joint bends in or out, the
    /// foot lies near or far), and the local solve does not cross from one to another.
    fn arrange_limbs(&mut self, x: &[f64]) -> Vec<f64> {
        let art = self.ctx.art;
        let mut girdles: Vec<u32> = art.supports.iter().map(|s| s.girdle).collect();
        girdles.sort_unstable();
        girdles.dedup();
        let at = |v: Var, vars: &[Var]| vars.iter().position(|&w| w == v);
        let mut y = x.to_vec();
        let mut best = cost(&self.eval(&y).r);
        for _ in 0..2 {
            for &g in &girdles {
                let mut keep: Option<(f64, Vec<f64>)> = None;
                for &deg in SWIVEL_SCAN {
                    for step in 0..PLACE_SCAN {
                        let t = step as f64 / (PLACE_SCAN - 1) as f64;
                        let mut z = y.clone();
                        for (i, s) in art.supports.iter().enumerate() {
                            if s.girdle != g {
                                continue;
                            }
                            let side = if s.rest[0] >= 0.0 { 1.0 } else { -1.0 };
                            if let Some(k) = at(Var::Swivel(i), &self.vars) {
                                z[k] = (side * deg).clamp(self.lo[k], self.hi[k]);
                            }
                            if let (Some(k), Some((fb, _))) = (at(Var::Fore(i), &self.vars), self.eff.place[i]) {
                                z[k] = (f64::from(fb[0]) + t * f64::from(fb[1] - fb[0])).clamp(self.lo[k], self.hi[k]);
                            }
                        }
                        let c = cost(&self.eval(&z).r);
                        if keep.as_ref().is_none_or(|b| c < b.0) {
                            keep = Some((c, z));
                        }
                    }
                }
                if let Some((c, z)) = keep {
                    if c < best {
                        best = c;
                        y = z;
                    }
                }
            }
        }
        y
    }

    fn value(&self, x: &[f64], v: Var) -> f64 {
        self.vars.iter().position(|&w| w == v).map_or(0.0, |k| x[k])
    }

    /// The control state of `x`, dense and before attitude expansion.
    fn dense(&self, x: &[f64]) -> DenseState {
        let ctx = self.ctx;
        let l = ctx.l;
        let mut d = self.base.clone();
        for (k, &c) in self.chan.iter().enumerate() {
            d.0[c] = x[k] as f32;
        }
        for (i, s) in ctx.art.supports.iter().enumerate() {
            if !matches!(self.eff.state[i], SupportState::Planted | SupportState::Resting) {
                continue;
            }
            let lat = self.value(x, Var::Lat(i)) as f32;
            let fore = self.value(x, Var::Fore(i)) as f32;
            let model = Vec3::new(s.rest[0] + lat * l, 0.0, s.rest[2] + fore * l);
            let world = self.root.to_world(model);
            let ground = ctx.scene.height(world.x, world.z);
            if let Some(k) = self.pos_y[i] {
                d.0[k] = (ground - self.root.origin[1] - s.rest[1]) / l;
            }
        }
        d
    }

    fn eval(&mut self, x: &[f64]) -> Eval {
        let ctx = self.ctx;
        let art = ctx.art;
        let l = ctx.l;
        let mut dense = self.dense(x);
        expand_attitudes_dense(&ctx.plan, &mut dense);
        let solved = solve_pose_planned(&ctx.plan, ctx.rig, &dense, &SolveOptions::default(), &mut self.scratch);
        let obs = observe_pose(art, ctx.rig, &solved.pose, &self.root.transform(), 0.0);
        let view = StateView { observed: &obs, root: self.root, control: None, previous: None };
        let measured = measure_state(ctx, &view, None);

        let mut r: Vec<f64> = Vec::with_capacity(64);
        let mut detail = Detail::default();
        let eff = &self.eff;
        let ns = art.supports.len();

        // Rests.
        for rest in &eff.rests {
            let c = measured.rest(&rest.id).map_or(1.0, |m| m.clearance_len);
            detail.rest.push(c);
            r.push(HARD * c as f64);
        }

        // Supports: contact error, reach, state.
        detail.target = vec![Vec3::ZERO; ns];
        detail.contact = vec![0.0; ns];
        detail.reach = vec![None; ns];
        detail.place_excess = vec![0.0; ns];
        let fold = ctx.graph.defaults.fold_ratio;
        for (i, s) in art.supports.iter().enumerate() {
            if self.body_only {
                break;
            }
            let state = eff.state[i];
            let o = obs.supports.iter().find(|o| o.effector == s.effector);
            let Some(o) = o else { continue };
            let attach = Vec3::from_array(o.attach);
            let contact = Vec3::from_array(o.contact);
            // Where the support is meant to be: the model-space target of its channels.
            let (tx, ty, tz) = (self.pos_x[i], self.pos_y[i], self.pos_z[i]);
            let ch = |k: Option<usize>| k.map_or(0.0, |k| dense.0[k]);
            let model = Vec3::new(s.rest[0] + ch(tx) * l, s.rest[1] + ch(ty) * l, s.rest[2] + ch(tz) * l);
            let target = self.root.to_world(model);
            detail.target[i] = target;
            if matches!(state, SupportState::Planted | SupportState::Resting) {
                let e = (contact - target) / l;
                detail.contact[i] = e.length();
                r.extend([HARD * e.x as f64, HARD * e.y as f64, HARD * e.z as f64]);
            }
            if let Some(b) = eff.reach[i] {
                let dist = (target - attach).length();
                let ratio = dist / s.reach_max.max(1e-6);
                // The shell's near edge is for the end segment at its bind orientation. A posture
                // that turns the end segment (a foot laid on its side) is checked by the contact
                // term alone.
                let turned = ["pitch", "roll", "roll.toe"].iter().any(|c| eff.pose.get(&format!("{}:{c}", s.effector)).is_some_and(|v| v.abs() > 1e-3));
                let lo = if turned { b[0] } else { b[0].max(1.06 * s.reach_min / s.reach_max.max(1e-6)) };
                let hi = b[1].min(REACH_CEILING);
                detail.reach[i] = Some((ratio, lo, hi, dist));
                r.push(HARD * (excess(ratio, [lo, hi]) * s.reach_max / l) as f64);
            }
            // State terms.
            let reading = &measured.supports[i];
            match state {
                SupportState::Planted => r.push(HARD * (PLANTED_LOAD - reading.load).max(0.0) as f64),
                SupportState::Resting => {
                    let capacity = (target - attach).length() / s.reach_max.max(1e-6) >= fold;
                    r.push(HARD * if capacity { (reading.load - RESTING_LOAD).max(0.0) as f64 } else { 0.0 })
                }
                SupportState::Free => r.push(HARD * (FREE_CLEARANCE_LEN - reading.clearance_len).max(0.0) as f64),
            }
        }

        // Limb joints stay above the ground (this chooses the knee and elbow direction), and
        // mirrored supports are placed as mirror images unless the posture breaks the symmetry.
        for (i, s) in art.supports.iter().enumerate() {
            if self.body_only || !matches!(eff.state[i], SupportState::Planted | SupportState::Resting) {
                continue;
            }
            for &b in self.limb[i].iter().skip(1) {
                let Some(bw) = obs.bones.get(b) else { continue };
                let clr = bw.position[1] - ctx.scene.height(bw.position[0], bw.position[2]);
                r.push(HARD * ((JOINT_CLEARANCE * s.contact_radius - clr).max(0.0) / l) as f64);
            }
            let mirror = art.control(&s.effector).and_then(|c| c.mirror.clone());
            if let Some(j) = mirror.and_then(|m| art.supports.iter().position(|o| o.effector == m)) {
                if j > i && matches!(eff.state[j], SupportState::Planted | SupportState::Resting) {
                    let g = |v: Var| self.value(x, v);
                    r.push(SYMMETRY * (g(Var::Fore(i)) - g(Var::Fore(j))));
                    r.push(SYMMETRY * (g(Var::Lat(i)) + g(Var::Lat(j))));
                    r.push(SYMMETRY * (g(Var::Swivel(i)) + g(Var::Swivel(j))) / 45.0);
                }
            }
        }

        // Body bands.
        let b = &eff.body;
        detail.height_excess = excess(measured.body_height, b.height);
        detail.fore_aft_excess = excess(measured.fore_aft_len, b.fore_aft_len);
        detail.pitch_excess = excess(measured.pitch_deg, b.pitch_deg);
        detail.roll_excess = excess(measured.roll_deg, b.roll_deg);
        r.push(HARD * (detail.height_excess * art.body.height / l) as f64);
        r.push(HARD * detail.fore_aft_excess as f64);
        r.push(HARD * (detail.pitch_excess / 30.0) as f64);
        r.push(HARD * (detail.roll_excess / 30.0) as f64);

        // Placement bands (the variables are clamped to a widened band; the band itself is a term).
        for (i, _) in art.supports.iter().enumerate() {
            if self.body_only {
                break;
            }
            if let (Some((fb, lb)), true) = (eff.place[i], matches!(eff.state[i], SupportState::Planted | SupportState::Resting)) {
                let fa = self.value(x, Var::Fore(i)) as f32;
                let la = self.value(x, Var::Lat(i)) as f32;
                let (ef, el) = (excess(fa, fb), excess(la, lb));
                detail.place_excess[i] = ef.max(el);
                r.push(HARD * ef as f64);
                r.push(HARD * el as f64);
            }
        }

        // Balance.
        if eff.stable && !self.body_only {
            detail.balance_deficit = (BALANCE_MARGIN_LEN - measured.balance_margin_len).max(0.0);
            r.push(HARD * detail.balance_deficit as f64);
        }

        // Self-collision: one soft residual per candidate pair (a fixed length, so the Jacobian is
        // well formed), the smooth demand of the pair's overlap beyond its allowance.
        if let Some((model, strength)) = &self.collide {
            let w = model.world(ctx.rig, &solved.pose);
            let start = r.len();
            r.resize(start + model.pairs.len(), 0.0);
            for c in model.contacts(&w, 0.0, None) {
                if c.over > 0.0 {
                    let d = model.pair_demand(c.pair as usize, c.over, thrum_gen_rig::CollideOptions::default().onset);
                    r[start + c.pair as usize] = COLLIDE_WEIGHT * f64::from(*strength) * f64::from(d / l);
                }
            }
            detail.self_penetration_len = model.contacts(&w, 0.0, None).iter().map(|c| c.over.max(0.0)).fold(0.0, f32::max) / l;
        }

        // Prior.
        let w = PRIOR.sqrt();
        for (k, xk) in x.iter().enumerate() {
            r.push(w * (xk - self.x0[k]) / self.scale[k]);
        }
        Eval { r, measured, detail }
    }
}

fn cost(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum()
}

/// `(A + lambda I) x = b` by Cholesky; `None` when it is not positive definite.
fn cholesky_solve(a: &[f64], n: usize, lambda: f64, b: &[f64]) -> Option<Vec<f64>> {
    let mut m = a.to_vec();
    for i in 0..n {
        m[i * n + i] += lambda;
    }
    let mut lo = vec![0.0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut s = m[i * n + j];
            for k in 0..j {
                s -= lo[i * n + k] * lo[j * n + k];
            }
            if i == j {
                if s <= 1e-300 {
                    return None;
                }
                lo[i * n + i] = s.sqrt();
            } else {
                lo[i * n + j] = s / lo[j * n + j];
            }
        }
    }
    let mut y = vec![0.0f64; n];
    for i in 0..n {
        let mut s = b[i];
        for k in 0..i {
            s -= lo[i * n + k] * y[k];
        }
        y[i] = s / lo[i * n + i];
    }
    let mut x = vec![0.0f64; n];
    for i in (0..n).rev() {
        let mut s = y[i];
        for k in i + 1..n {
            s -= lo[k * n + i] * x[k];
        }
        x[i] = s / lo[i * n + i];
    }
    Some(x)
}

// ------------------------------------------------------------------ the entry points

/// Realise a posture on a body. `Ok` when every constraint holds within its tolerance; otherwise a
/// reason per unmet constraint with the shortfall left after the solve.
pub fn realise(ctx: &RelateContext, posture: &Posture, overrides: &DestinationOverrides, root: &Placement) -> Result<RealisedPosture, Vec<Reason>> {
    let a = realise_attempt(ctx, posture, overrides, root);
    if a.reasons.is_empty() {
        Ok(a.realised)
    } else {
        Err(a.reasons)
    }
}

/// One run of the fixed-iteration solve from `start`: the final state, its evaluation and cost.
fn lm(s: &mut Solve, start: Vec<f64>) -> (Vec<f64>, Eval, f64) {
    let act: Vec<usize> = (0..s.vars.len()).filter(|&k| s.free[k]).collect();
    let n = act.len();

    let mut x = start;
    let mut cur = s.eval(&x);
    let mut cur_cost = cost(&cur.r);
    let mut lambda = 1e-3;
    for it in 0..ITERATIONS {
        // Forward-difference Jacobian.
        let m = cur.r.len();
        let mut jac = vec![0.0f64; m * n];
        for (c, &k) in act.iter().enumerate() {
            let mut xp = x.clone();
            xp[k] += s.h[k];
            let e = s.eval(&xp);
            for i in 0..m.min(e.r.len()) {
                jac[i * n + c] = (e.r[i] - cur.r[i]) / s.h[k];
            }
        }
        let mut a = vec![0.0f64; n * n];
        let mut g = vec![0.0f64; n];
        for i in 0..m {
            for p in 0..n {
                let jp = jac[i * n + p];
                if jp == 0.0 {
                    continue;
                }
                g[p] += jp * cur.r[i];
                for q in 0..n {
                    a[p * n + q] += jp * jac[i * n + q];
                }
            }
        }
        if it == 0 {
            let tr: f64 = (0..n).map(|i| a[i * n + i]).sum();
            lambda = 1e-3 * tr / n.max(1) as f64;
        }
        let rhs: Vec<f64> = g.iter().map(|v| -v).collect();
        // Up to three damping values per iteration, fixed.
        let mut accepted = false;
        let mut lam = lambda;
        for _ in 0..3 {
            let Some(dx) = cholesky_solve(&a, n, lam, &rhs) else {
                lam *= 10.0;
                continue;
            };
            let mut xn = x.clone();
            for (c, &k) in act.iter().enumerate() {
                xn[k] = (x[k] + dx[c]).clamp(s.lo[k], s.hi[k]);
            }
            let e = s.eval(&xn);
            let cst = cost(&e.r);
            if cst < cur_cost {
                x = xn;
                cur = e;
                cur_cost = cst;
                lambda = (lam / 3.0).max(1e-12);
                accepted = true;
                break;
            }
            lam *= 4.0;
        }
        if !accepted {
            lambda = lam;
        }
    }
    (x, cur, cur_cost)
}

/// The best state the solve finds, with the reasons it falls short (empty when it does not).
pub fn realise_attempt(ctx: &RelateContext, posture: &Posture, overrides: &DestinationOverrides, root: &Placement) -> Attempt {
    let root = RootFrame::of(root);
    let mut reasons: Vec<Reason> = ctx.resolved_posture(&posture.id).map(|r| r.missing.clone()).unwrap_or_else(|| ctx.resolve_other(posture).missing);
    let eff = effective(ctx, posture, overrides);
    let mut s = Solve::new(ctx, eff, root, &mut reasons);
    let mut best: Option<(Vec<f64>, Eval, f64)> = None;
    let mut starts = s.starts();
    if !s.eff.rests.is_empty() {
        // Rests first. They and the body bands do not depend on the limbs, so the body is solved
        // alone (the limb unknowns stay at their starts). Then the limbs are arranged around that
        // body (each girdle tries swivels to either side) and solved with the body held. The full
        // solve then starts from there, and only has to settle the two against each other.
        let is_body = |v: &Var| !matches!(v, Var::Fore(_) | Var::Lat(_) | Var::Swivel(_));
        s.body_only = true;
        s.free = s.vars.iter().map(is_body).collect();
        let mut first: Option<(Vec<f64>, f64)> = None;
        for start in starts.clone() {
            let (x, _, c) = lm(&mut s, start);
            if first.as_ref().is_none_or(|f| c < f.1) {
                first = Some((x, c));
            }
        }
        s.body_only = false;
        if let Some((x, _)) = first {
            s.free = s.vars.iter().map(|v| !is_body(v)).collect();
            let arranged = s.arrange_limbs(&x);
            let (limbs, _, _) = lm(&mut s, arranged);
            starts.insert(0, limbs);
        }
        s.free = vec![true; s.vars.len()];
    }
    for start in starts {
        let (x, e, c) = lm(&mut s, start);
        if best.as_ref().is_none_or(|b| c < b.2) {
            best = Some((x, e, c));
        }
        // Later starts are only for postures the first ones do not satisfy.
        if best.as_ref().is_some_and(|b| b.2 < 1e-6) {
            break;
        }
    }
    let Some((x, cur, _)) = best else { unreachable!("there is always a first start") };

    finish(ctx, posture, &s, x, cur, reasons)
}

fn finish(ctx: &RelateContext, posture: &Posture, s: &Solve, x: Vec<f64>, e: Eval, mut reasons: Vec<Reason>) -> Attempt {
    let art = ctx.art;
    let l = ctx.l;
    let eff = &s.eff;
    let d = &e.detail;
    let m = &e.measured;
    let name = &posture.id;

    // Control state.
    let mut control = eff.pose.clone();
    let mut put = |k: &str, v: f32| {
        control.insert(k.to_string(), v);
    };
    for (k, v) in s.vars.iter().enumerate() {
        let val = x[k] as f32;
        match v {
            Var::MoveX => put("body:move.x", val),
            Var::MoveY => put("body:move.y", val),
            Var::MoveZ => put("body:move.z", val),
            Var::Pitch => put("body:pitch", val),
            Var::Roll => put("body:roll", val),
            Var::Fore(i) => put(&format!("{}:pos.z", art.supports[*i].effector), val),
            Var::Lat(i) => put(&format!("{}:pos.x", art.supports[*i].effector), val),
            Var::Swivel(i) => put(&format!("{}:swivel", art.supports[*i].effector), val),
            Var::Trunk => put(&format!("{}:bend", art.trunk().unwrap_or("")), val),
        }
    }
    let dense = s.dense(&x);
    for (i, sup) in art.supports.iter().enumerate() {
        if let Some(k) = s.pos_y[i] {
            let touching = matches!(eff.state[i], SupportState::Planted | SupportState::Resting);
            if touching || eff.state[i] == SupportState::Free {
                put(&format!("{}:pos.y", sup.effector), dense.0[k]);
            }
        }
    }

    let supports: Vec<_> = art
        .supports
        .iter()
        .enumerate()
        .map(|(i, sup)| {
            let r = &m.supports[i];
            RealisedSupport {
                support: sup.effector.clone(),
                state: eff.state[i],
                position: d.target[i].to_array(),
                fore_aft_len: r.fore_aft_len,
                lateral_len: r.lateral_len,
                reach_ratio: r.reach_ratio,
                load: r.load,
            }
        })
        .collect();
    let rests: Vec<_> = posture
        .rests
        .iter()
        .filter_map(|r| {
            let reading = m.rest(&r.id)?;
            Some(RealisedRest {
                id: r.id.clone(),
                centre: reading.centre,
                clearance_len: reading.clearance_len,
                required: r.required,
                touching: reading.touching,
            })
        })
        .collect();

    // Reasons.
    for (k, rest) in eff.rests.iter().enumerate() {
        let c = d.rest.get(k).copied().unwrap_or(1.0);
        let tol = rest.tolerance_len;
        let el = format!("posture {name} rest {}", rest.id);
        if c > tol {
            reasons.push(
                Reason::new(el, ReasonKind::RestNotTouching, c, format!("patch is {c:.3} L above the ground, tolerance {tol:.3} L"))
                    .remedy(format!("move rest {}.offset_len.y by {:.3}", rest.id, -c)),
            );
        } else if c < -tol {
            reasons.push(Reason::new(el, ReasonKind::RestPenetrating, -c, format!("patch is {:.3} L below the ground", -c)));
        }
    }
    for (i, sup) in art.supports.iter().enumerate() {
        let touching = matches!(eff.state[i], SupportState::Planted | SupportState::Resting);
        let el = format!("posture {name} support {}", sup.effector);
        if touching && d.contact[i] > REACH_ERR_LEN {
            reasons.push(
                Reason::new(
                    el.clone(),
                    ReasonKind::ReachExceeded,
                    d.contact[i],
                    format!("the limb stops {:.3} L short of its place on the ground (length or joint limits)", d.contact[i]),
                )
                .remedy("lower the body, move the support's placement band toward the hip, or relax the limb's reach band"),
            );
        }
        if let Some((ratio, lo, hi, dist)) = d.reach[i] {
            if ratio > hi + ACCEPT {
                reasons.push(Reason::new(
                    el.clone(),
                    ReasonKind::ReachExceeded,
                    (dist - hi * sup.reach_max) / l,
                    format!("reach ratio {ratio:.3} is above {hi:.3}"),
                ));
            } else if ratio < lo - ACCEPT {
                reasons.push(Reason::new(
                    el.clone(),
                    ReasonKind::ReachBelowMin,
                    (lo * sup.reach_max - dist) / l,
                    format!("reach ratio {ratio:.3} is below {lo:.3}"),
                ));
            }
        }
        if d.place_excess[i] > ACCEPT {
            reasons.push(Reason::new(el.clone(), ReasonKind::BandViolated, d.place_excess[i], "placement band missed"));
        }
        let want = eff.state[i];
        let got = m.supports[i].state;
        if eff.named[i] && got != want {
            reasons.push(Reason::new(
                el,
                ReasonKind::BandViolated,
                0.0,
                format!(
                    "the support measures {got:?} (load {:.3}, touching {}, reach ratio {:.2}) where the posture wants {want:?}",
                    m.supports[i].load, m.supports[i].touching, m.supports[i].reach_ratio
                ),
            ));
        }
    }
    let band = |kind: &str, excess_v: f32, scale: f32, detail: String, reasons: &mut Vec<Reason>| {
        if excess_v > ACCEPT {
            reasons.push(Reason::new(format!("posture {name} body {kind}"), ReasonKind::BandViolated, excess_v * scale, detail));
        }
    };
    band("height", d.height_excess, art.body.height / l, format!("body height {:.3} of bind", m.body_height), &mut reasons);
    band("fore_aft_len", d.fore_aft_excess, 1.0, format!("body fore-aft {:.3} L", m.fore_aft_len), &mut reasons);
    band("pitch_deg", d.pitch_excess, std::f32::consts::PI / 180.0, format!("pitch {:.1} deg", m.pitch_deg), &mut reasons);
    band("roll_deg", d.roll_excess, std::f32::consts::PI / 180.0, format!("roll {:.1} deg", m.roll_deg), &mut reasons);
    if eff.stable && d.balance_deficit > ACCEPT {
        reasons.push(Reason::new(
            format!("posture {name}"),
            ReasonKind::Unbalanced,
            d.balance_deficit,
            format!("the centre of mass is {:.3} L inside the loaded contacts, {:.3} L is required", m.balance_margin_len, BALANCE_MARGIN_LEN),
        ));
    }
    for st in posture.supports.iter().enumerate().map(|(bi, b)| (b, ctx.resolved_posture(name).map(|r| r.support_bands[bi].clone()).unwrap_or_default())) {
        let (b, ix) = st;
        let n = ix.iter().filter(|&&i| m.supports[i].state == b.state).count() as u32;
        if n < b.count[0] || n > b.count[1] {
            reasons.push(Reason::new(
                format!("posture {name} supports `{}`", b.select),
                ReasonKind::BandViolated,
                0.0,
                format!("{n} of the selected supports measure {:?}, the band wants {}..{}", b.state, b.count[0], b.count[1]),
            ));
        }
    }

    let residuals = RealiseResiduals {
        rest_len: d.rest.iter().map(|c| c.abs()).fold(0.0, f32::max),
        reach: d.reach.iter().flatten().map(|(ratio, lo, hi, _)| excess(*ratio, [*lo, *hi])).fold(0.0, f32::max),
        bands: d
            .height_excess
            .max(d.fore_aft_excess)
            .max(d.pitch_excess / 30.0)
            .max(d.roll_excess / 30.0)
            .max(d.place_excess.iter().copied().fold(0.0, f32::max)),
        balance_len: d.balance_deficit,
        contact_len: d.contact.iter().copied().fold(0.0, f32::max),
        iterations: ITERATIONS,
        self_penetration_len: {
            let model = match &s.collide {
                Some((m, _)) => m.clone(),
                None => thrum_gen_rig::CollisionModel::new(art, ctx.rig, &thrum_gen_rig::CollideOptions::default()),
            };
            let mut expanded = dense.clone();
            expand_attitudes_dense(&ctx.plan, &mut expanded);
            let solved = solve_pose_planned(&ctx.plan, ctx.rig, &expanded, &SolveOptions::default(), &mut SolveScratch::new());
            let w = model.world(ctx.rig, &solved.pose);
            model.contacts(&w, 0.0, None).iter().map(|c| c.over.max(0.0)).fold(0.0, f32::max) / l
        },
    };
    let body = RealisedBody {
        move_x: s.vars.iter().position(|v| *v == Var::MoveX).map_or(0.0, |k| x[k] as f32),
        move_y: s.vars.iter().position(|v| *v == Var::MoveY).map_or(0.0, |k| x[k] as f32),
        move_z: s.vars.iter().position(|v| *v == Var::MoveZ).map_or(0.0, |k| x[k] as f32),
        pitch_deg: s.vars.iter().position(|v| *v == Var::Pitch).map_or(0.0, |k| x[k] as f32),
        roll_deg: s.vars.iter().position(|v| *v == Var::Roll).map_or(0.0, |k| x[k] as f32),
    };
    let mut measured = e.measured.clone();
    measured.control = control.iter().map(|(k, v)| (k.clone(), *v)).collect();
    Attempt { realised: RealisedPosture { posture: posture.id.clone(), root: s.root, control, body, supports, rests, residuals, measured }, reasons }
}
