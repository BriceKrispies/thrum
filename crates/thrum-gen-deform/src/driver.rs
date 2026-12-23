//! Pose drivers (section 4): relative-rotation cones, RBFs over bone rotations, channel ramps and
//! products. Every output is clamped to `0..1`.

use crate::linalg::{cholesky_solve, euler_xyz_deg, rel_rotation, rot_dist, smoothstep};
use crate::spec::{Driver, Kernel};
use glam::Quat;
use thrum_gen_core::{Diagnostic, Pose, RigData, Transform};
use thrum_gen_rig::{Articulation, ControlState};

#[derive(Clone, Debug)]
pub(crate) enum Compiled {
    Always,
    Cone { bone: usize, center: Quat, radius: f32, kernel: Kernel },
    Rbf { bones: Vec<usize>, centers: Vec<Vec<Quat>>, lambda: Vec<f64>, sigma: f32 },
    Channel { channel: String, from: f32, to: f32 },
    All(Vec<Compiled>),
}

fn unbound(subject: &str, what: String, issues: &mut Vec<Diagnostic>) {
    issues.push(
        Diagnostic::warning("deform.unbound", format!("the driver of `{subject}` names {what}, which the creature lacks"))
            .subject(subject)
            .hint("the corrective keeps weight 0 until the driver binds"),
    );
}

fn rbf_distance(a: &[Quat], b: &[Quat]) -> f64 {
    a.iter().zip(b).map(|(x, y)| (rot_dist(*x, *y) as f64).powi(2)).sum::<f64>().sqrt()
}

/// Compile a driver against the rig and articulation; `None` (with a `deform.unbound` issue)
/// when it names a bone or channel the creature lacks or cannot be solved.
pub(crate) fn compile(d: &Driver, rig: &RigData, art: &Articulation, subject: &str, issues: &mut Vec<Diagnostic>) -> Option<Compiled> {
    let bone = |id: &str, issues: &mut Vec<Diagnostic>| {
        let b = rig.bone_index(id).filter(|&b| rig.bones[b].parent.is_some());
        if b.is_none() {
            unbound(subject, format!("bone `{id}`"), issues);
        }
        b
    };
    match d {
        Driver::Always(_) => Some(Compiled::Always),
        Driver::JointCone(c) => {
            let b = bone(&c.bone, issues)?;
            Some(Compiled::Cone { bone: b, center: euler_xyz_deg(c.center_deg), radius: c.radius_deg.to_radians(), kernel: c.kernel })
        }
        Driver::Rbf(r) => {
            let mut bones = Vec::new();
            for id in &r.bones {
                bones.push(bone(id, issues)?);
            }
            let centers: Vec<Vec<Quat>> = r.centers.iter().map(|c| c.rotations_deg.iter().map(|e| euler_xyz_deg(*e)).collect()).collect();
            let sigma = r.sigma_deg.to_radians() as f64;
            let n = centers.len();
            if n == 0 || sigma <= 0.0 || centers.iter().any(|c| c.len() != bones.len()) {
                return None;
            }
            let mut phi = vec![0.0f64; n * n];
            for k in 0..n {
                for l in 0..n {
                    let r = rbf_distance(&centers[k], &centers[l]);
                    phi[k * n + l] = (-(r / sigma).powi(2)).exp() + if k == l { 1e-4 } else { 0.0 };
                }
            }
            let values: Vec<f64> = r.centers.iter().map(|c| c.value as f64).collect();
            let Some(lambda) = cholesky_solve(&phi, &values, n) else {
                unbound(subject, "an RBF whose centres cannot be solved".to_string(), issues);
                return None;
            };
            Some(Compiled::Rbf { bones, centers, lambda, sigma: sigma as f32 })
        }
        Driver::Channel(c) => {
            let Some((_, comp)) = art.channel(&c.channel) else {
                unbound(subject, format!("channel `{}`", c.channel), issues);
                return None;
            };
            Some(Compiled::Channel { channel: c.channel.clone(), from: c.from.unwrap_or(comp.neutral), to: c.to })
        }
        Driver::All(a) => {
            let mut of = Vec::new();
            for m in &a.of {
                of.push(compile(m, rig, art, subject, issues)?);
            }
            Some(Compiled::All(of))
        }
    }
}

fn rel(rig: &RigData, locals: &[Transform], b: usize) -> Quat {
    let bind = &rig.bones[b].bind_local;
    rel_rotation(bind, locals.get(b).unwrap_or(bind))
}

impl Compiled {
    pub fn eval(&self, rig: &RigData, locals: &[Transform], channels: &ControlState, art: &Articulation) -> f32 {
        let w = match self {
            Compiled::Always => 1.0,
            Compiled::Cone { bone, center, radius, kernel } => {
                let x = if *radius > 0.0 { rot_dist(rel(rig, locals, *bone), *center) / radius } else { f32::INFINITY };
                if x >= 1.0 {
                    0.0
                } else {
                    match kernel {
                        Kernel::Cosine => 0.5 * (1.0 + (std::f32::consts::PI * x).cos()),
                        Kernel::Linear => 1.0 - x,
                    }
                }
            }
            Compiled::Rbf { bones, centers, lambda, sigma } => {
                let now: Vec<Quat> = bones.iter().map(|&b| rel(rig, locals, b)).collect();
                let s = *sigma as f64;
                let sum: f64 = centers.iter().zip(lambda).map(|(c, l)| l * (-(rbf_distance(&now, c) / s).powi(2)).exp()).sum();
                sum as f32
            }
            Compiled::Channel { channel, from, to } => {
                let v = channels.value(art, channel);
                let d = to - from;
                if d == 0.0 {
                    0.0
                } else {
                    smoothstep(((v - from) / d).clamp(0.0, 1.0))
                }
            }
            Compiled::All(of) => of.iter().map(|m| m.eval(rig, locals, channels, art)).product(),
        };
        if w.is_finite() {
            w.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// The weight of a driver at a pose (section 4). `pose` holds anatomy locals (missing locals take
/// their bind values); a driver that does not bind has weight 0.
pub fn evaluate_driver(driver: &Driver, rig: &RigData, art: &Articulation, pose: &Pose, channels: &ControlState) -> f32 {
    let mut issues = Vec::new();
    match compile(driver, rig, art, "driver", &mut issues) {
        Some(c) => c.eval(rig, &pose.locals, channels, art),
        None => 0.0,
    }
}
