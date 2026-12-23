//! Other proportions for the same animal. Each bone's share of the body grows about its joint, along
//! the axes the animal stands in, and carries the joints that hang on it along. Turns are left alone,
//! so a clip needs nothing but its distances changed the same way.
use crate::{Beast, Role};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thrum_core::math::Xf;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{Pose, Skeleton};
use thrum_core::Vec3;
use thrum_gltf::Clip;

/// Multiples of what the artist made.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shape {
    pub size: f32,
    pub head: f32,
    pub ears: f32,
    pub neck: f32,
    pub legs: f32,
    pub girth: f32,
    pub tail: f32,
    pub horns: f32,
}

impl Default for Shape {
    fn default() -> Self {
        Shape { size: 1.0, head: 1.0, ears: 1.0, neck: 1.0, legs: 1.0, girth: 1.0, tail: 1.0, horns: 1.0 }
    }
}

/// Where on the animal a facet is, for its markings.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Limb {
    pub leg: bool,
    pub head: bool,
    /// The height from which the back is dark, as a share of the animal's.
    pub back: f32,
}

/// An animal in proportions of its own.
pub struct Body {
    pub mesh: SkinnedMesh,
    pub skel: Skeleton,
    pub clips: BTreeMap<String, Clip>,
    pub height: f32,
    /// From nose to tail, and how far its middle is ahead of where it stands (m).
    pub long: f32,
    pub middle: f32,
    /// Speeds its clips go over the ground at (m/s).
    pub walk: f32,
    pub run: f32,
    pub(crate) limbs: Vec<Limb>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Trunk,
    Head,
    Ear,
    Neck,
    Leg,
    Tail,
    Other,
}

/// All fifteen animals name their bones alike.
fn kind(name: &str) -> Kind {
    let has = |s: &str| name.starts_with(s);
    if has("Ear") {
        Kind::Ear
    } else if has("Head") {
        Kind::Head
    } else if has("Neck") {
        Kind::Neck
    } else if has("Tail") {
        Kind::Tail
    } else if name.contains("Leg") || name.contains("Foot") || name.contains("Shoulder.") || has("FF") {
        Kind::Leg
    } else if has("Back") || has("Torso") || has("Hips") || has("Shoulders") || has("Body") {
        Kind::Trunk
    } else {
        Kind::Other
    }
}

impl Beast {
    pub fn body(&self, shape: &Shape) -> Body {
        let (skel, n) = (&self.skel, self.skel.bones.len());
        let parent = |i: usize| skel.bones[i].parent.map(usize::from);
        let at: Vec<Vec3> = skel.rest_world.iter().map(|x| x.t).collect();
        let mut kinds: Vec<Kind> = skel.bones.iter().map(|b| kind(&b.name)).collect();

        // A foot hangs on the root, not on its leg: find the leg it ends, by the side and the end of the
        // animal it is on. A limb without such a foot is an arm.
        let hung = |i: usize| parent(i).is_some_and(|p| !matches!(kinds[p], Kind::Leg | Kind::Trunk));
        let end = |i: usize| (skel.bones[i].name.contains("Back"), skel.bones[i].name.ends_with(".L"));
        let feet: Vec<(usize, usize)> = (0..n)
            .filter(|i| kinds[*i] == Kind::Leg && hung(*i))
            .filter_map(|f| (0..n).rfind(|l| kinds[*l] == Kind::Leg && !hung(*l) && skel.bones[*l].name.contains("Low") && end(*l) == end(f)).map(|l| (f, l)))
            .collect();
        let mut top: Vec<usize> = (0..n).collect();
        for i in 0..n {
            if let Some(p) = parent(i).filter(|p| kinds[i] == Kind::Leg && kinds[*p] == Kind::Leg) {
                top[i] = top[p];
            }
        }
        let shanks: Vec<usize> = feet.iter().map(|(_, l)| top[*l]).collect();
        let soles: Vec<usize> = feet.iter().map(|(f, _)| *f).collect();
        for i in 0..n {
            if kinds[i] == Kind::Leg && !shanks.contains(&top[i]) && !soles.contains(&top[i]) {
                kinds[i] = Kind::Other;
            }
        }
        let hip = shanks.iter().map(|i| at[*i].y).sum::<f32>() / shanks.len().max(1) as f32;
        let rise = (shape.legs - 1.0) * hip;

        // How every bone's share grows, and where its joint goes. Parents come first.
        let mut grow = vec![Vec3::ONE; n];
        let mut to = at.clone();
        for i in 0..n {
            let Some(p) = parent(i) else { continue };
            to[i] = to[p] + grow[p] * (at[i] - at[p]);
            // The trunk goes up by what the legs gain; everything on it goes with it.
            if kinds[i] == Kind::Trunk && kinds[p] != Kind::Trunk {
                to[i].y += rise;
            }
            grow[i] = match kinds[i] {
                Kind::Trunk => Vec3::new(shape.girth, 1.0 + (shape.girth - 1.0) * 0.55, 1.0),
                Kind::Head => Vec3::splat(shape.head),
                // The first of an ear's bones only: the rest go with it. Some ears hang on the neck.
                Kind::Ear if kinds[p] != Kind::Ear => Vec3::splat(shape.head * shape.ears),
                Kind::Neck => Vec3::new(1.0 + (shape.neck - 1.0) * 0.25, shape.neck, shape.neck),
                Kind::Tail => Vec3::splat(shape.tail),
                // As long as it takes to reach from where the hip has got to down to the ground.
                Kind::Leg if shanks.contains(&i) => {
                    let long = to[i].y / at[i].y.max(1e-3);
                    let thick = 1.0 + (shape.girth - 1.0) * 0.5 + (long - 1.0) * 0.2;
                    Vec3::new(thick, long, thick)
                }
                _ => grow[p],
            };
        }
        // Each foot where its leg ends, and what hangs on the foot with it.
        for i in 0..n {
            if let Some((_, l)) = feet.iter().find(|(f, _)| *f == i) {
                to[i] = to[*l] + grow[*l] * (at[i] - at[*l]);
                grow[i] = grow[*l];
            } else if let Some(p) = parent(i).filter(|_| soles.contains(&top[i])) {
                to[i] = to[p] + grow[p] * (at[i] - at[p]);
                grow[i] = grow[p];
            }
        }

        // The skin: every vertex goes where its bones take it.
        let mut mesh = self.mesh.clone();
        for v in &mut mesh.vertices {
            let (p, normal) = (Vec3::from(v.pos), Vec3::from(v.normal));
            let (mut q, mut m) = (Vec3::ZERO, Vec3::ZERO);
            for (j, w) in v.joints.iter().map(|j| *j as usize).zip(v.weights).filter(|(_, w)| *w > 0.0) {
                q += (to[j] + grow[j] * (p - at[j])) * w;
                m += normal / grow[j] * w;
            }
            v.pos = (q * shape.size).into();
            v.normal = m.normalize_or(Vec3::Y).into();
        }
        self.grow_horns(&mut mesh, shape.horns);

        // The bones, and the same distances in every pose of every clip.
        let turn: Vec<_> = skel.rest_world.iter().map(|x| x.r).collect();
        let mut new = skel.clone();
        for i in 0..n {
            let (o, r) = parent(i).map_or((Vec3::ZERO, thrum_core::Quat::IDENTITY), |p| (to[p], turn[p]));
            new.bones[i].rest = Xf::new(r.inverse() * (to[i] - o) * shape.size, skel.bones[i].rest.r);
        }
        new.refresh_rest_world();
        let stretch = |i: usize, t: Vec3| {
            let Some(p) = parent(i) else { return t * shape.size };
            // In the parent's own axes, as clips are written.
            let grown = turn[p].inverse() * (grow[p] * (turn[p] * t));
            let lifted = to[i] - to[p] - grow[p] * (at[i] - at[p]);
            (grown + turn[p].inverse() * lifted) * shape.size
        };
        let world = |pose: &Pose| {
            let mut w: Vec<Xf> = Vec::with_capacity(n);
            for (i, x) in pose.local.iter().enumerate() {
                w.push(parent(i).map_or(*x, |p| w[p].mul(x)));
            }
            w
        };
        let long = feet.iter().map(|(f, _)| grow[*f].y).sum::<f32>() / feet.len().max(1) as f32 * shape.size;
        let mut clips = self.clips.clone();
        for pose in clips.values_mut().flat_map(|c| &mut c.poses) {
            let old = world(pose);
            for (i, x) in pose.local.iter_mut().enumerate() {
                x.t = stretch(i, x.t);
            }
            // A foot stays on the end of its leg, turned as it was.
            let mut now = world(pose);
            for (f, l) in &feet {
                let along = turn[*l] * (old[*l].r.inverse() * (old[*f].t - old[*l].t));
                now[*f] = Xf::new(now[*l].t + now[*l].r * (turn[*l].inverse() * (grow[*l] * along)) * shape.size, old[*f].r);
            }
            // And the lowest of them as far off the ground as the longer leg would have it.
            let low = |w: &[Xf]| feet.iter().map(|(f, _)| w[*f].t.y).fold(f32::MAX, f32::min);
            let lift = if feet.is_empty() { 0.0 } else { low(&old) * long - low(&now) };
            for i in 0..n {
                let Some(p) = parent(i) else { continue };
                let foot = soles.contains(&i);
                if foot || kinds[i] == Kind::Trunk && kinds[p] != Kind::Trunk {
                    let up = Xf::new(now[i].t + Vec3::Y * lift, now[i].r);
                    pose.local[i] = now[p].inverse().mul(&up);
                }
            }
        }

        // A bigger head or a longer tail would go into the ground where the artist's just reaches it.
        let branch = |want: &[Kind]| -> Option<(usize, Vec<usize>)> {
            let first = (0..n).find(|i| kinds[*i] == want[0] && parent(*i).is_some_and(|p| kinds[p] == Kind::Trunk))?;
            Some((first, (0..mesh.vertices.len()).filter(|v| want.contains(&kinds[mesh.vertices[*v].joints[0] as usize])).step_by(2).collect()))
        };
        let reaches: Vec<_> = [branch(&[Kind::Neck, Kind::Head, Kind::Ear]), branch(&[Kind::Tail])].into_iter().flatten().collect();
        if *shape != Shape::default() {
            let ground = -0.01 * self.about.height * shape.size;
            for pose in clips.iter_mut().filter(|(name, _)| *name != "die").flat_map(|(_, c)| &mut c.poses) {
                for (bone, vs) in &reaches {
                    for _ in 0..5 {
                        let m = pose.skin_matrices(&new, &thrum_core::Mat4::IDENTITY);
                        let lowest = vs
                            .iter()
                            .map(|v| m[mesh.vertices[*v].joints[0] as usize].transform_point3(mesh.vertices[*v].pos.into()))
                            .min_by(|a, b| a.y.total_cmp(&b.y));
                        let Some(q) = lowest.filter(|q| q.y < ground) else { break };
                        let w = world(pose);
                        // Straight up for that point, whichever way the tail happens to be swung.
                        let out = (q - w[*bone].t).with_y(0.0);
                        let away = out.length();
                        if away < 0.12 * self.about.height * shape.size {
                            break;
                        }
                        let by = thrum_core::Quat::from_axis_angle((out / away).cross(Vec3::Y), ((ground - q.y) / away * 1.1).min(0.3));
                        let p = parent(*bone).map_or(thrum_core::Quat::IDENTITY, |p| w[p].r);
                        pose.local[*bone].r = (p.inverse() * by * w[*bone].r).normalize();
                    }
                }
            }
        }

        let (lo, hi) = mesh.bounds();
        let pace = shape.size * (1.0 + (shape.legs - 1.0) * 0.9);
        let speed = |m: &str| self.about.moves.get(m).copied().unwrap_or(1.0).max(0.1) * pace;
        let trunk_top = self.trunk_top(&kinds);
        let limbs = (self.mesh.vertices.chunks_exact(3))
            .map(|t| {
                let k = kinds[t[0].joints[0] as usize];
                Limb { leg: k == Kind::Leg, head: matches!(k, Kind::Head | Kind::Ear), back: trunk_top }
            })
            .collect();
        Body { height: hi.y - lo.y, long: hi.z - lo.z, middle: (hi.z + lo.z) * 0.5, walk: speed("walk"), run: speed("run"), mesh, skel: new, clips, limbs }
    }

    /// From what height, as a share of the animal's, its trunk is back rather than flank.
    fn trunk_top(&self, kinds: &[Kind]) -> f32 {
        let mut ys: Vec<f32> = self.mesh.vertices.iter().filter(|v| kinds[v.joints[0] as usize] == Kind::Trunk).map(|v| v.pos[1]).collect();
        ys.sort_by(f32::total_cmp);
        ys.get(ys.len() * 7 / 10).map_or(0.6, |y| y / self.about.height)
    }

    /// Horns, plates and crests grow from where each is rooted.
    fn grow_horns(&self, mesh: &mut SkinnedMesh, by: f32) {
        if (by - 1.0).abs() < 1e-3 {
            return;
        }
        // Facets that touch belong to the same horn.
        let key = |v: usize| self.mesh.vertices[v].pos.map(|x| (x * 2000.0).round() as i32);
        let horn: Vec<usize> = (0..self.roles.len()).filter(|t| self.roles[*t] == Role::Horn).collect();
        let mut of: BTreeMap<[i32; 3], usize> = BTreeMap::new();
        let mut group: Vec<usize> = (0..horn.len()).collect();
        fn root(group: &mut [usize], mut i: usize) -> usize {
            while group[i] != i {
                group[i] = group[group[i]];
                i = group[i];
            }
            i
        }
        for (g, t) in horn.iter().enumerate() {
            for v in t * 3..t * 3 + 3 {
                let other = *of.entry(key(v)).or_insert(g);
                let (a, b) = (root(&mut group, g), root(&mut group, other));
                group[a] = b;
            }
        }
        let mut horns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (g, t) in horn.iter().enumerate() {
            horns.entry(root(&mut group, g)).or_default().extend(t * 3..t * 3 + 3);
        }
        // Rooted where it meets the rest of the animal, or else at its lowest.
        let body: std::collections::BTreeSet<[i32; 3]> =
            (0..self.roles.len()).filter(|t| self.roles[*t] != Role::Horn).flat_map(|t| t * 3..t * 3 + 3).map(key).collect();
        for vs in horns.values() {
            let mut foot: Vec<Vec3> = vs.iter().filter(|v| body.contains(&key(**v))).map(|v| Vec3::from(mesh.vertices[*v].pos)).collect();
            if foot.is_empty() {
                let low = vs.iter().map(|v| mesh.vertices[*v].pos[1]).fold(f32::MAX, f32::min);
                foot = vs.iter().map(|v| Vec3::from(mesh.vertices[*v].pos)).filter(|p| p.y < low + 0.03).collect();
            }
            let anchor = foot.iter().sum::<Vec3>() / foot.len() as f32;
            for v in vs {
                let p = Vec3::from(mesh.vertices[*v].pos);
                mesh.vertices[*v].pos = (anchor + (p - anchor) * by).into();
            }
        }
    }
}
