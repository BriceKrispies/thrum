//! Trajectories (docs/observatory.md section 6.2): a landmark's path on the pure grid with speed,
//! tangent, curvature, moves with their spacing, and cusps.

use crate::constants::*;
use crate::sample::{SampleSet, TrailFrame, Which};
use crate::util::{diff1, diff2, hysteresis_runs};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use thrum_gen_core::Result;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spacing {
    #[serde(rename = "min_L")]
    pub min_l: f32,
    #[serde(rename = "max_L")]
    pub max_l: f32,
    pub ratio: f32,
    pub evenness: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub from_s: f32,
    pub to_s: f32,
    pub duration: f32,
    #[serde(rename = "peak_speed_L_s")]
    pub peak_speed_l_s: f32,
    pub peak_t: f32,
    pub spacing: Option<Spacing>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Peak {
    pub speed_m_s: f32,
    #[serde(rename = "speed_L_s")]
    pub speed_l_s: f32,
    pub t: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trajectory {
    pub landmark: String,
    pub frame: TrailFrame,
    pub t: Vec<f32>,
    pub p: Vec<[f32; 3]>,
    /// Metres per second.
    pub speed: Vec<f32>,
    pub tangent: Vec<[f32; 3]>,
    /// 1/m; `None` where the speed is below `curvature_speed`.
    pub curvature: Vec<Option<f32>>,
    pub moves: Vec<Move>,
    pub cusps: Vec<f32>,
    pub length_m: f32,
    #[serde(rename = "length_L")]
    pub length_l: f32,
    pub peak: Peak,
    /// Mechanical spacing and similar remarks; never errors.
    pub notes: Vec<String>,
}

/// Moving runs of a speed series in L/s: hysteresis on `v_move` (enter 1.2x, leave 0.8x), at
/// least `hold_min_s` long and `min_run` samples.
pub(crate) fn move_runs(t: &[f32], speed_l: &[f32], th: &Thresholds) -> Vec<(usize, usize)> {
    let v = th.get(V_MOVE);
    let hold = th.get(HOLD_MIN_S);
    let min = th.samples(MIN_RUN);
    hysteresis_runs(speed_l, 1.2 * v, 0.8 * v).into_iter().filter(|(a, b)| b - a + 1 >= min && t[*b] - t[*a] >= hold - 1e-6).collect()
}

/// Spacing of the steps inside a run, ends excluded.
pub(crate) fn spacing(p: &[Vec3], a: usize, b: usize, l: f32) -> Option<Spacing> {
    if b <= a {
        return None;
    }
    let steps: Vec<f32> = (a..b).map(|i| (p[i + 1] - p[i]).length()).collect();
    let interior: Vec<f32> = if steps.len() > 3 { steps[1..steps.len() - 1].to_vec() } else { steps.clone() };
    if interior.is_empty() {
        return None;
    }
    let min = interior.iter().copied().fold(f32::INFINITY, f32::min);
    let max = interior.iter().copied().fold(0.0f32, f32::max);
    let mean = interior.iter().sum::<f32>() / interior.len() as f32;
    let var = interior.iter().map(|d| (d - mean) * (d - mean)).sum::<f32>() / interior.len() as f32;
    let evenness = if mean > 0.0 { 1.0 - var.sqrt() / mean } else { 0.0 };
    Some(Spacing { min_l: min / l, max_l: max / l, ratio: if min > 0.0 { max / min } else { 0.0 }, evenness })
}

/// The trajectory of `landmark` (or `root`) over the set's grid, in `frame`.
pub fn trajectory(set: &SampleSet, landmark: &str, frame: &TrailFrame, th: &Thresholds) -> Result<Trajectory> {
    let t = set.times_of(Which::Grid);
    let h = set.step;
    let l = set.reference_length();
    let p = set.positions(Which::Grid, landmark, frame)?;
    let v = diff1(&p, h);
    let a = diff2(&p, h);
    let speed: Vec<f32> = v.iter().map(|x| x.length()).collect();
    let tangent: Vec<[f32; 3]> = v.iter().map(|x| x.try_normalize().unwrap_or(Vec3::ZERO).to_array()).collect();
    let cspeed = th.get(CURVATURE_SPEED) * l;
    let curvature: Vec<Option<f32>> = v
        .iter()
        .zip(&a)
        .map(|(vi, ai)| {
            let s = vi.length();
            (s >= cspeed && s > 0.0).then(|| vi.cross(*ai).length() / (s * s * s))
        })
        .collect();
    let mut cusps = Vec::new();
    let cusp = th.get(CUSP_DEG);
    for i in 1..p.len().saturating_sub(1) {
        let (u, w) = (v[i - 1], v[i + 1]);
        if u.length() > cspeed && w.length() > cspeed {
            let ang = u.normalize().dot(w.normalize()).clamp(-1.0, 1.0).acos().to_degrees();
            if ang > cusp {
                cusps.push(t[i]);
            }
        }
    }
    // Moves in the root frame unless another frame was asked for.
    let move_speed: Vec<f32> = match frame {
        TrailFrame::World {} => diff1(&set.positions(Which::Grid, landmark, &TrailFrame::Root {})?, h).iter().map(|x| x.length() / l).collect(),
        _ => speed.iter().map(|s| s / l).collect(),
    };
    let move_p: Vec<Vec3> = match frame {
        TrailFrame::World {} => set.positions(Which::Grid, landmark, &TrailFrame::Root {})?,
        _ => p.clone(),
    };
    let mut moves = Vec::new();
    let mut notes = Vec::new();
    for (x, y) in move_runs(&t, &move_speed, th) {
        let k = (x..=y).max_by(|&i, &j| move_speed[i].total_cmp(&move_speed[j])).unwrap_or(x);
        let sp = spacing(&move_p, x, y, l);
        if let Some(s) = &sp {
            if s.evenness > 0.9 && y - x + 1 > 8 {
                notes.push(format!("mechanical spacing on {landmark} from {:.3}s to {:.3}s (evenness {:.2})", t[x], t[y], s.evenness));
            }
        }
        moves.push(Move { from_s: t[x], to_s: t[y], duration: t[y] - t[x], peak_speed_l_s: move_speed[k], peak_t: t[k], spacing: sp });
    }
    let length_m: f32 = p.windows(2).map(|w| (w[1] - w[0]).length()).sum();
    let k = (0..speed.len()).max_by(|&i, &j| speed[i].total_cmp(&speed[j])).unwrap_or(0);
    let peak =
        Peak { speed_m_s: speed.get(k).copied().unwrap_or(0.0), speed_l_s: speed.get(k).copied().unwrap_or(0.0) / l, t: t.get(k).copied().unwrap_or(0.0) };
    Ok(Trajectory {
        landmark: landmark.to_string(),
        frame: frame.clone(),
        t,
        p: p.iter().map(|x| x.to_array()).collect(),
        speed,
        tangent,
        curvature,
        moves,
        cusps,
        length_m,
        length_l: length_m / l,
        peak,
        notes,
    })
}
