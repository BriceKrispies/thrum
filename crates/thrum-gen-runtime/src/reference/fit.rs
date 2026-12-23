//! A deterministic camera solver: finds the camera (and optionally a head pose) that puts a set of
//! 3D model landmarks onto their 2D positions in a reference image.
//!
//! The camera looks at a fixed point `target` (the weighted centroid of the landmarks) from
//! `distance` along the direction given by `yaw` (from +Z towards +X, as the renderer's orbit
//! camera) and `pitch` (above the horizon). `roll` turns the image about the optical axis and `pan`
//! shifts the camera sideways and up (metres, along the camera's right and up), so the target need
//! not sit at the image centre. `fov_y_deg` is the vertical field of view of a pinhole camera whose
//! principal point is the image centre, which is what the renderer draws with.
//!
//! The search is a coarse grid over yaw, pitch and roll (distance and pan from closed-form scale and
//! centroid matching), then Levenberg-Marquardt from the best cells with a central-difference
//! Jacobian. Everything is `f64`, the grid and the order of starts are fixed, so the same inputs give
//! the same bits.
//!
//! **The lens.** Landmarks on one head barely constrain the lens: a wider lens closer in and a
//! longer lens further out put a face's points within a pixel or two of each other (the dolly-zoom
//! direction). Left to the data, the lens runs along that valley to whichever bound the model's
//! small proportion errors favour, and the distance follows, so a small change to the model can
//! swing the camera from one bound to the other. The lens therefore carries a prior: a Gaussian in
//! `ln(fov)` round `fov_prior_deg`, one standard deviation being the factor `fov_sigma`, weighted
//! by the landmarks' total weight so it holds the valley at the same place whatever the number of
//! landmarks. [`Fit::at_bound`] names the parameters that end on a limit.

pub type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, k: f64) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn normalize(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l < 1e-300 {
        [0.0, 0.0, 1.0]
    } else {
        scale(a, 1.0 / l)
    }
}

/// Largest absolute pitch the solver visits, in degrees (the orbit direction is singular at 90).
pub const MAX_PITCH_DEG: f64 = 85.0;
/// The default field of view limits, in degrees. Wider freedom lets a head whose proportions do not
/// match drift to a nearly orthographic lens at a great distance.
pub const FOV_RANGE_DEG: (f64, f64) = (15.0, 60.0);
/// The field of view the lens prior is centred on, in degrees.
pub const FOV_PRIOR_DEG: f64 = 35.0;
/// The width of the lens prior: one standard deviation is this factor on the field of view
/// (about 29 to 42 degrees round 35).
pub const FOV_PRIOR_SIGMA: f64 = 1.2;
/// Head angle limit, in degrees per axis.
pub const HEAD_LIMIT_DEG: f64 = 80.0;

/// A pinhole camera in orbit form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub target: V3,
    pub yaw_deg: f64,
    pub pitch_deg: f64,
    pub roll_deg: f64,
    pub fov_y_deg: f64,
    pub distance: f64,
    /// Metres along the camera's right and up.
    pub pan: [f64; 2],
}

/// Position and axes of a camera.
#[derive(Clone, Copy, Debug)]
pub struct Basis {
    pub eye: V3,
    pub right: V3,
    pub up: V3,
    pub forward: V3,
}

impl Camera {
    pub fn basis(&self) -> Basis {
        let (yaw, pitch, roll) = (self.yaw_deg.to_radians(), self.pitch_deg.clamp(-89.5, 89.5).to_radians(), self.roll_deg.to_radians());
        let dir = [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()];
        let forward = scale(dir, -1.0);
        let right0 = normalize(cross(forward, [0.0, 1.0, 0.0]));
        let up0 = cross(right0, forward);
        let up = normalize(add(scale(up0, roll.cos()), scale(right0, roll.sin())));
        let right = cross(forward, up);
        let shift = add(scale(right, self.pan[0]), scale(up, self.pan[1]));
        Basis { eye: add(add(self.target, scale(dir, self.distance)), shift), right, up, forward }
    }

    /// The point `distance` ahead on the optical axis (what an `explicit` camera looks at).
    pub fn look_at(&self) -> V3 {
        let b = self.basis();
        add(b.eye, scale(b.forward, self.distance))
    }

    /// Pixel position and depth along the view direction of `p` in a `width` x `height` image, or
    /// `None` when `p` is not in front of the camera.
    pub fn project(&self, p: V3, width: f64, height: f64) -> Option<([f64; 2], f64)> {
        let b = self.basis();
        let d = sub(p, b.eye);
        let z = dot(d, b.forward);
        if z <= 1e-9 {
            return None;
        }
        let t = (self.fov_y_deg.to_radians() * 0.5).tan();
        let aspect = width / height;
        Some(([width * 0.5 * (1.0 + dot(d, b.right) / (z * t * aspect)), height * 0.5 * (1.0 - dot(d, b.up) / (z * t))], z))
    }
}

/// One landmark to fit: its model position (bind pose), its pixel in the reference and its weight.
#[derive(Clone, Debug)]
pub struct FitPoint {
    pub name: String,
    pub model: V3,
    pub pixel: [f64; 2],
    pub weight: f64,
    /// Moves with the head when a head pose is solved.
    pub head: bool,
}

/// Maps head angles (degrees, the head bone's local x, y and z overrides) to the posed model position
/// of every point of the problem, index-aligned with `FitProblem::points` (only the entries of points
/// with `head` set are read).
pub type HeadModel<'a> = &'a dyn Fn([f64; 3]) -> Vec<V3>;

pub struct FitProblem<'a> {
    pub points: &'a [FitPoint],
    pub width: u32,
    pub height: u32,
    /// Present when a head pose is solved: the posed points as a function of the head angles. The
    /// camera roll is then held at 0 (a level camera), otherwise the two would be interchangeable.
    pub head_model: Option<HeadModel<'a>>,
    /// Strength of the lens prior: a lens one `fov_sigma` away from `fov_prior_deg` costs as much as
    /// every used landmark (by weight) being off by this many pixels more. The head angles' prior is
    /// this many pixels (not scaled by the weights) per 30 degrees. Part of the cost.
    pub prior_px: f64,
    /// Centre of the lens prior, degrees of vertical field of view.
    pub fov_prior_deg: f64,
    /// Width of the lens prior as a factor on the field of view (above 1).
    pub fov_sigma: f64,
    /// Limits of the vertical field of view, degrees.
    pub fov_range: (f64, f64),
    /// Pixel error beyond which the loss grows linearly instead of quadratically (a Huber loss), so a
    /// few landmarks the model cannot reach (an ear that hangs elsewhere) do not drag the camera away
    /// from the ones it can. 0 is plain least squares.
    pub huber_px: f64,
}

/// The solution.
#[derive(Clone, Debug)]
pub struct Fit {
    pub camera: Camera,
    /// Head angles (degrees), when a head pose was solved.
    pub head: Option<[f64; 3]>,
    /// Sum of squared weighted residuals plus the prior, at the solution.
    pub cost: f64,
    pub iterations: u32,
    pub starts: u32,
    /// The best start stopped improving before the iteration limit.
    pub converged: bool,
    /// Parameters that end on one of their limits (`fov`, `pitch`, `head.x|y|z`): the data want a
    /// value the solve does not allow, and the other parameters absorb the difference.
    pub at_bound: Vec<&'static str>,
}

const N: usize = 10;
const MAX_ITERATIONS: u32 = 300;
/// Parameter order: yaw, pitch, roll, fov, ln distance, pan x, pan y, head x, y, z.
type Params = [f64; N];

fn camera_of(p: &Params, target: V3, fov: (f64, f64)) -> Camera {
    Camera {
        target,
        yaw_deg: p[0],
        pitch_deg: p[1].clamp(-MAX_PITCH_DEG, MAX_PITCH_DEG),
        roll_deg: p[2],
        fov_y_deg: p[3].clamp(fov.0, fov.1),
        distance: p[4].clamp(-12.0, 12.0).exp(),
        pan: [p[5], p[6]],
    }
}

fn centroid(points: &[FitPoint]) -> V3 {
    let (mut c, mut w) = ([0.0; 3], 0.0);
    for p in points.iter().filter(|p| p.weight > 0.0) {
        c = add(c, scale(p.model, p.weight));
        w += p.weight;
    }
    if w > 0.0 {
        scale(c, 1.0 / w)
    } else {
        [0.0; 3]
    }
}

/// Model positions of all points under the head angles `head`.
fn posed_all(problem: &FitProblem, head: [f64; 3]) -> Vec<V3> {
    let moved = problem.head_model.map(|m| m(head));
    problem
        .points
        .iter()
        .enumerate()
        .map(|(i, p)| match (&moved, p.head) {
            (Some(m), true) => m[i],
            _ => p.model,
        })
        .collect()
}

/// Residual vector: two entries per weighted point (square root of the weight times the pixel
/// error), then the prior entries.
fn residuals(problem: &FitProblem, target: V3, x: &Params, out: &mut Vec<f64>) {
    out.clear();
    let cam = camera_of(x, target, problem.fov_range);
    let head = [x[7].clamp(-HEAD_LIMIT_DEG, HEAD_LIMIT_DEG), x[8].clamp(-HEAD_LIMIT_DEG, HEAD_LIMIT_DEG), x[9].clamp(-HEAD_LIMIT_DEG, HEAD_LIMIT_DEG)];
    let (w, h) = (f64::from(problem.width), f64::from(problem.height));
    let at = posed_all(problem, head);
    for (p, pos) in problem.points.iter().zip(&at).filter(|(p, _)| p.weight > 0.0) {
        let s = p.weight.sqrt();
        match cam.project(*pos, w, h) {
            Some((px, _)) => {
                let e = [px[0] - p.pixel[0], px[1] - p.pixel[1]];
                // Huber: the loss is e^2 up to `huber_px` and 2 d e - d^2 beyond; scaling the error vector by
                // sqrt(loss) / e makes the sum of squares equal it exactly.
                let len = (e[0] * e[0] + e[1] * e[1]).sqrt();
                let k = if problem.huber_px > 0.0 && len > problem.huber_px {
                    (2.0 * problem.huber_px * len - problem.huber_px * problem.huber_px).sqrt() / len
                } else {
                    1.0
                };
                out.push(s * k * e[0]);
                out.push(s * k * e[1]);
            }
            None => {
                out.push(s * 1.0e4);
                out.push(s * 1.0e4);
            }
        }
    }
    let wsum: f64 = problem.points.iter().filter(|p| p.weight > 0.0).map(|p| p.weight).sum();
    let sigma = problem.fov_sigma.max(1.0 + 1e-6).ln();
    out.push(problem.prior_px * wsum.sqrt() * (cam.fov_y_deg / problem.fov_prior_deg.max(1e-6)).ln() / sigma);
    if problem.head_model.is_some() {
        for a in head {
            out.push(problem.prior_px * a / 30.0);
        }
    }
}

fn cost_of(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum()
}

#[allow(clippy::needless_range_loop)]
/// Solves the linear system `a x = b` (n x n) by Gaussian elimination with partial pivoting.
fn solve_linear(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let pivot = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-300 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            for k in col..n {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Some(x)
}

/// Levenberg-Marquardt over the free parameters from `start`; returns the parameters, the cost and
/// the iteration count.
fn refine(problem: &FitProblem, target: V3, start: Params, free: &[usize]) -> (Params, f64, u32, bool) {
    const STEP: [f64; N] = [1e-3, 1e-3, 1e-3, 1e-3, 1e-6, 1e-6, 1e-6, 1e-3, 1e-3, 1e-3];
    let mut x = start;
    let mut r = Vec::new();
    residuals(problem, target, &x, &mut r);
    let mut cost = cost_of(&r);
    let mut lambda = 1e-2;
    let mut iterations = 0;
    let (mut rp, mut rm) = (Vec::new(), Vec::new());
    let mut converged = false;
    for _ in 0..MAX_ITERATIONS {
        iterations += 1;
        let m = r.len();
        let mut jac = vec![vec![0.0; free.len()]; m];
        for (c, &k) in free.iter().enumerate() {
            let (mut xp, mut xm) = (x, x);
            xp[k] += STEP[k];
            xm[k] -= STEP[k];
            residuals(problem, target, &xp, &mut rp);
            residuals(problem, target, &xm, &mut rm);
            for i in 0..m {
                jac[i][c] = (rp[i] - rm[i]) / (2.0 * STEP[k]);
            }
        }
        let mut jtj = vec![vec![0.0; free.len()]; free.len()];
        let mut jtr = vec![0.0; free.len()];
        for i in 0..m {
            for a in 0..free.len() {
                jtr[a] += jac[i][a] * r[i];
                for b in 0..free.len() {
                    jtj[a][b] += jac[i][a] * jac[i][b];
                }
            }
        }
        let mut improved = false;
        for _ in 0..12 {
            let mut damped = jtj.clone();
            for a in 0..free.len() {
                damped[a][a] += lambda * jtj[a][a].max(1e-9);
            }
            let Some(delta) = solve_linear(damped, jtr.iter().map(|v| -v).collect()) else {
                lambda *= 10.0;
                continue;
            };
            let mut trial = x;
            for (c, &k) in free.iter().enumerate() {
                trial[k] += delta[c];
            }
            trial[1] = trial[1].clamp(-MAX_PITCH_DEG, MAX_PITCH_DEG);
            trial[3] = trial[3].clamp(problem.fov_range.0, problem.fov_range.1);
            for a in &mut trial[7..10] {
                *a = a.clamp(-HEAD_LIMIT_DEG, HEAD_LIMIT_DEG);
            }
            residuals(problem, target, &trial, &mut rp);
            let c = cost_of(&rp);
            if c < cost {
                let gain = cost - c;
                x = trial;
                r.clone_from(&rp);
                cost = c;
                lambda = (lambda * 0.3).max(1e-12);
                improved = gain > 1e-12 * cost.max(1.0);
                break;
            }
            lambda *= 4.0;
        }
        if !improved {
            converged = true;
            break;
        }
    }
    (x, cost, iterations, converged)
}

/// Starting parameters for a grid cell: distance and pan by matching the spread and centroid of the
/// projected points to the targets.
fn grid_start(problem: &FitProblem, target: V3, yaw: f64, pitch: f64, roll: f64, fov: f64) -> Params {
    let (w, h) = (f64::from(problem.width), f64::from(problem.height));
    let used: Vec<&FitPoint> = problem.points.iter().filter(|p| p.weight > 0.0).collect();
    let mut x: Params = [yaw, pitch, roll, fov, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let cam = camera_of(&x, target, problem.fov_range);
    let wsum: f64 = used.iter().map(|p| p.weight).sum::<f64>().max(1e-12);
    let target_c = [used.iter().map(|p| p.weight * p.pixel[0]).sum::<f64>() / wsum, used.iter().map(|p| p.weight * p.pixel[1]).sum::<f64>() / wsum];
    let target_spread = (used.iter().map(|p| p.weight * ((p.pixel[0] - target_c[0]).powi(2) + (p.pixel[1] - target_c[1]).powi(2))).sum::<f64>() / wsum).sqrt();
    let projected: Vec<[f64; 2]> = used.iter().filter_map(|p| cam.project(p.model, w, h).map(|v| v.0)).collect();
    if projected.len() == used.len() && !used.is_empty() {
        let c = [
            used.iter().zip(&projected).map(|(p, q)| p.weight * q[0]).sum::<f64>() / wsum,
            used.iter().zip(&projected).map(|(p, q)| p.weight * q[1]).sum::<f64>() / wsum,
        ];
        let spread = (used.iter().zip(&projected).map(|(p, q)| p.weight * ((q[0] - c[0]).powi(2) + (q[1] - c[1]).powi(2))).sum::<f64>() / wsum).sqrt();
        // At distance 1 the spread is `spread`; it falls off as 1 / distance.
        let distance = if target_spread > 1e-9 { (spread / target_spread).clamp(1e-3, 1e3) } else { 1.0 };
        x[4] = distance.ln();
        let t = (fov.to_radians() * 0.5).tan();
        let px_per_metre = (h * 0.5) / t / distance;
        x[5] = -(target_c[0] - w * 0.5) / px_per_metre;
        x[6] = (target_c[1] - h * 0.5) / px_per_metre;
    }
    x
}

/// Solves for the camera (and head pose when `problem.head_model` is set).
pub fn solve(problem: &FitProblem) -> Option<Fit> {
    let used = problem.points.iter().filter(|p| p.weight > 0.0).count();
    let with_head = problem.head_model.is_some();
    let needed = if with_head { 6 } else { 5 };
    if used < needed {
        return None;
    }
    let target = centroid(problem.points);
    let free: Vec<usize> = if with_head { vec![0, 1, 3, 4, 5, 6, 7, 8, 9] } else { vec![0, 1, 2, 3, 4, 5, 6] };
    let rolls: &[f64] = if with_head { &[0.0] } else { &[-30.0, 0.0, 30.0] };
    let mut cells: Vec<(f64, Params)> = Vec::new();
    for yaw_step in 0..12 {
        for &pitch in &[-20.0, 0.0, 20.0, 40.0, 60.0] {
            for &roll in rolls {
                let x = grid_start(problem, target, f64::from(yaw_step) * 30.0 - 180.0, pitch, roll, 30.0_f64.clamp(problem.fov_range.0, problem.fov_range.1));
                let mut r = Vec::new();
                residuals(problem, target, &x, &mut r);
                cells.push((cost_of(&r), x));
            }
        }
    }
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<(Params, f64, bool)> = None;
    let (mut iterations, mut starts) = (0, 0);
    for (_, x) in cells.into_iter().take(6) {
        let (sol, cost, n, converged) = refine(problem, target, x, &free);
        iterations += n;
        starts += 1;
        if best.as_ref().is_none_or(|b| cost < b.1) {
            best = Some((sol, cost, converged));
        }
    }
    let (x, cost, converged) = best?;
    let mut camera = camera_of(&x, target, problem.fov_range);
    // The same view with the yaw wrapped into -180..180.
    camera.yaw_deg = (camera.yaw_deg + 180.0).rem_euclid(360.0) - 180.0;
    let head = with_head.then(|| [x[7], x[8], x[9]].map(|a| a.clamp(-HEAD_LIMIT_DEG, HEAD_LIMIT_DEG)));
    let on = |v: f64, lo: f64, hi: f64| (v - lo).abs() < 1e-6 || (v - hi).abs() < 1e-6;
    let mut at_bound = Vec::new();
    if on(camera.fov_y_deg, problem.fov_range.0, problem.fov_range.1) {
        at_bound.push("fov");
    }
    if on(camera.pitch_deg, -MAX_PITCH_DEG, MAX_PITCH_DEG) {
        at_bound.push("pitch");
    }
    if let Some(h) = head {
        for (a, name) in h.iter().zip(["head.x", "head.y", "head.z"]) {
            if on(*a, -HEAD_LIMIT_DEG, HEAD_LIMIT_DEG) {
                at_bound.push(name);
            }
        }
    }
    Some(Fit { camera, head, cost, iterations, starts, converged, at_bound })
}

/// Per-point result of a fit: the projected pixel, the error vector and its length.
#[derive(Clone, Debug)]
pub struct PointResult {
    pub projected: Option<[f64; 2]>,
    pub error: Option<[f64; 2]>,
    pub residual_px: Option<f64>,
}

/// Projects every point (used or not) with a solved camera and head pose.
pub fn evaluate(problem: &FitProblem, fit: &Fit) -> Vec<PointResult> {
    let (w, h) = (f64::from(problem.width), f64::from(problem.height));
    let at = posed_all(problem, fit.head.unwrap_or([0.0; 3]));
    problem
        .points
        .iter()
        .zip(at)
        .map(|(p, at)| match fit.camera.project(at, w, h) {
            Some((px, _)) => {
                let e = [px[0] - p.pixel[0], px[1] - p.pixel[1]];
                PointResult { projected: Some(px), error: Some(e), residual_px: Some((e[0] * e[0] + e[1] * e[1]).sqrt()) }
            }
            None => PointResult { projected: None, error: None, residual_px: None },
        })
        .collect()
}
