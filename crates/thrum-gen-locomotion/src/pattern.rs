//! Gait patterns on girdles (docs/locomotion.md section 3.1 to 3.3): the per-pattern constants,
//! the Froude interpolation of `auto`, phases from the girdle structure, stride, cadence and duty.

use crate::types::{frac, lerp, G};
use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_2;
use thrum_gen_core::Side;
use thrum_gen_motion::Style;
use thrum_gen_rig::Articulation;

/// Named legged patterns, in the order `modes` lists them.
pub const LEGGED_MODES: [&str; 5] = ["walk", "trot", "run", "pace", "bound"];

/// Froude numbers of the `auto` bands: walk below the first, trot between the second and third,
/// run above the fourth, linear interpolation in the gaps.
const FR_WALK: f32 = 0.4;
const FR_TROT_LO: f32 = 0.6;
const FR_TROT_HI: f32 = 2.2;
const FR_RUN: f32 = 2.6;

/// Neutral value of the `asymmetry` style key; only the difference from it acts.
pub const ASYMMETRY_NEUTRAL: f32 = 0.3;
/// Phase offset of right supports per unit of asymmetry above neutral, cycles.
pub const ASYMMETRY_PHASE: f32 = 0.04;
/// Lateral (outward) and forward offset of left footholds per unit of asymmetry, in `L`.
pub const ASYMMETRY_PLACE: f32 = 0.04;
/// Lateral offset of every support per unit of `gait.stance_width`, in `L` (the attitude's rate).
pub const STANCE_WIDTH_LEN: f32 = 0.15;

/// The numbers of one pattern. `duty` is the table value with the heft term applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pattern {
    pub lag: f32,
    pub pair: f32,
    pub stride_k: f32,
    pub cycle_c: f32,
    pub duty: f32,
    pub bounce: f32,
    /// 0 for walking patterns, 1 for a run: the forward lean of a run.
    pub run: f32,
}

impl Pattern {
    fn mix(a: Pattern, b: Pattern, t: f32) -> Pattern {
        Pattern {
            lag: lerp(a.lag, b.lag, t),
            pair: lerp(a.pair, b.pair, t),
            stride_k: lerp(a.stride_k, b.stride_k, t),
            cycle_c: lerp(a.cycle_c, b.cycle_c, t),
            duty: lerp(a.duty, b.duty, t),
            bounce: lerp(a.bounce, b.bounce, t),
            run: lerp(a.run, b.run, t),
        }
    }
}

/// The pattern `name` for a body with `girdles` girdles and `heft`.
pub(crate) fn named_pattern(name: &str, girdles: usize, heft: f32) -> Option<Pattern> {
    let one = girdles <= 1;
    let n = girdles.max(1) as f32;
    // (lag, pair, stride/L, cycle c, duty one girdle, duty several, bounce, run)
    type DutyRow = (f32, f32, f32, f32);
    let (lag, pair, stride_k, cycle_c, d1, dn, bounce, run): (f32, f32, f32, f32, DutyRow, DutyRow, f32, f32) = match name {
        "walk" => (1.0 / (2.0 * n), 0.5, 0.9, 3.4, (0.60, 0.04, 0.50, 0.75), (0.65, 0.04, 0.55, 0.80), 1.0, 0.0),
        "trot" => (0.5, 0.5, 1.25, 2.8, (0.45, 0.02, 0.40, 0.55), (0.52, 0.015, 0.50, 0.58), 1.2, 0.0),
        "run" => (0.5, 0.5, 1.6, 2.2, (0.38, 0.02, 0.25, 0.48), (0.40, 0.02, 0.28, 0.50), 1.5, 1.0),
        "pace" => (0.0, 0.5, 1.1, 3.0, (0.55, 0.02, 0.45, 0.65), (0.55, 0.02, 0.45, 0.65), 1.0, 0.0),
        "bound" => (0.5, 0.0, 1.5, 2.4, (0.40, 0.02, 0.28, 0.50), (0.40, 0.02, 0.28, 0.50), 1.6, 0.5),
        _ => return None,
    };
    let (base, per_heft, lo, hi) = if one { d1 } else { dn };
    Some(Pattern { lag, pair, stride_k, cycle_c, duty: (base + per_heft * heft).clamp(lo, hi), bounce, run })
}

/// `heft = log2(mass / (250 L^3))` clamped to `-2..2` (0 without a mass).
pub(crate) fn heft(art: &Articulation) -> f32 {
    let l = art.reference_length;
    if art.mass_kg.is_finite() && art.mass_kg > 0.0 && l > 0.0 {
        (art.mass_kg / (250.0 * l * l * l)).log2().clamp(-2.0, 2.0)
    } else {
        0.0
    }
}

/// The direction factor `d(theta_rel)` of non-forward travel (section 4).
pub(crate) fn direction_factor(theta_rel: f32) -> f32 {
    let t = theta_rel.abs().min(std::f32::consts::PI);
    if t <= FRAC_PI_2 {
        1.0 - 0.5 * t / FRAC_PI_2
    } else {
        0.5 + 0.15 * (t - FRAC_PI_2) / FRAC_PI_2
    }
}

/// One support as the planner sees it.
#[derive(Clone, Debug)]
pub(crate) struct SupInfo {
    pub effector: String,
    /// Rank of its girdle from the rear, 0 for the rear girdle.
    pub girdle: usize,
    /// `+1` left, `-1` right, `0` unpaired.
    pub side: f32,
    /// 0 for the left (or unpaired) support of a girdle, 1 for the right.
    pub side_index: f32,
    /// Model space (the root frame at bind).
    pub rest: [f32; 3],
    pub attach: [f32; 3],
    pub reach_max: f32,
    /// Share of `reach_max` a planted support may use: 0.97, or a little more than the rest
    /// pose needs when the leg is nearly straight at rest.
    pub reach_use: f32,
    /// Attachment-to-rest distance over `reach_max` at bind.
    pub rest_ratio: f32,
}

/// The supports of a body grouped by girdle.
#[derive(Clone, Debug)]
pub(crate) struct Topology {
    pub supports: Vec<SupInfo>,
    pub girdles: usize,
    /// Index of the reference support: the rear-most left one.
    pub reference: usize,
}

impl Topology {
    pub fn of(art: &Articulation) -> Topology {
        let mut ranks: Vec<(f32, u32)> = art.girdles.iter().map(|g| (g.station, g.index)).collect();
        ranks.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let rank_of = |gi: u32| ranks.iter().position(|r| r.1 == gi).unwrap_or(0);
        let supports: Vec<SupInfo> = art
            .supports
            .iter()
            .map(|s| {
                let side = match s.side {
                    Side::Left => 1.0,
                    Side::Right => -1.0,
                    Side::Center => 0.0,
                };
                SupInfo {
                    effector: s.effector.clone(),
                    girdle: rank_of(s.girdle),
                    side,
                    side_index: if side < 0.0 { 1.0 } else { 0.0 },
                    rest: s.rest,
                    attach: s.attach,
                    reach_max: s.reach_max,
                    rest_ratio: crate::footfall::rest_ratio(s),
                    reach_use: crate::footfall::reach_use(crate::footfall::rest_ratio(s)),
                }
            })
            .collect();
        let girdles = supports.iter().map(|s| s.girdle + 1).max().unwrap_or(0).max(ranks.len().min(supports.len()));
        let rear = supports.iter().map(|s| s.girdle).min().unwrap_or(0);
        let reference = supports.iter().position(|s| s.girdle == rear && s.side > 0.0).or_else(|| supports.iter().position(|s| s.girdle == rear)).unwrap_or(0);
        Topology { supports, girdles: girdles.max(1), reference }
    }

    pub fn index(&self, effector: &str) -> Option<usize> {
        self.supports.iter().position(|s| s.effector == effector)
    }
}

/// The resolved gait of a legged plan: a named pattern or the Froude-following `auto`, with the
/// gait parameters and style keys that shape stride, duty and phase.
#[derive(Clone, Debug)]
pub(crate) struct GaitSpec {
    pub mode: String,
    pub auto: bool,
    named: Option<Pattern>,
    walk: Pattern,
    trot: Pattern,
    run: Pattern,
    pub l: f32,
    pub heft: f32,
    /// `gait.stride_scale * Style.stride * (1 - 0.05 heft)`.
    pub stride_mult: f32,
    duty_scale: f32,
    weight: f32,
    /// Per support: `gait.phase.<support>` plus the asymmetry offset, cycles.
    pub phase_extra: Vec<f32>,
    pub girdles: usize,
    pub topo: Topology,
    /// Mean horizontal distance of the rest contacts from the root, metres: the lever of a turn.
    pub turn_radius: f32,
}

impl GaitSpec {
    pub fn new(art: &Articulation, mode: &str, gait: &BTreeMap<String, f32>, style: &Style) -> Option<GaitSpec> {
        let topo = Topology::of(art);
        let girdles = topo.girdles;
        let heft = heft(art);
        let auto = mode == "auto";
        let named = if auto { None } else { Some(named_pattern(mode, girdles, heft)?) };
        let walk = named_pattern("walk", girdles, heft)?;
        let trot = named_pattern("trot", girdles, heft)?;
        let run = named_pattern("run", girdles, heft)?;
        let param = |k: &str, d: f32| gait.get(k).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let asym = style.value("asymmetry") - ASYMMETRY_NEUTRAL;
        let phase_extra =
            topo.supports.iter().map(|s| param(&format!("phase.{}", s.effector), 0.0) + if s.side < 0.0 { ASYMMETRY_PHASE * asym } else { 0.0 }).collect();
        Some(GaitSpec {
            mode: mode.to_string(),
            auto,
            named,
            walk,
            trot,
            run,
            l: art.reference_length.max(1e-3),
            heft,
            stride_mult: (param("stride_scale", 1.0) * style.value("stride") * (1.0 - 0.05 * heft)).max(1e-3),
            duty_scale: param("duty", 1.0),
            weight: style.value("weight"),
            phase_extra,
            girdles,
            turn_radius: {
                let n = topo.supports.len().max(1) as f32;
                topo.supports.iter().map(|s| s.rest[0].hypot(s.rest[2])).sum::<f32>() / n
            },
            topo,
        })
    }

    /// Froude number of a speed.
    pub fn froude(&self, v: f32) -> f32 {
        v * v / (G * self.l)
    }

    /// The pattern at Froude number `fr`.
    pub fn pattern(&self, fr: f32) -> Pattern {
        if let Some(p) = self.named {
            return p;
        }
        if fr <= FR_WALK {
            self.walk
        } else if fr < FR_TROT_LO {
            Pattern::mix(self.walk, self.trot, (fr - FR_WALK) / (FR_TROT_LO - FR_WALK))
        } else if fr <= FR_TROT_HI {
            self.trot
        } else if fr < FR_RUN {
            Pattern::mix(self.trot, self.run, (fr - FR_TROT_HI) / (FR_RUN - FR_TROT_HI))
        } else {
            self.run
        }
    }

    /// The named pattern nearest to the gait at `fr`.
    pub fn pattern_name(&self, fr: f32) -> String {
        if !self.auto {
            return self.mode.clone();
        }
        let mid_walk = 0.5 * (FR_WALK + FR_TROT_LO);
        let mid_run = 0.5 * (FR_TROT_HI + FR_RUN);
        if fr < mid_walk {
            "walk"
        } else if fr < mid_run {
            "trot"
        } else {
            "run"
        }
        .to_string()
    }

    /// Stride for forward travel at `fr`, metres.
    pub fn stride(&self, fr: f32) -> f32 {
        self.pattern(fr).stride_k * self.l * self.stride_mult
    }

    /// Natural cycle time at `fr`, limited to `0.2..4 s`.
    pub fn cycle_natural(&self, fr: f32) -> f32 {
        (self.pattern(fr).cycle_c * (self.l / G).sqrt()).clamp(0.2, 4.0)
    }

    /// Natural speed of the mode: the stride over the natural cycle (the walk's under `auto`).
    pub fn natural_speed(&self) -> f32 {
        let p = self.named.unwrap_or(self.walk);
        let cycle = (p.cycle_c * (self.l / G).sqrt()).clamp(0.2, 4.0);
        p.stride_k * self.l * self.stride_mult / cycle
    }

    /// The step-frequency floor while the root translates or turns.
    pub fn f_min(&self, fr: f32) -> f32 {
        0.35 / self.cycle_natural(fr)
    }

    /// Duty at `fr` (read per support at touch-down).
    pub fn duty(&self, fr: f32) -> f32 {
        (self.pattern(fr).duty * self.duty_scale + 0.05 * self.weight).clamp(0.05, 0.95)
    }

    /// Touch-down phase of support `i` relative to the reference support at `fr`, `0..1`.
    pub fn phase(&self, i: usize, fr: f32) -> f32 {
        let p = self.pattern(fr);
        let rel = |j: usize| {
            let sj = &self.topo.supports[j];
            p.lag * sj.girdle as f32 + p.pair * sj.side_index + self.phase_extra[j]
        };
        frac(rel(i) - rel(self.topo.reference))
    }

    /// Touch-down phase of support `i` under the walk pattern (turning in place).
    pub fn phase_walk(&self, i: usize) -> f32 {
        let p = self.walk;
        let rel = |j: usize| {
            let sj = &self.topo.supports[j];
            p.lag * sj.girdle as f32 + p.pair * sj.side_index + self.phase_extra[j]
        };
        frac(rel(i) - rel(self.topo.reference))
    }

    /// Support indices in pattern order at `fr`: by phase, then girdle, then side.
    pub fn order(&self, fr: f32) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.topo.supports.len()).collect();
        let key = |i: usize| {
            let ph = if i == self.topo.reference { -1.0 } else { self.phase(i, fr) };
            (ph, self.topo.supports[i].girdle, self.topo.supports[i].side_index)
        };
        idx.sort_by(|&a, &b| {
            let (pa, ga, sa) = key(a);
            let (pb, gb, sb) = key(b);
            pa.total_cmp(&pb).then(ga.cmp(&gb)).then(sa.total_cmp(&sb)).then(a.cmp(&b))
        });
        idx
    }
}
