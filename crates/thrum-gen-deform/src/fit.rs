//! Corrective fitting (section 5), targets, the runtime surface and the fit cache.

use crate::budget::{merge_groups, prune, BudgetReport, DroppedTarget, MergedGroup};
use crate::deformer::Deformer;
use crate::linalg::{d3, euler_xyz_deg, f3, normal_matrix, solve3, to_euler_xyz_deg, v3};
use crate::poseset::{pose_set, state_name, PoseClass};
use crate::reference::Skinned;
use crate::spec::{Driver, ElementSpec, Recipe, Sample};
use glam::{DMat3, DVec3, Mat3, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_gen_core::revlog::document_content_hash;
use thrum_gen_core::{Diagnostic, MorphTarget, Result, Transform};
use thrum_gen_rig::{decompose_swing_twist, solve_pose, ControlState, SolveOptions};

/// Residual of a corrective at one sample (metres; `rms_rel` in reference lengths).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleFit {
    pub pose: String,
    pub rms: f32,
    pub max: f32,
    pub rms_rel: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FitReport {
    pub corrective: String,
    pub samples: Vec<SampleFit>,
    pub vertices: u32,
    pub degenerate: u32,
    pub unreached: u32,
    /// The share of the fitted delta kept by the area guard (1 when the fit makes no zone of the
    /// runtime surface worse at its samples).
    #[serde(default = "one")]
    pub gain: f32,
}

fn one() -> f32 {
    1.0
}

/// A vertex with at least this weight on the driver's bones takes the full delta; below it the
/// delta falls off linearly (inverse skinning is ill-conditioned away from the driving joint).
const AFFINITY_FULL: f32 = 0.25;
/// Largest delta, in mean bind edge lengths at the vertex.
const DELTA_EDGES: f32 = 3.0;
/// Tolerated growth of a zone's area deviation `|ratio - 1|` caused by a corrective.
const GUARD_TOL: f32 = 0.05;
/// Gains tried by the guard, in order; 0 when none passes.
const GUARD_STEPS: [f32; 4] = [1.0, 0.75, 0.5, 0.25];

/// The bones a driver reads.
fn driver_bones(d: &Driver, out: &mut Vec<String>) {
    match d {
        Driver::JointCone(c) => out.push(c.bone.clone()),
        Driver::Rbf(r) => out.extend(r.bones.iter().cloned()),
        Driver::All(a) => a.of.iter().for_each(|m| driver_bones(m, out)),
        Driver::Always(_) | Driver::Channel(_) => {}
    }
}

/// Vertices that could not be fitted at a sample (section 5.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DegenerateNote {
    pub element: String,
    pub pose: String,
    pub node: String,
    pub t: [f32; 2],
    /// The bone carrying the largest weight on the degenerate vertices.
    pub bone: String,
    pub count: u32,
}

/// Fitted deltas by cache key (section 5.5).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FitCache {
    pub entries: BTreeMap<String, CachedFit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CachedFit {
    pub delta: Vec<(u32, [f32; 3])>,
    pub dnrm: Vec<(u32, [f32; 3])>,
}

/// One exported morph target.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub name: String,
    /// Element index whose driver weights the target.
    pub driver: usize,
    pub sculpt: bool,
    pub delta: Vec<(u32, Vec3)>,
    pub dnrm: Vec<(u32, Vec3)>,
}

impl Target {
    pub fn morph(&self) -> MorphTarget {
        let dn: BTreeMap<u32, Vec3> = self.dnrm.iter().copied().collect();
        MorphTarget {
            name: self.name.clone(),
            indices: self.delta.iter().map(|d| d.0).collect(),
            d_pos: self.delta.iter().map(|d| d.1.to_array()).collect(),
            d_nrm: self.delta.iter().map(|d| dn.get(&d.0).copied().unwrap_or(Vec3::ZERO).to_array()).collect(),
        }
    }
}

pub(crate) struct FitOutcome {
    pub targets: Vec<Target>,
    pub reports: Vec<FitReport>,
    pub budget: BudgetReport,
    pub degenerate: Vec<DegenerateNote>,
    pub notes: Vec<Diagnostic>,
    pub cache: FitCache,
}

struct SampleData {
    name: String,
    state: ControlState,
    sk: Skinned,
    t: Vec<Vec3>,
    nt: Vec<Vec3>,
    nl: Vec<Vec3>,
}

struct Corr {
    elem: usize,
    fit: bool,
    verts: Vec<u32>,
    samples: Vec<usize>,
    sweeps: u32,
    mergeable: bool,
    /// Per vertex, the share of the delta allowed by the vertex's weight on the driver's bones.
    affinity: Vec<f32>,
}

fn m3d(m: Mat3) -> DMat3 {
    DMat3::from_cols(d3(m.x_axis), d3(m.y_axis), d3(m.z_axis))
}

fn sparse(dense: &[Vec3], threshold: f32) -> Vec<(u32, Vec3)> {
    dense.iter().enumerate().filter(|(_, d)| d.length() > threshold).map(|(i, d)| (i as u32, *d)).collect()
}

impl Deformer {
    /// Channel values that put a bone at a relative rotation, on its joint control.
    fn joint_state(&self, bone: &str, q: Quat, out: &mut ControlState) {
        let Some(c) = self.art.control(&format!("joint:{bone}")) else {
            return;
        };
        let mut put = |k: &str, v: f32| {
            if v.abs() > 1e-6 {
                out.set(format!("joint:{bone}:{k}"), v);
            }
        };
        if c.component("swing.x").is_some() {
            let [sx, sz, tw] = decompose_swing_twist(q.to_array());
            put("swing.x", sx);
            put("swing.z", sz);
            put("twist", tw);
        } else if c.component("rx").is_some() {
            put("rx", to_euler_xyz_deg(q)[0]);
        }
    }

    fn derived_states(&self, d: &Driver) -> Vec<ControlState> {
        match d {
            Driver::Always(_) => Vec::new(),
            Driver::JointCone(c) => {
                // The centre and half way to it, so one extreme does not decide the delta alone.
                let q = euler_xyz_deg(c.center_deg);
                let mut s = ControlState::new();
                self.joint_state(&c.bone, q, &mut s);
                let mut h = ControlState::new();
                self.joint_state(&c.bone, Quat::IDENTITY.slerp(q, 0.5), &mut h);
                if h.values.is_empty() || h == s {
                    vec![s]
                } else {
                    vec![s, h]
                }
            }
            Driver::Channel(c) => {
                let from = c.from.unwrap_or_else(|| self.art.channel(&c.channel).map_or(0.0, |(_, k)| k.neutral));
                vec![ControlState::new().with(c.channel.clone(), c.to), ControlState::new().with(c.channel.clone(), 0.5 * (from + c.to))]
            }
            Driver::Rbf(r) => r
                .centers
                .iter()
                .map(|c| {
                    let mut s = ControlState::new();
                    for (b, e) in r.bones.iter().zip(&c.rotations_deg) {
                        self.joint_state(b, euler_xyz_deg(*e), &mut s);
                    }
                    s
                })
                .collect(),
            Driver::All(a) => {
                let mut s = ControlState::new();
                for m in &a.of {
                    if let Some(first) = self.derived_states(m).into_iter().next() {
                        s.values.extend(first.values);
                    }
                }
                vec![s]
            }
        }
    }

    fn sample_data(&self, name: String, state: ControlState) -> SampleData {
        let pose = solve_pose(&self.art, &self.base_rig, &state, &SolveOptions::default()).pose;
        let sk = self.skinned(&pose);
        let t = self.reference_positions(&sk, &state);
        let nt = self.surface_normals(&sk, &t);
        let nl = self.lbs_normals(&sk);
        SampleData { name, state, sk, t, nt, nl }
    }

    /// Indices of the active targets with their weights (section 7).
    pub(crate) fn active(&self, locals: &[Transform], channels: &ControlState, targets: &[Target]) -> Vec<(usize, f32)> {
        let mut act: Vec<(usize, f32)> = targets
            .iter()
            .enumerate()
            .filter_map(|(k, t)| {
                let w = self.drivers.get(t.driver)?.as_ref()?.eval(&self.rig, locals, channels, &self.art);
                (w > 0.0).then_some((k, w))
            })
            .collect();
        act.sort_by(|a, b| b.1.total_cmp(&a.1).then(targets[a.0].name.cmp(&targets[b.0].name)));
        act.truncate(self.spec.budget.max_active.max(1) as usize);
        act.sort_by(|a, b| targets[a.0].name.cmp(&targets[b.0].name));
        act
    }

    /// Runtime positions and normals with the given targets.
    pub(crate) fn runtime_with(&self, sk: &Skinned, channels: &ControlState, targets: &[Target]) -> (Vec<Vec3>, Vec<Vec3>) {
        let act = self.active(&sk.locals, channels, targets);
        let mut normals = self.lbs_normals(sk);
        if act.is_empty() {
            return (sk.p1.clone(), normals);
        }
        let nv = sk.p1.len();
        let mut dp = vec![Vec3::ZERO; nv];
        let mut dn = vec![Vec3::ZERO; nv];
        let mut touched = vec![false; nv];
        for &(k, w) in &act {
            for &(i, d) in &targets[k].delta {
                dp[i as usize] += d * w;
                touched[i as usize] = true;
            }
            for &(i, d) in &targets[k].dnrm {
                dn[i as usize] += d * w;
                touched[i as usize] = true;
            }
        }
        let displaced: Vec<(u32, Vec3)> = (0..nv).filter(|&i| touched[i]).map(|i| (i as u32, v3(self.mesh.positions[i]) + dp[i])).collect();
        let p = self.lbs_of(sk, &displaced);
        for i in (0..nv).filter(|&i| touched[i]) {
            normals[i] = (normal_matrix(sk.m3[i]) * (self.bind_normal(i) + dn[i])).try_normalize().unwrap_or(normals[i]);
        }
        (p, normals)
    }

    fn fit_key(&self, c: &Corr, names: &[String]) -> Result<String> {
        let mask = self.masks[c.elem].as_deref().unwrap_or(&[]);
        let overlap: Vec<&crate::spec::Element> = self
            .spec
            .elements
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != c.elem)
            .filter(|(j, _)| self.masks[*j].as_deref().is_some_and(|m| m.iter().zip(mask).any(|(a, b)| *a > 0.0 && *b > 0.0)))
            .map(|(_, e)| e)
            .collect();
        let v = serde_json::json!({
            "element": self.spec.elements[c.elem],
            "overlap": overlap,
            "samples": names,
            "mesh": self.geometry_hash,
            "rig": self.base_rig.rig_hash().0,
            "signature": self.art.signature,
        });
        Ok(document_content_hash(&v)?.0)
    }

    pub(crate) fn run_fit(&self) -> Result<FitOutcome> {
        let nv = self.mesh.positions.len();
        let threshold = 1e-5 * self.diagonal;
        let l = self.reference_length;
        let mut notes = Vec::new();
        let mut corrs: Vec<Corr> = Vec::new();
        let mut samples: Vec<SampleData> = Vec::new();
        let mut named: Option<Vec<crate::poseset::NamedPose>> = None;
        for (ei, e) in self.spec.elements.iter().enumerate() {
            let ElementSpec::Corrective(c) = &e.spec else {
                continue;
            };
            let (Some(mask), Some(_)) = (self.masks[ei].as_deref(), self.drivers[ei].as_ref()) else {
                continue;
            };
            let verts: Vec<u32> = (0..nv as u32).filter(|&i| mask[i as usize] > 0.0).collect();
            let Recipe::Fit(f) = &c.recipe else {
                corrs.push(Corr { elem: ei, fit: false, verts, samples: Vec::new(), sweeps: 0, mergeable: c.mergeable, affinity: Vec::new() });
                continue;
            };
            let mut states: Vec<(String, ControlState)> = Vec::new();
            if f.samples.is_empty() {
                for s in self.derived_states(&c.driver) {
                    states.push((state_name(&s), s));
                }
            }
            for s in &f.samples {
                match s {
                    Sample::State(st) => {
                        let cs = ControlState { values: st.values.clone() };
                        states.push((state_name(&cs), cs));
                    }
                    Sample::Pose(p) => {
                        let set = named.get_or_insert_with(|| pose_set(&self.art, &PoseClass::GENERATED));
                        match set.iter().find(|np| np.name == p.name) {
                            Some(np) => states.push((np.name.clone(), np.state.clone())),
                            None => notes.push(
                                Diagnostic::warning("deform.unbound", format!("corrective `{}` names pose `{}`, which the pose set lacks", e.id, p.name))
                                    .subject(e.id.clone())
                                    .subject(p.name.clone()),
                            ),
                        }
                    }
                }
            }
            let mut idx = Vec::new();
            for (name, st) in states {
                let k = match samples.iter().position(|s| s.name == name) {
                    Some(k) => k,
                    None => {
                        samples.push(self.sample_data(name, st));
                        samples.len() - 1
                    }
                };
                if !idx.contains(&k) {
                    idx.push(k);
                }
            }
            corrs.push(Corr {
                elem: ei,
                fit: true,
                verts,
                samples: idx,
                sweeps: f.sweeps.clamp(1, 8),
                mergeable: c.mergeable,
                affinity: self.affinity(&c.driver),
            });
        }
        // Driver weight of every corrective at every sample.
        let w: Vec<Vec<f32>> = corrs
            .iter()
            .map(|c| {
                let d = self.drivers[c.elem].as_ref();
                samples.iter().map(|s| d.map_or(0.0, |d| d.eval(&self.rig, &s.sk.locals, &s.state, &self.art))).collect()
            })
            .collect();
        let mut delta: Vec<Vec<Vec3>> = corrs.iter().map(|_| Vec::new()).collect();
        let mut dnrm: Vec<Vec<Vec3>> = corrs.iter().map(|_| Vec::new()).collect();
        let mut fixed = vec![false; corrs.len()];
        let mut keys = vec![String::new(); corrs.len()];
        for (ci, c) in corrs.iter().enumerate() {
            if !c.fit {
                continue;
            }
            delta[ci] = vec![Vec3::ZERO; nv];
            dnrm[ci] = vec![Vec3::ZERO; nv];
            let names: Vec<String> = c.samples.iter().map(|&k| samples[k].name.clone()).collect();
            keys[ci] = self.fit_key(c, &names)?;
            if let Some(cached) = self.fit_cache_in.entries.get(&keys[ci]) {
                for &(i, d) in &cached.delta {
                    if (i as usize) < nv {
                        delta[ci][i as usize] = v3(d);
                    }
                }
                for &(i, d) in &cached.dnrm {
                    if (i as usize) < nv {
                        dnrm[ci][i as usize] = v3(d);
                    }
                }
                fixed[ci] = true;
            }
        }
        let max_sweeps = corrs.iter().filter(|c| c.fit).map(|c| c.sweeps).max().unwrap_or(0);
        let edge: Vec<f32> = (0..self.topo.node_count())
            .map(|n| {
                let nb = self.topo.neighbours(n);
                if nb.is_empty() {
                    0.0
                } else {
                    nb.iter().map(|&k| (self.topo.pos[k as usize] - self.topo.pos[n]).length()).sum::<f32>() / nb.len() as f32
                }
            })
            .collect();
        let mut degenerate_v: Vec<Vec<u32>> = corrs.iter().map(|_| Vec::new()).collect();
        let mut unreached = vec![0u32; corrs.len()];
        for sweep in 0..max_sweeps {
            for ci in 0..corrs.len() {
                let c = &corrs[ci];
                if !c.fit || fixed[ci] || sweep >= c.sweeps {
                    continue;
                }
                let last = sweep + 1 == c.sweeps;
                let mask = self.masks[c.elem].as_deref().unwrap_or(&[]);
                let mut new_d = vec![Vec3::ZERO; nv];
                let mut deg = Vec::new();
                let mut unr = 0u32;
                for &iv in &c.verts {
                    let i = iv as usize;
                    let mut a = DMat3::ZERO;
                    let mut b = DVec3::ZERO;
                    let mut w2 = 0.0f64;
                    let mut solvable = false;
                    for &k in &c.samples {
                        let wk = w[ci][k] as f64;
                        if wk <= 0.0 {
                            continue;
                        }
                        let s = &samples[k];
                        let m = s.sk.m3[i];
                        if m.determinant().abs() >= 1e-3 {
                            solvable = true;
                        }
                        let mut r = s.t[i] - s.sk.p1[i];
                        for (cj, other) in corrs.iter().enumerate() {
                            if cj == ci || !other.fit {
                                continue;
                            }
                            let wj = w[cj][k];
                            if wj > 0.0 && delta[cj][i] != Vec3::ZERO {
                                r -= m * delta[cj][i] * wj;
                            }
                        }
                        let md = m3d(m);
                        a += md.transpose() * md * (wk * wk);
                        b += md.transpose() * d3(r) * wk;
                        w2 += wk * wk;
                    }
                    if w2 < 1e-6 {
                        unr += 1;
                        continue;
                    }
                    if !solvable {
                        deg.push(iv);
                        continue;
                    }
                    let eps = 1e-6 * (a.x_axis.x + a.y_axis.y + a.z_axis.z);
                    if let Some(x) = solve3(a + DMat3::from_diagonal(DVec3::splat(eps)), b) {
                        let d = f3(x) * (mask[i] * c.affinity[i]);
                        let cap = DELTA_EDGES * edge[self.topo.node_of[i] as usize];
                        let len = d.length();
                        new_d[i] = if len > cap && len > 0.0 { d * (cap / len) } else { d };
                    }
                }
                delta[ci] = new_d;
                if last {
                    degenerate_v[ci] = deg;
                    unreached[ci] = unr;
                }
            }
        }
        // Normal deltas.
        for ci in 0..corrs.len() {
            let c = &corrs[ci];
            if !c.fit || fixed[ci] {
                continue;
            }
            let mask = self.masks[c.elem].as_deref().unwrap_or(&[]);
            for &iv in &c.verts {
                let i = iv as usize;
                let mut acc = Vec3::ZERO;
                let mut ws = 0.0f32;
                for &k in &c.samples {
                    let wk = w[ci][k];
                    if wk <= 0.0 {
                        continue;
                    }
                    let s = &samples[k];
                    acc += s.sk.m3[i].transpose() * (s.nt[i] - s.nl[i]) * wk;
                    ws += wk;
                }
                if ws > 0.0 && delta[ci][i] != Vec3::ZERO {
                    dnrm[ci][i] = acc / ws * mask[i];
                }
            }
        }
        let degenerate = self.degenerate_notes(&corrs, &samples, &w, &degenerate_v);
        let guard_gain = self.guard(&corrs, &samples, &w, &fixed, &mut delta, &mut dnrm);

        // Targets: merge groups in document order of their first member.
        let infos: Vec<(usize, bool, bool)> = corrs.iter().map(|c| (c.elem, !c.fit, c.mergeable)).collect();
        let groups = merge_groups(&self.spec, &infos);
        let mut targets: Vec<Target> = Vec::new();
        let mut target_corrs: Vec<Vec<usize>> = Vec::new();
        let mut merged = Vec::new();
        for g in &groups {
            let cis: Vec<usize> = g.iter().map(|&e| corrs.iter().position(|c| c.elem == e).unwrap_or(0)).collect();
            let sculpt = !corrs[cis[0]].fit;
            let mut dp = vec![Vec3::ZERO; nv];
            let mut dn = vec![Vec3::ZERO; nv];
            for &ci in &cis {
                if corrs[ci].fit {
                    for i in 0..nv {
                        dp[i] += delta[ci][i];
                        dn[i] += dnrm[ci][i];
                    }
                } else if let Some(s) = self.sculpts.iter().find(|s| s.element == corrs[ci].elem) {
                    for &(i, d) in &s.delta {
                        dp[i as usize] += d;
                    }
                    for &(i, d) in &s.dnrm {
                        dn[i as usize] += d;
                    }
                }
            }
            let ids: Vec<&str> = g.iter().map(|&e| self.spec.elements[e].id.as_str()).collect();
            let name = format!("corr.{}", ids.join("+"));
            if g.len() > 1 {
                merged.push(MergedGroup { target: name.clone(), members: ids.iter().map(|s| s.to_string()).collect() });
            }
            let dsp = sparse(&dp, threshold);
            let dns: Vec<(u32, Vec3)> = dsp.iter().map(|&(i, _)| (i, dn[i as usize])).collect();
            targets.push(Target { name, driver: g[0], sculpt, delta: dsp, dnrm: dns });
            target_corrs.push(cis);
        }

        // Gains and pruning.
        let tsamples: Vec<Vec<usize>> = target_corrs
            .iter()
            .map(|cis| {
                let mut s: Vec<usize> = cis.iter().flat_map(|&ci| corrs[ci].samples.clone()).collect();
                s.sort_unstable();
                s.dedup();
                s
            })
            .collect();
        let tw = |t: usize, k: usize| -> f32 {
            let ci = target_corrs[t][0];
            w[ci][k]
        };
        let dense_t: Vec<Vec<Vec3>> = targets
            .iter()
            .map(|t| {
                let mut d = vec![Vec3::ZERO; nv];
                for &(i, x) in &t.delta {
                    d[i as usize] = x;
                }
                d
            })
            .collect();
        let fit_targets: Vec<usize> = (0..targets.len()).filter(|&t| !targets[t].sculpt).collect();
        let err_with = |i: usize, k: usize, keep: &dyn Fn(usize) -> bool| -> Vec3 {
            let s = &samples[k];
            let m = s.sk.m3[i];
            let mut e = s.t[i] - s.sk.p1[i];
            for &u in &fit_targets {
                if keep(u) {
                    let wu = tw(u, k);
                    if wu > 0.0 {
                        e -= m * dense_t[u][i] * wu;
                    }
                }
            }
            e
        };
        let l2 = (l * l) as f64;
        let gains: Vec<f32> = (0..targets.len())
            .map(|t| {
                if targets[t].sculpt {
                    return 0.0;
                }
                let mut g = 0.0f64;
                for &k in &tsamples[t] {
                    let wt = tw(t, k);
                    for &(i, d) in &targets[t].delta {
                        let i = i as usize;
                        let ew = err_with(i, k, &|_| true);
                        let eo = ew + samples[k].sk.m3[i] * d * wt;
                        g += (eo.length_squared() as f64 - ew.length_squared() as f64) / l2;
                    }
                }
                g as f32
            })
            .collect();
        let rows: Vec<(String, bool, u32, f32)> = targets.iter().zip(&gains).map(|(t, g)| (t.name.clone(), t.sculpt, t.delta.len() as u32, *g)).collect();
        let keep = prune(&self.spec.budget, &rows);
        let residual = |keep_f: &dyn Fn(usize) -> bool| -> f32 {
            let (mut sum, mut n) = (0.0f64, 0u64);
            for &t in &fit_targets {
                for &k in &tsamples[t] {
                    for &(i, _) in &targets[t].delta {
                        sum += err_with(i as usize, k, keep_f).length_squared() as f64;
                        n += 1;
                    }
                }
            }
            if n == 0 {
                0.0
            } else {
                ((sum / n as f64).sqrt() / l as f64) as f32
            }
        };
        let residual_kept = residual(&|u| keep[u]);
        let residual_all = residual(&|_| true);
        let dropped: Vec<DroppedTarget> =
            (0..targets.len()).filter(|&t| !keep[t]).map(|t| DroppedTarget { target: targets[t].name.clone(), gain: gains[t] }).collect();
        let kept_names: Vec<String> = (0..targets.len()).filter(|&t| keep[t]).map(|t| targets[t].name.clone()).collect();
        let kept: Vec<Target> = targets.iter().zip(&keep).filter(|(_, k)| **k).map(|(t, _)| t.clone()).collect();

        // Reports, on the runtime surface with the kept targets.
        let mut reports = Vec::new();
        for (ci, c) in corrs.iter().enumerate() {
            if !c.fit {
                continue;
            }
            let mut fits = Vec::new();
            for &k in &c.samples {
                let s = &samples[k];
                let mut reference = s.t.clone();
                self.stage_sculpt(&s.sk, &s.state, &mut reference);
                let (runtime, _) = self.runtime_with(&s.sk, &s.state, &kept);
                let (mut sum, mut max) = (0.0f64, 0.0f32);
                for &iv in &c.verts {
                    let e = (reference[iv as usize] - runtime[iv as usize]).length();
                    sum += (e as f64) * (e as f64);
                    max = max.max(e);
                }
                let rms = if c.verts.is_empty() { 0.0 } else { (sum / c.verts.len() as f64).sqrt() as f32 };
                fits.push(SampleFit { pose: s.name.clone(), rms, max, rms_rel: rms / l });
            }
            reports.push(FitReport {
                corrective: self.spec.elements[c.elem].id.clone(),
                samples: fits,
                vertices: delta[ci].iter().filter(|d| d.length() > threshold).count() as u32,
                degenerate: degenerate_v[ci].len() as u32,
                unreached: unreached[ci],
                gain: guard_gain[ci],
            });
        }
        let mut cache = FitCache::default();
        for (ci, c) in corrs.iter().enumerate() {
            if c.fit {
                cache.entries.insert(
                    keys[ci].clone(),
                    CachedFit {
                        delta: sparse(&delta[ci], threshold).into_iter().map(|(i, d)| (i, d.to_array())).collect(),
                        dnrm: sparse(&dnrm[ci], 0.0).into_iter().map(|(i, d)| (i, d.to_array())).collect(),
                    },
                );
            }
        }
        Ok(FitOutcome {
            targets: kept,
            reports,
            budget: BudgetReport { merged, kept: kept_names, dropped, residual_kept, residual_all },
            degenerate,
            notes,
            cache,
        })
    }

    /// Per vertex, the share of a corrective's delta its weight on the driver's bones allows.
    fn affinity(&self, d: &Driver) -> Vec<f32> {
        let nv = self.mesh.positions.len();
        let mut names = Vec::new();
        driver_bones(d, &mut names);
        let bones: Vec<usize> = names.iter().filter_map(|n| self.rig.bone_index(n)).collect();
        if bones.is_empty() || self.mesh.joints.len() != nv || self.mesh.weights.len() != nv {
            return vec![1.0; nv];
        }
        let on = |j: usize| {
            bones.contains(&j) || (crate::select::is_helper(&self.rig, j) && self.rig.bones[j].parent.is_some_and(|p| bones.contains(&(p as usize))))
        };
        (0..nv)
            .map(|i| {
                let w: f32 = (0..4).filter(|&k| self.mesh.weights[i][k] > 0.0 && on(self.mesh.joints[i][k] as usize)).map(|k| self.mesh.weights[i][k]).sum();
                (w / AFFINITY_FULL).clamp(0.0, 1.0)
            })
            .collect()
    }

    /// `|ratio - 1|` of every zone's area ratio (normalised by the expectation) at node positions.
    fn zone_deviation(&self, sk: &Skinned, nodes: &[Vec3]) -> Vec<f32> {
        let rest = self.measure_rest();
        let expect = self.expectations(&self.world_of(sk));
        let area = self.topo.node_areas(nodes);
        let mut sums = vec![(0.0f64, 0.0f64, 0.0f64); rest.zones];
        for (n, &z) in rest.node_zone.iter().enumerate() {
            let e = expect.get(n).map_or(1.0, |e| e.0) as f64;
            let s = &mut sums[z as usize];
            s.0 += area[n];
            s.1 += rest.area_bind[n];
            s.2 += rest.area_bind[n] * e;
        }
        sums.iter().map(|&(p, b, e)| if b > 0.0 && e > 0.0 { ((p / e) - 1.0).abs() as f32 } else { 0.0 }).collect()
    }

    /// Runtime node positions at a sample with every fit corrective at its current delta, the
    /// corrective `skip` left out and `extra` (index, gain) added on top.
    #[allow(clippy::too_many_arguments)]
    fn runtime_nodes(
        &self,
        s: &SampleData,
        w: &[Vec<f32>],
        k: usize,
        corrs: &[Corr],
        delta: &[Vec<Vec3>],
        skip: usize,
        extra: Option<(usize, f32)>,
    ) -> Vec<Vec3> {
        let nv = self.mesh.positions.len();
        let mut dp = vec![Vec3::ZERO; nv];
        for (cj, c) in corrs.iter().enumerate() {
            if !c.fit || cj == skip {
                continue;
            }
            let wk = w[cj][k];
            if wk > 0.0 {
                for i in 0..nv {
                    dp[i] += delta[cj][i] * wk;
                }
            }
        }
        if let Some((ci, g)) = extra {
            let wk = w[ci][k] * g;
            for i in 0..nv {
                dp[i] += delta[ci][i] * wk;
            }
        }
        let displaced: Vec<(u32, Vec3)> = (0..nv).filter(|&i| dp[i] != Vec3::ZERO).map(|i| (i as u32, v3(self.mesh.positions[i]) + dp[i])).collect();
        self.topo.node_positions(&self.lbs_of(&s.sk, &displaced))
    }

    /// The area guard: a corrective that makes any zone's area deviation worse by more than
    /// `GUARD_TOL` at one of its samples is scaled back to the first passing gain.
    #[allow(clippy::too_many_arguments)]
    fn guard(&self, corrs: &[Corr], samples: &[SampleData], w: &[Vec<f32>], fixed: &[bool], delta: &mut [Vec<Vec3>], dnrm: &mut [Vec<Vec3>]) -> Vec<f32> {
        let mut gains = vec![1.0f32; corrs.len()];
        for ci in 0..corrs.len() {
            let c = &corrs[ci];
            if !c.fit || fixed[ci] || delta[ci].iter().all(|d| *d == Vec3::ZERO) {
                continue;
            }
            let ks: Vec<usize> = c.samples.iter().copied().filter(|&k| w[ci][k] > 0.0).collect();
            let base: Vec<Vec<f32>> =
                ks.iter().map(|&k| self.zone_deviation(&samples[k].sk, &self.runtime_nodes(&samples[k], w, k, corrs, delta, ci, None))).collect();
            let mut gain = 0.0;
            for g in GUARD_STEPS {
                let ok = ks.iter().zip(&base).all(|(&k, b)| {
                    let dev = self.zone_deviation(&samples[k].sk, &self.runtime_nodes(&samples[k], w, k, corrs, delta, ci, Some((ci, g))));
                    dev.iter().zip(b).all(|(d, b)| *d <= b + GUARD_TOL)
                });
                if ok {
                    gain = g;
                    break;
                }
            }
            if gain < 1.0 {
                delta[ci].iter_mut().for_each(|d| *d *= gain);
                dnrm[ci].iter_mut().for_each(|d| *d *= gain);
            }
            gains[ci] = gain;
        }
        gains
    }

    fn degenerate_notes(&self, corrs: &[Corr], samples: &[SampleData], w: &[Vec<f32>], deg: &[Vec<u32>]) -> Vec<DegenerateNote> {
        let mut out = Vec::new();
        for (ci, c) in corrs.iter().enumerate() {
            if deg[ci].is_empty() {
                continue;
            }
            let first = deg[ci][0] as usize;
            let region = self.mesh.regions.get(first).map_or(0, |&r| r as usize);
            let node = self.mesh.region_names.get(region).cloned().unwrap_or_default();
            let ts: Vec<f32> = deg[ci].iter().map(|&i| self.mesh.region_t.get(i as usize).copied().unwrap_or(0.0)).collect();
            let lo = ts.iter().copied().fold(f32::MAX, f32::min);
            let hi = ts.iter().copied().fold(f32::MIN, f32::max);
            let mut per_bone: BTreeMap<u16, f32> = BTreeMap::new();
            for &i in &deg[ci] {
                for k in 0..4 {
                    let (j, x) = (self.mesh.joints[i as usize][k], self.mesh.weights[i as usize][k]);
                    if x > 0.0 {
                        *per_bone.entry(j).or_insert(0.0) += x;
                    }
                }
            }
            let bone = per_bone
                .iter()
                .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))
                .and_then(|(&j, _)| self.rig.bones.get(j as usize))
                .map(|b| b.id.clone())
                .unwrap_or_default();
            for &k in &c.samples {
                if w[ci][k] > 0.0 {
                    out.push(DegenerateNote {
                        element: self.spec.elements[c.elem].id.clone(),
                        pose: samples[k].name.clone(),
                        node: node.clone(),
                        t: [lo, hi],
                        bone: bone.clone(),
                        count: deg[ci].len() as u32,
                    });
                }
            }
        }
        out
    }

    /// The fit's degenerate vertices and binding notes.
    pub fn fit_notes(&self) -> Result<(Vec<DegenerateNote>, Vec<Diagnostic>)> {
        let f = self.fit_outcome()?;
        Ok((f.degenerate.clone(), f.notes.clone()))
    }
}
