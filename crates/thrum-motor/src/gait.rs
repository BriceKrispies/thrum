//! Gait model: the biomechanical scaling laws that choose a gait, its stride, cadence, duty
//! factor, per-foot footfall phases and suspensions from the body's own proportions (WG-4807).
//!
//! Everything is a function of the Froude number `Fr = v^2 / (g L)`, where `L` is the leg
//! length (hip height) and `v` the travel speed. Nothing is authored per creature.
//!
//! Quadrupeds use the four gaits of `assets/research/quadruped_gaits.json` (WG-4810, summarised
//! in `docs/research/quadruped-motion.md`). Each gait gives every foot a touch-down phase, as a
//! fraction of the stride with the left hind foot LH = 0 (`gaits.<gait>.phase_offsets.typical`),
//! a duty factor and its suspensions. The suspensions are not written down: they follow from the
//! phases and the duty factor, and come out at the timings the JSON states
//! (`gaits.<gait>.suspension.timing`). Between the bands the per-foot phases are blended on the
//! circle, so the footfalls move continuously from one gait to the next.
//!
//! Gait bands (JSON `transitions` and `gaits.*.froude_band`):
//! * walk to trot at Fr 0.35 (`transitions.walk_to_trot`, horses, Griffin et al. 2004);
//! * trot to canter at Fr 1.5, the lower edge of `gaits.canter.froude_band` (an estimate);
//! * canter to gallop at Fr 2.5, the middle of `transitions.trot_to_gallop` [2.0, 3.0].
//!
//! The fast gallop is the rotary gallop (`gaits.rotary_gallop`), not the transverse one. Dogs
//! use the rotary gallop at high relative speed (`transverse_gallop` and `rotary_gallop`
//! `froude_band_note`, Biancardi and Minetti 2012), and it is the only dog gait in which every
//! sequence had a suspension (`rotary_gallop.suspension.note`, Maes et al. 2008). At the top
//! speed of a creature (Fr 4) the transverse dog fit gives a duty factor of 0.33, which leaves
//! almost no flight; the rotary row gives two suspensions per stride. The transverse row is
//! kept in `PHASES` as the lower-speed alternative, unused.
//!
//! Bipeds keep the vendored walk and run (`crates/thrum-gen-locomotion/src/pattern.rs`): two
//! feet half a cycle apart, with the walk-run band at Fr 0.5.
use std::f32::consts::TAU;
use thrum_core::math::smoothstep;

/// Gravity (m/s^2), the same value the backflip ballistics use.
pub const GRAVITY: f32 = 9.81;
/// Relative stride length `lambda / L = STRIDE_K * Fr^STRIDE_EXP` (`relative_stride_formula`
/// in the JSON, Alexander 1976; Alexander and Jayes 1983).
pub const STRIDE_K: f32 = 2.3;
pub const STRIDE_EXP: f32 = 0.3;
/// Longest distance (in leg lengths) a planted foot may travel under the body in one stance.
pub const MAX_STANCE_SWEEP: f32 = 0.65;
/// Stride period bounds (s). Outside these a cadence is not a gait.
pub const PERIOD_MIN: f32 = 0.2;
pub const PERIOD_MAX: f32 = 1.6;
/// Hip height (m) of the dogs behind the duty-factor fits. The JSON gives the speed where a
/// dog's duty factor falls below one half (`transitions.duty_below_half`: Fr 0.7 at 2.0 m/s),
/// so h = v^2 / (g Fr) = 0.58. The dog fits are written in speed, `ln v = ln(Fr g h) / 2`.
pub const DOG_HIP_M: f32 = 0.58;
/// Quadruped duty factors without a fit in speed: `gaits.walk.duty_factor.typical` and
/// `gaits.rotary_gallop.duty_factor.typical`. The rotary dog fit (1.008 - 0.357 ln v) was
/// measured at 8 to 10 m/s, far above this band, and its values there leave the stated range.
pub const WALK_DUTY: f32 = 0.62;
pub const GALLOP_DUTY: f32 = 0.23;
/// Biped rows: the vendored walk and run duty factors.
pub const BIPED_WALK_DUTY: f32 = 0.60;
pub const BIPED_RUN_DUTY: f32 = 0.38;
/// Biped walk-run Froude number (Alexander). The JSON's 0.35 is for quadrupeds only
/// (`transitions.walk_to_trot.note`).
pub const BIPED_RUN_FR: f32 = 0.5;
/// Cycle samples used to find the suspensions.
const SAMPLES: usize = 96;
/// Gait names of a quadruped, in order of rising speed.
pub const QUAD_NAMES: [&str; 4] = ["walk", "trot", "canter", "gallop"];
/// Gait names of a biped.
pub const BIPED_NAMES: [&str; 2] = ["walk", "run"];

/// Foot slots of a quadruped, in the order of the rows of [`PHASES`].
const LF: usize = 0;
const RF: usize = 1;
const LH: usize = 2;
const RH: usize = 3;

/// Touch-down phase of each foot (cycle fraction; LH = 0) in the order LF, RF, LH, RH, for
/// walk, trot, canter and the rotary gallop. The transverse gallop row
/// (`gaits.transverse_gallop.phase_offsets.typical`: LF 0.46, RF 0.17, LH 0, RH 0.80) is not
/// used; see the module notes.
const PHASES: [[f32; 4]; 4] = [
    // walk, lateral sequence: gaits.walk.phase_offsets.typical
    [0.25, 0.75, 0.0, 0.5],
    // trot, diagonal pairs: gaits.trot.phase_offsets.typical
    [0.5, 0.0, 0.0, 0.5],
    // canter, left lead: gaits.canter.phase_offsets.typical (RH, then LH and RF, then LF)
    [0.27, 0.0, 0.0, 0.68],
    // rotary gallop, left fore and right hind leads: gaits.rotary_gallop.phase_offsets.typical
    [0.65, 0.47, 0.0, 0.15],
];

/// The gait bands and the continuous-blend settings, read from the motor parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bands {
    /// Froude number where walk gives way to trot (quadruped) or to a run (biped).
    pub walk_trot: f32,
    /// Froude number where trot gives way to canter.
    pub trot_canter: f32,
    /// Froude number where canter gives way to gallop.
    pub canter_gallop: f32,
    /// Width (in Froude units) over which one gait blends into the next.
    pub blend: f32,
    /// Froude units a speed must cross beyond a band edge before the reported gait changes.
    pub hysteresis: f32,
    /// Multiplier on every duty factor.
    pub duty_scale: f32,
    /// Multiplier on the Alexander stride length.
    pub stride_scale: f32,
    /// Most strides per second, for readable motion: a faster cadence is turned into longer,
    /// floatier strides (a stance cannot sweep further, so the extra length is time in the air).
    pub max_stride_hz: f32,
}

/// One aerial phase of the cycle, when no foot is on the ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    /// Cycle phase at the middle of the flight.
    pub centre: f32,
    /// +1 when the flight follows a hind foot leaving the ground (extended flight), -1 when it
    /// follows a fore foot (gathered flight). `gaits.rotary_gallop.suspension.timing`.
    pub sign: f32,
    /// Share of the cycle in flight.
    pub frac: f32,
}

/// The gait at one speed: blend weights, cadence, footfall phases and suspensions.
#[derive(Clone, Debug, PartialEq)]
pub struct GaitSample {
    /// Whether the rig is a biped (walk and run) rather than a quadruped (four gaits).
    pub biped: bool,
    /// Index of the reported gait into [`QUAD_NAMES`] or [`BIPED_NAMES`], with hysteresis.
    pub label: usize,
    /// Continuous blend weights, walk, trot, canter, gallop (biped: walk, run, 0, 0).
    pub weights: [f32; 4],
    /// Froude number of the travel speed.
    pub fr: f32,
    /// Duty factor of the blended gait (share of the cycle each foot is on the ground).
    pub duty: f32,
    /// Stride length (m): the distance covered in one full cycle.
    pub stride: f32,
    /// Stride period (s): the time of one full cycle.
    pub period: f32,
    /// Touch-down phase of each leg, relative to the reference leg (LH), in cycles, `0..1`.
    pub offsets: Vec<f32>,
    /// Share of the cycle in which no foot is on the ground (all suspensions together).
    pub air_frac: f32,
    /// The suspensions of the cycle, in order of phase.
    pub flights: Vec<Flight>,
    /// Cycle phase at the middle of the longest suspension (0 when there is none).
    pub flight_centre: f32,
    /// Weight of the motion-capture reference (canter and gallop, WG-4959): how much of the
    /// timing and of the body's motion through the stride comes from [`crate::reference`].
    pub reference: f32,
    /// Cycle phase (relative to the reference leg) of the reference's origin, the right hind
    /// touch-down.
    pub ref_origin: f32,
}

/// Froude number of a travel speed for a leg length.
pub fn fr_of(speed: f32, leg_len: f32) -> f32 {
    speed * speed / (GRAVITY * leg_len.max(1e-3))
}

/// Lowest duty factor of a gallop at top speed; below it the feet barely touch and the run
/// reads as floating (rotary gallop typical duty, `gaits.rotary_gallop.duty_factor.typical`).
pub const MIN_FAST_DUTY: f32 = 0.22;

/// Top speed (m/s) from the body: `v_max = sqrt(Fr_max g L)`, but no faster than a gallop at
/// the readable cadence `max_stride_hz` can go with a stance of `MAX_STANCE_SWEEP` leg lengths
/// at `MIN_FAST_DUTY`; scaled by `multiplier`. Small bodies are limited by the cadence.
pub fn top_speed(froude_max: f32, leg_len: f32, multiplier: f32, max_stride_hz: f32) -> f32 {
    let froude = (froude_max.max(0.0) * GRAVITY * leg_len.max(0.0)).sqrt();
    let cadence = max_stride_hz.max(0.5) * MAX_STANCE_SWEEP * leg_len.max(0.0) / MIN_FAST_DUTY;
    multiplier * froude.min(cadence)
}

/// Name of a gait label.
pub fn name(biped: bool, label: usize) -> &'static str {
    if biped {
        BIPED_NAMES[label.min(BIPED_NAMES.len() - 1)]
    } else {
        QUAD_NAMES[label.min(QUAD_NAMES.len() - 1)]
    }
}

/// Trot duty factor. maes2008 fits `DF = 0.635 - 0.203 ln v` for dogs; with `ln v = ln(Fr g h) / 2`
/// it is a function of Froude number only. Clamped to `gaits.trot.duty_factor.range`.
pub fn trot_duty(fr: f32) -> f32 {
    (0.635 - 0.1015 * (fr.max(1e-3) * GRAVITY * DOG_HIP_M).ln()).clamp(0.33, 0.51)
}

/// Canter duty factor. robilliard2007 measured a horse canter at 0.37 at 5 m/s and 0.31 at
/// 8 m/s, a slope of -0.064 per unit of ln Fr. It is anchored at the typical 0.35 at Fr 2.1, the
/// middle of the canter band. Clamped to `gaits.canter.duty_factor.range`.
pub fn canter_duty(fr: f32) -> f32 {
    (0.35 - 0.064 * (fr.max(1e-3) / 2.1).ln()).clamp(0.30, 0.37)
}

/// Smooth step from 0 to 1 across the band edge `edge`, `width` Froude units wide.
fn past(fr: f32, edge: f32, width: f32) -> f32 {
    smoothstep(edge - 0.5 * width, edge + 0.5 * width, fr)
}

/// The discrete gait with hysteresis: it changes only when the speed is `hyst` beyond an
/// edge, so a speed hovering on a band edge does not flicker between two names.
fn hysteresis(prev: usize, fr: f32, edges: &[f32], hyst: f32) -> usize {
    let mut k = prev.min(edges.len());
    while k < edges.len() && fr > edges[k] + hyst {
        k += 1;
    }
    while k > 0 && fr < edges[k - 1] - hyst {
        k -= 1;
    }
    k
}

/// Side index of a leg: 0 for the left (or unpaired) side, 1 for the right.
fn side_index(side_sign: f32) -> f32 {
    if side_sign < 0.0 {
        1.0
    } else {
        0.0
    }
}

/// Quadruped foot slot of a leg from its girdle (0 is the rear pair) and side sign.
fn slot_of(girdle: usize, side_sign: f32) -> usize {
    let left = side_sign >= 0.0;
    match (girdle == 0, left) {
        (true, true) => LH,
        (true, false) => RH,
        (false, true) => LF,
        (false, false) => RF,
    }
}

/// Phases relative to the reference leg: the rear-most left leg, as in the vendored planner
/// (LH in the quadruped tables, so the tables and the reference agree).
fn relative_to_reference(legs: &[(usize, f32)], raw: &[f32]) -> Vec<f32> {
    let reference = legs.iter().enumerate().min_by_key(|(i, l)| (l.0, (l.1 < 0.0) as usize, *i)).map(|(i, _)| i).unwrap_or(0);
    let base = raw.get(reference).copied().unwrap_or(0.0);
    raw.iter().map(|r| (r - base).rem_euclid(1.0)).collect()
}

/// The suspensions of a cycle: runs of phases in which every foot is in its swing. A foot is
/// on the ground from its touch-down phase `o` for `duty` of the cycle.
fn flights_of(legs: &[(usize, f32)], offsets: &[f32], duty: f32) -> Vec<Flight> {
    if offsets.is_empty() {
        return Vec::new();
    }
    let air: Vec<bool> = (0..SAMPLES)
        .map(|k| {
            let th = k as f32 / SAMPLES as f32;
            offsets.iter().all(|o| (th - o).rem_euclid(1.0) >= duty)
        })
        .collect();
    if air.iter().all(|a| !a) || air.iter().all(|a| *a) {
        return Vec::new();
    }
    // Scan from a sample with a foot on the ground, so no flight is split at the wrap.
    let start = air.iter().position(|a| !a).unwrap_or(0);
    let mut out = Vec::new();
    let mut j = 0;
    while j < SAMPLES {
        if !air[(start + j) % SAMPLES] {
            j += 1;
            continue;
        }
        let j0 = j;
        while j < SAMPLES && air[(start + j) % SAMPLES] {
            j += 1;
        }
        let frac = (j - j0) as f32 / SAMPLES as f32;
        let th0 = ((start + j0) % SAMPLES) as f32 / SAMPLES as f32;
        // The foot that lifted last ended its stance where the flight starts.
        let (mut best, mut who) = (f32::MAX, 0usize);
        for (i, o) in offsets.iter().enumerate() {
            let end = (o + duty).rem_euclid(1.0);
            let d = (end - th0).rem_euclid(1.0);
            let d = d.min(1.0 - d);
            if d < best {
                best = d;
                who = i;
            }
        }
        let sign = if legs[who].0 == 0 { 1.0 } else { -1.0 };
        out.push(Flight { centre: (th0 + 0.5 * frac).rem_euclid(1.0), sign, frac });
    }
    out
}

/// The gait at a speed for a rig.
///
/// `legs` holds `(girdle rank from the rear, side sign)` per leg; `speed` is the travel speed,
/// `foot_speed` the speed the feet must keep up with (the travel speed, or more when turning),
/// and `prev_label` the reported gait of the last tick.
impl GaitSample {
    /// Share of the cycle with at least one foot on the ground, from the footfall phases and the
    /// duty factor.
    pub fn support_share(&self) -> f32 {
        if self.offsets.is_empty() {
            return 1.0;
        }
        let n = 64;
        let down = (0..n)
            .filter(|k| {
                let ph = *k as f32 / n as f32;
                self.offsets.iter().any(|o| (ph - o).rem_euclid(1.0) < self.duty)
            })
            .count();
        (down as f32 / n as f32).max(0.05)
    }
}

pub fn sample(legs: &[(usize, f32)], speed: f32, leg_len: f32, foot_speed: f32, bands: &Bands, prev_label: usize) -> GaitSample {
    let fr = fr_of(speed, leg_len);
    let biped = legs.len() <= 2;
    let width = bands.blend.max(1e-3);
    let (weights, label, mut duty, offsets) = if biped {
        let run = past(fr, BIPED_RUN_FR, width);
        let label = hysteresis(prev_label, fr, &[BIPED_RUN_FR], bands.hysteresis);
        let duty = ((1.0 - run) * BIPED_WALK_DUTY + run * BIPED_RUN_DUTY) * bands.duty_scale;
        let raw: Vec<f32> = legs.iter().map(|l| 0.5 * side_index(l.1)).collect();
        ([1.0 - run, run, 0.0, 0.0], label, duty, relative_to_reference(legs, &raw))
    } else {
        // Cumulative progress past each band edge, kept non-increasing so every weight is
        // non-negative and the four weights sum to one.
        let a = past(fr, bands.walk_trot, width);
        let b = past(fr, bands.trot_canter, width).min(a);
        let c = past(fr, bands.canter_gallop, width).min(b);
        let weights = [1.0 - a, a - b, b - c, c];
        let label = hysteresis(prev_label, fr, &[bands.walk_trot, bands.trot_canter, bands.canter_gallop], bands.hysteresis);
        // The canter and gallop take their duty factor and footfalls from the motion-capture
        // reference (WG-4959); walk and trot keep the published tables.
        let refg = crate::reference::reference();
        let duties = [WALK_DUTY, trot_duty(fr), refg.duty(fr), refg.duty(fr)];
        let duty = (weights.iter().zip(duties).map(|(w, d)| w * d).sum::<f32>() * bands.duty_scale).clamp(0.2, 0.9);
        // Each foot's phase is the circular mean of the four gaits' phases, weighted by the
        // blend, so the footfalls move continuously from one gait to the next.
        let raw: Vec<f32> = legs
            .iter()
            .map(|&(g, sg)| {
                let slot = slot_of(g, sg);
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for (k, w) in weights.iter().enumerate() {
                    if *w > 0.0 {
                        let ph = if k >= 2 { refg.touchdown(fr, slot) } else { PHASES[k][slot] };
                        let x = TAU * ph;
                        re += w * x.cos();
                        im += w * x.sin();
                    }
                }
                im.atan2(re) / TAU
            })
            .collect();
        (weights, label, duty, relative_to_reference(legs, &raw))
    };

    // Stride from the Froude number, cadence from the stride and the speed the feet travel at.
    let stride = bands.stride_scale * STRIDE_K * leg_len * fr.max(1e-3).powf(STRIDE_EXP);
    // A planted foot travels stride * duty under the body; beyond what the leg can sweep it
    // would be dragged, so a fast gait raises its cadence instead of lengthening the stance.
    let stride = stride.min(MAX_STANCE_SWEEP * leg_len / duty.max(0.05));
    let mut period = (stride / foot_speed.max(1e-3)).clamp(PERIOD_MIN, PERIOD_MAX);
    let mut stride = stride;
    // Readable cadence: never more than max_stride_hz strides a second. A slower clock at the
    // same speed means a longer stride; the stance keeps within the leg's sweep, so the duty
    // factor falls and the time goes into flight. Walking gaits keep at least half their feet
    // down (duty >= 0.5).
    let duty_raw = duty;
    let min_period = 1.0 / bands.max_stride_hz.max(0.5);
    if period < min_period && foot_speed > 1e-3 {
        period = min_period;
        stride = foot_speed * period;
        let sweep_duty = MAX_STANCE_SWEEP * leg_len / stride.max(1e-4);
        let limited = duty.min(sweep_duty);
        // The walk keeps half its feet down; the floor fades with the walk's blend weight so
        // the duty factor never jumps at a gait change.
        let floor = duty.max(0.5);
        duty = limited + (floor - limited).max(0.0) * weights[0];
    }

    // Canter and gallop: the reference's cadence. A dog's stride rate hardly changes through the
    // gallop; the stride lengthens with speed instead. Its stance sweep is the reference's own,
    // not the table's limit.
    let reference = if biped { 0.0 } else { weights[2] + weights[3] };
    let mut ref_origin = 0.0;
    // The cadence moves to the reference's over a wide band of speed through the trot, so the
    // handover into the canter is not a jump in stride rate (a dog's stride rate changes little
    // from a fast trot into the gallop).
    let cadence = if biped { 0.0 } else { past(fr, bands.trot_canter - 0.5, 1.5).max(reference) };
    if cadence > 0.0 {
        period += (crate::reference::reference().period(fr, leg_len) - period) * cadence;
        stride = foot_speed * period;
    }
    if reference > 0.0 {
        // The reference's own duty factor, not the one the readable-cadence rule cut down.
        duty += (duty_raw - duty) * reference;
        // The right hind's phase in this rig's clock, when the rig has a right hind leg.
        if let Some(i) = legs.iter().position(|&(g, sg)| slot_of(g, sg) == RH) {
            ref_origin = offsets[i];
        }
    }
    let flights = flights_of(legs, &offsets, duty);
    let air_frac: f32 = flights.iter().map(|f| f.frac).sum();
    let flight_centre = flights.iter().max_by(|a, b| a.frac.total_cmp(&b.frac)).map(|f| f.centre).unwrap_or(0.0);

    GaitSample { biped, label, weights, fr, duty, stride, period, offsets, air_frac, flights, flight_centre, reference, ref_origin }
}

impl GaitSample {
    /// A reference curve at cycle phase `phase`, weighted by the reference's share (0 outside
    /// canter and gallop).
    pub fn ref_curve(&self, c: crate::reference::Curve, phase: f32) -> f32 {
        if self.reference <= 0.0 {
            return 0.0;
        }
        self.reference * crate::reference::reference().curve(c, self.fr, phase - self.ref_origin)
    }

    /// The highest value a reference curve reaches through the stride, weighted like
    /// [`Self::ref_curve`].
    pub fn ref_peak(&self, c: crate::reference::Curve) -> f32 {
        (0..32).map(|k| self.ref_curve(c, self.ref_origin + k as f32 / 32.0)).fold(0.0f32, f32::max)
    }

    /// The time derivative (per second) of a reference curve, weighted like [`Self::ref_curve`].
    pub fn ref_rate(&self, c: crate::reference::Curve, phase: f32) -> f32 {
        if self.reference <= 0.0 {
            return 0.0;
        }
        self.reference * crate::reference::reference().rate(c, self.fr, phase - self.ref_origin, self.period)
    }

    /// Weight of the walk.
    pub fn walk(&self) -> f32 {
        self.weights[0]
    }

    /// Weight of the fast quadruped gaits (canter and gallop); 0 for a biped.
    pub fn fast(&self) -> f32 {
        if self.biped {
            0.0
        } else {
            self.weights[2] + self.weights[3]
        }
    }

    /// Weight of the gallop; 0 for a biped.
    pub fn gallop(&self) -> f32 {
        if self.biped {
            0.0
        } else {
            self.weights[3]
        }
    }

    /// Vertical centre-of-mass offset (m) at cycle phase `phase`, zero mean.
    ///
    /// In each suspension the centre of mass follows a ballistic arc of flight time `t_f`, whose
    /// height above touch-down is `g t_f^2 / 8`; the peak is at the middle of the flight. Without
    /// a suspension (walk, and the trot at low speed) the body vaults a little over each support.
    /// `moving` (0..1) fades the motion out at rest.
    pub fn bob(&self, phase: f32, leg_len: f32, moving: f32) -> f32 {
        let mut y = 0.0;
        for f in &self.flights {
            let t_f = f.frac * self.period;
            y += 0.5 * GRAVITY * t_f * t_f / 8.0 * (TAU * (phase - f.centre)).cos();
        }
        if self.flights.is_empty() {
            y += 0.5 * 0.03 * leg_len * moving * (1.0 - self.fast()) * (TAU * phase).cos();
        }
        y
    }

    /// Spine pitch (rad, positive arches up) through the stride: extended after a hind foot
    /// leaves the ground and gathered after a fore foot does (`gaits.rotary_gallop.suspension`).
    /// Zero except in canter and gallop.
    pub fn flex(&self, phase: f32, amp: f32) -> f32 {
        let fast = self.fast();
        if fast <= 0.0 || self.flights.is_empty() {
            return 0.0;
        }
        let n = self.flights.len() as f32;
        amp * fast * self.flights.iter().map(|f| f.sign * (TAU * (phase - f.centre)).cos()).sum::<f32>() / n
    }

    /// Roll (rad) of the girdles through the stride, with the lateral gallop pair. Zero
    /// except in canter and gallop.
    pub fn roll(&self, phase: f32, amp: f32) -> f32 {
        amp * self.fast() * (TAU * (phase - self.flight_centre)).sin()
    }
}
