//! The physical description of a creature: rigid segments with mass properties, convex
//! colliders and skin classes, the joints between them and the muscle limits of each joint.
//! Nothing here depends on rapier; [`crate::body::PhysicalBody`] turns it into a live world.
use crate::voxel::{dominant_bone, voxelise};
use serde::{Deserialize, Serialize};
use thrum_core::math::Xf;
use thrum_core::mesh::SkinnedMesh;
use thrum_core::skeleton::{BoneRole, ChainKind, Skeleton};
use thrum_core::{Quat, Vec3};

/// Specific muscle stress (Pa).
pub const MUSCLE_STRESS: f32 = 300_000.0;
/// Fraction of a joint's cross-section that is muscle.
pub const MUSCLE_AREA_FRACTION: f32 = 0.5;
/// Muscle moment arm as a fraction of the equivalent radius of the cross-section. Limb extensors
/// insert on bony levers that reach about as far from the joint as the limb is thick there (the
/// olecranon at the elbow, the patella at the knee, the calcaneus at the hock), so the lever is
/// about the joint's radius. (It was 0.3, which made every extensor about a third as strong as
/// its anatomy allows: a 41 kg dog's forelegs could not carry half its weight in a crouch.)
pub const MOMENT_ARM_FRACTION: f32 = 1.0;
/// Muscle shortening speed, in fibre lengths per second.
pub const MUSCLE_SPEED: f32 = 10.0;
/// Fibre length as a fraction of the shorter adjacent segment.
pub const FIBRE_FRACTION: f32 = 0.6;
/// Mechanical power per kilogram of muscle (W/kg).
pub const MUSCLE_POWER: f32 = 250.0;
/// Muscle mass as a fraction of the adjacent segment masses.
pub const MUSCLE_MASS_FRACTION: f32 = 0.45;

/// Most voxel cells along the longest extent, however thin the limbs.
pub const MAX_CELLS: u32 = 200;

/// Density of fur volume (tufts, plumes, ruffs, manes): hair and the air trapped in it (kg/m³).
pub const FUR_DENSITY: f32 = 100.0;

/// What covers a segment where it meets the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkinClass {
    Fur,
    Pad,
    Keratin,
    /// Anisotropic friction (snake belly).
    Scales,
}

impl SkinClass {
    /// Coulomb coefficient of the isotropic classes; the solver coefficient of scales.
    pub fn solver_friction(self) -> f32 {
        match self {
            SkinClass::Fur => 0.8,
            SkinClass::Pad => 1.0,
            SkinClass::Keratin => 0.6,
            SkinClass::Scales => SCALES_FORWARD,
        }
    }
}

/// Belly scale friction (Hu et al., PNAS 2009): forward, backward and transverse.
pub const SCALES_FORWARD: f32 = 0.11;
pub const SCALES_BACKWARD: f32 = 0.14;
pub const SCALES_TRANSVERSE: f32 = 0.19;

/// Density and skin class of the tissue under every mesh vertex.
///
/// An empty vector means "use the default for every vertex". Generated creatures can build
/// this from the generator's per-vertex tissue with [`TissueInput::from_generated_tissue`];
/// the bridged `SkinnedMesh` itself carries no tissue, so part-based creatures use
/// [`TissueInput::uniform`] or [`TissueInput::per_part`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TissueInput {
    pub default_density: f32,
    pub default_skin: SkinClass,
    /// kg/m³ per vertex, or empty.
    pub density: Vec<f32>,
    /// Per vertex, or empty.
    pub skin: Vec<SkinClass>,
}

impl TissueInput {
    /// One density and one skin class for the whole body.
    pub fn uniform(density: f32, skin: SkinClass) -> Self {
        Self { default_density: density, default_skin: skin, density: Vec::new(), skin: Vec::new() }
    }

    /// Flesh at 1000 kg/m³ under fur.
    pub fn flesh() -> Self {
        Self::uniform(1000.0, SkinClass::Fur)
    }

    /// Per-vertex values from the generator's tissue indices (`Tissue::index`). Keratin and
    /// pad tissue get their own skin class; everything else gets `body_skin`.
    pub fn from_generated_tissue(tissue: &[u8], body_skin: SkinClass) -> Self {
        use thrum_gen_core::Tissue;
        let mut density = Vec::with_capacity(tissue.len());
        let mut skin = Vec::with_capacity(tissue.len());
        for &t in tissue {
            let t = Tissue::from_index(t);
            density.push(thrum_gen_anatomy::tissue_density(t));
            skin.push(match t {
                Tissue::Keratin => SkinClass::Keratin,
                Tissue::Pad => SkinClass::Pad,
                Tissue::Fur => SkinClass::Fur,
                _ => body_skin,
            });
        }
        Self { default_density: 1000.0, default_skin: body_skin, density, skin }
    }

    /// Per-vertex values from the generator's tissue and material zones. Vertices in a zone
    /// named like fur (`mane`, `fur`, `tuft`, `clump`, `ruff`, `plume`) are fur: `FUR_DENSITY`.
    pub fn from_generated(tissue: &[u8], zones: &[u16], zone_names: &[String], body_skin: SkinClass) -> Self {
        let mut t = Self::from_generated_tissue(tissue, body_skin);
        let furry: Vec<bool> = zone_names
            .iter()
            .map(|n| {
                let n = n.to_lowercase();
                ["mane", "fur", "tuft", "clump", "ruff", "plume"].iter().any(|k| n.contains(k))
            })
            .collect();
        if t.density.len() == zones.len() {
            for (i, z) in zones.iter().enumerate() {
                if furry.get(*z as usize).copied().unwrap_or(false) {
                    t.density[i] = FUR_DENSITY;
                    t.skin[i] = SkinClass::Fur;
                }
            }
        }
        t
    }

    /// Per-vertex values for a part-based creature: `tuft` parts are fur, horns keratin, the rest
    /// flesh under fur.
    pub fn for_creature(def: &thrum_core::def::CreatureDef, mesh: &SkinnedMesh) -> Self {
        use thrum_core::def::PartKind;
        Self::per_part(mesh, |name| {
            let id = name.strip_suffix(".l").or_else(|| name.strip_suffix(".r")).unwrap_or(name);
            match def.part(id).map(|p| p.kind) {
                Some(PartKind::Tuft) => (FUR_DENSITY, SkinClass::Fur),
                Some(PartKind::Horn) => (1300.0, SkinClass::Keratin),
                _ => (1000.0, SkinClass::Fur),
            }
        })
    }

    /// Per-vertex values chosen by the name of the part each vertex belongs to.
    pub fn per_part(mesh: &SkinnedMesh, f: impl Fn(&str) -> (f32, SkinClass)) -> Self {
        let table: Vec<(f32, SkinClass)> = mesh.parts.iter().map(|p| f(p)).collect();
        let mut density = Vec::with_capacity(mesh.vertices.len());
        let mut skin = Vec::with_capacity(mesh.vertices.len());
        for p in &mesh.vertex_part {
            let (d, s) = table.get(*p as usize).copied().unwrap_or((1000.0, SkinClass::Fur));
            density.push(d);
            skin.push(s);
        }
        Self { default_density: 1000.0, default_skin: SkinClass::Fur, density, skin }
    }

    pub fn density_at(&self, vertex: usize) -> f32 {
        self.density.get(vertex).copied().unwrap_or(self.default_density)
    }

    pub fn skin_at(&self, vertex: usize) -> SkinClass {
        self.skin.get(vertex).copied().unwrap_or(self.default_skin)
    }
}

/// Voxelisation and simplification settings.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuildOptions {
    /// The voxel cell is the longest extent divided by this (the design asks for at least 40).
    pub cells_along_longest: u32,
    /// A bone with fewer voxels (counting merged children) merges into its parent segment.
    pub min_voxels: usize,
    /// Most vertices of a segment's convex collider.
    pub max_hull_points: usize,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self { cells_along_longest: 40, min_voxels: 8, max_hull_points: 48 }
    }
}

/// One rigid segment: the bones merged into it, its mass properties and its collider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SegmentDesc {
    /// Name of the primary bone.
    pub name: String,
    /// The primary bone; the segment frame is this bone's rest frame.
    pub bone: usize,
    /// Every bone merged into this segment (the primary bone first), in bone order.
    pub bones: Vec<usize>,
    pub mass: f32,
    pub volume: f32,
    /// Centre of mass in the segment frame.
    pub com: Vec3,
    /// Inertia tensor about the centre of mass, in the segment frame, row-major.
    pub inertia: [[f32; 3]; 3],
    /// Convex collider points (at most `max_hull_points`) in the segment frame.
    pub hull: Vec<Vec3>,
    pub skin: SkinClass,
    /// Segment frame in model space at rest (the primary bone's rest world transform).
    pub rest: Xf,
    /// Extent of the collider along the primary bone's axis (m).
    pub length: f32,
    /// Typical cross-section perpendicular to the bone (m²): the median over slabs two cells
    /// thick along the bone axis of the segment's voxels (volume over length without voxels).
    #[serde(default)]
    pub median_section: f32,
}

impl SegmentDesc {
    /// True when the inertia tensor is symmetric positive definite (Sylvester's criterion).
    pub fn inertia_positive_definite(&self) -> bool {
        let m = &self.inertia;
        let a = |i: usize, j: usize| m[i][j] as f64;
        if self.mass.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) || m.iter().flatten().any(|v| !v.is_finite()) {
            return false;
        }
        let d1 = a(0, 0);
        let d2 = a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0);
        let d3 = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
            + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
        d1 > 0.0 && d2 > 0.0 && d3 > 0.0
    }
}

/// Actuator limits of one joint. Every number follows from the body (docs/physics.md).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MuscleDesc {
    /// The belly's largest cross-section perpendicular to its bone (m²): the muscles that move
    /// a joint lie in the segment proximal to it (the thigh moves the knee). For the first joint
    /// of a limb the belly is the limb's own proximal segment.
    pub area: f32,
    /// The limb's cross-section at the joint (m²), where the tendons insert: the smaller of the
    /// two adjoining segments' median cross-sections. (A slab at the joint itself is cut by the
    /// nearest-vertex boundary between the segments and catches almost nothing.)
    pub joint_area: f32,
    /// Equivalent radius of `joint_area` (m).
    pub radius: f32,
    /// Muscle moment arm `MOMENT_ARM_FRACTION * radius` (m).
    pub moment_arm: f32,
    /// Fibre length (m).
    pub fibre_length: f32,
    /// Mass of the belly's muscle shared to this joint (kg).
    pub muscle_mass: f32,
    /// Peak torque (N m).
    pub tau_max: f32,
    /// Peak joint speed (rad/s).
    pub omega_max: f32,
    /// Peak power (W).
    pub p_max: f32,
}

/// A spherical joint between two segments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JointDesc {
    /// Name of the child's primary bone.
    pub name: String,
    /// Skeleton parent segment and child segment.
    pub parent: usize,
    pub child: usize,
    /// Joint frame in the parent segment frame at rest; the child's frame is the joint frame.
    pub parent_anchor: Xf,
    /// Swing cone half angle and twist half range (rad).
    pub swing: f32,
    pub twist: f32,
    pub muscle: MuscleDesc,
    /// Effective (reduced) rotational inertia at rest, used for servo gains (kg m²).
    pub effective_inertia: f32,
}

/// Everything the physics layer knows about a creature's body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhysicalBodyDesc {
    pub segments: Vec<SegmentDesc>,
    /// Joints in child-segment order; joint `i` is addressed by servo target `i`.
    pub joints: Vec<JointDesc>,
    /// Segment of every bone.
    pub bone_segment: Vec<usize>,
    /// Rest transform of every bone relative to its segment frame.
    pub bone_in_segment: Vec<Xf>,
    /// Segment the multibody is rooted at (the hips).
    pub root_segment: usize,
    /// Voxel cell size used (m).
    pub cell: f32,
    pub bounds_lo: Vec3,
    pub bounds_hi: Vec3,
    /// Segments whose mass and collider come from a capsule because the mesh gave them no
    /// volume at this resolution. Empty for a well-resolved body.
    pub fallbacks: Vec<String>,
}

impl PhysicalBodyDesc {
    /// Build with the default options (cell at most 1/40 of the longest extent).
    pub fn build(skeleton: &Skeleton, mesh: &SkinnedMesh, tissue: &TissueInput) -> Result<Self, String> {
        Self::build_with(skeleton, mesh, tissue, &BuildOptions::default())
    }

    pub fn build_with(skeleton: &Skeleton, mesh: &SkinnedMesh, tissue: &TissueInput, opts: &BuildOptions) -> Result<Self, String> {
        build(skeleton, mesh, tissue, opts)
    }

    /// Check every segment and joint for finite, positive, well-conditioned values. `build` runs
    /// this, so a bad body is an error naming the segment or joint and the value, not NaN later.
    pub fn validate(&self) -> Result<(), String> {
        let pos = |name: &str, what: &str, v: f32| -> Result<(), String> {
            if v.is_finite() && v > 0.0 {
                Ok(())
            } else {
                Err(format!("`{name}`: {what} is {v}"))
            }
        };
        let total = self.total_mass();
        for s in &self.segments {
            pos(&s.name, "mass", s.mass)?;
            if s.mass < total * 1e-5 {
                return Err(format!(
                    "`{}`: mass {} kg is under 1e-5 of the body's {} kg; the solver cannot keep such a light link stable",
                    s.name, s.mass, total
                ));
            }
            pos(&s.name, "volume", s.volume)?;
            pos(&s.name, "length", s.length)?;
            if !s.com.is_finite() || !s.rest.t.is_finite() || !s.rest.r.is_finite() {
                return Err(format!("`{}`: centre of mass or rest frame is not finite", s.name));
            }
            if !s.inertia_positive_definite() {
                return Err(format!("`{}`: inertia {:?} is not finite and positive definite (mass {})", s.name, s.inertia, s.mass));
            }
            // Conditioning: the smallest principal moment against the largest (diagonal bound).
            let d = [s.inertia[0][0], s.inertia[1][1], s.inertia[2][2]];
            let (lo, hi) = (d.iter().cloned().fold(f32::INFINITY, f32::min), d.iter().cloned().fold(0.0, f32::max));
            if lo < hi * 1e-7 {
                return Err(format!("`{}`: inertia is badly conditioned, diagonal {:?}", s.name, d));
            }
            if s.hull.len() < 4 || s.hull.iter().any(|p| !p.is_finite()) {
                return Err(format!("`{}`: collider has {} points or a non-finite point", s.name, s.hull.len()));
            }
            if !is_solid(&s.hull, self.cell * 0.01) {
                return Err(format!("`{}`: collider points are coplanar or collinear", s.name));
            }
        }
        for j in &self.joints {
            let m = &j.muscle;
            for (what, v) in [
                ("belly area", m.area),
                ("joint area", m.joint_area),
                ("radius", m.radius),
                ("moment arm", m.moment_arm),
                ("fibre length", m.fibre_length),
                ("muscle mass", m.muscle_mass),
                ("tau_max", m.tau_max),
                ("omega_max", m.omega_max),
                ("p_max", m.p_max),
                ("effective inertia", j.effective_inertia),
            ] {
                pos(&j.name, what, v)?;
            }
            if !j.parent_anchor.t.is_finite() || !j.parent_anchor.r.is_finite() || !j.swing.is_finite() || !j.twist.is_finite() {
                return Err(format!("`{}`: joint frame or limits are not finite", j.name));
            }
        }
        Ok(())
    }

    pub fn total_mass(&self) -> f32 {
        self.segments.iter().map(|s| s.mass).sum()
    }

    /// Lowest collider point of the rest pose, in model space (m).
    pub fn lowest_point_y(&self) -> f32 {
        let mut y = f32::INFINITY;
        for s in &self.segments {
            for p in &s.hull {
                y = y.min(s.rest.point(*p).y);
            }
        }
        y
    }

    /// Longest extent of the body (m).
    pub fn extent(&self) -> f32 {
        (self.bounds_hi - self.bounds_lo).max_element()
    }
}

/// Inertia tensor of a segment rotated into the model frame.
fn rotate_inertia(i: &[[f32; 3]; 3], q: Quat) -> [[f64; 3]; 3] {
    let m = glam_mat3(q);
    let a: [[f64; 3]; 3] =
        [[i[0][0] as f64, i[0][1] as f64, i[0][2] as f64], [i[1][0] as f64, i[1][1] as f64, i[1][2] as f64], [i[2][0] as f64, i[2][1] as f64, i[2][2] as f64]];
    // R A R^T
    let mut ra = [[0.0f64; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            for k in 0..3 {
                ra[r][c] += m[r][k] * a[k][c];
            }
        }
    }
    let mut out = [[0.0f64; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            for k in 0..3 {
                out[r][c] += ra[r][k] * m[c][k];
            }
        }
    }
    out
}

/// Row-major rotation matrix of a quaternion.
fn glam_mat3(q: Quat) -> [[f64; 3]; 3] {
    let m = thrum_core::glam::Mat3::from_quat(q);
    let c = m.to_cols_array_2d();
    // glam is column-major: c[col][row].
    let mut out = [[0.0f64; 3]; 3];
    for r in 0..3 {
        for k in 0..3 {
            out[r][k] = c[k][r] as f64;
        }
    }
    out
}

/// Scalar rotational inertia (mean of the principal moments) of a set of segments about `anchor`.
type WorldProps = (f64, [f64; 3], [[f64; 3]; 3]);

fn inertia_about(segs: &[WorldProps], anchor: [f64; 3]) -> f64 {
    let mut tr = 0.0;
    for (m, com, iw) in segs {
        let d = [com[0] - anchor[0], com[1] - anchor[1], com[2] - anchor[2]];
        let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        tr += iw[0][0] + iw[1][1] + iw[2][2] + m * 2.0 * d2;
    }
    tr / 3.0
}

fn build(skel: &Skeleton, mesh: &SkinnedMesh, tissue: &TissueInput, opts: &BuildOptions) -> Result<PhysicalBodyDesc, String> {
    skel.check()?;
    let n = skel.bones.len();
    if n == 0 {
        return Err("skeleton has no bones".into());
    }
    let nv = mesh.vertices.len();
    if !tissue.density.is_empty() && tissue.density.len() != nv {
        return Err(format!("tissue has {} densities for {} vertices", tissue.density.len(), nv));
    }
    if !tissue.skin.is_empty() && tissue.skin.len() != nv {
        return Err(format!("tissue has {} skin classes for {} vertices", tissue.skin.len(), nv));
    }
    for (i, v) in mesh.vertices.iter().enumerate() {
        for k in 0..4 {
            if v.weights[k] > 0.0 && v.joints[k] as usize >= n {
                return Err(format!("vertex {i} is skinned to bone {} but the skeleton has {n}", v.joints[k]));
            }
        }
    }
    let rest: Vec<Xf> = if skel.rest_world.len() == n { skel.rest_world.clone() } else { skel.rest_pose().world(skel) };

    // Articulation never depends on resolution: bones of limbs, spine, neck and tail keep a
    // segment of their own however little volume they have.
    let mut protected = vec![false; n];
    for chain in &skel.chains {
        if matches!(chain.kind, ChainKind::Leg | ChainKind::Arm | ChainKind::Spine | ChainKind::Neck | ChainKind::Tail) {
            for b in &chain.bones {
                protected[*b as usize] = true;
            }
        }
    }
    // The voxel cell never exceeds 2.5 cells across the thinnest chain bone, so a coarse request
    // cannot remove a limb: min(extent / cells, thinnest radius / 2.5), at most MAX_CELLS cells.
    let (blo, bhi) = mesh.bounds();
    let longest = (bhi - blo).max_element().max(1e-6);
    let mut cell_target = longest / opts.cells_along_longest.max(4) as f32;
    let mut radii: Vec<(f32, u32)> = vec![(0.0, 0); n];
    for v in &mesh.vertices {
        let b = (dominant_bone(v.joints, v.weights) as usize).min(n - 1);
        if protected[b] {
            let axis = rest[b].r * Vec3::Y;
            let rel = Vec3::from(v.pos) - rest[b].t;
            let along = rel.dot(axis).clamp(0.0, skel.bones[b].length.max(1e-4));
            radii[b].0 += (rel - axis * along).length();
            radii[b].1 += 1;
        }
    }
    let thinnest = radii.iter().filter(|(_, c)| *c >= 6).map(|(sum, c)| sum / *c as f32).filter(|r| *r > 1e-5).fold(f32::INFINITY, f32::min);
    if thinnest.is_finite() {
        cell_target = cell_target.min(thinnest / 2.5);
    }
    let cells = ((longest / cell_target).ceil() as u32).clamp(4, opts.cells_along_longest.max(MAX_CELLS));
    let vox = voxelise(mesh, tissue, cells)?;
    let cell = vox.cell;
    let parent_of = |b: usize| skel.bones[b].parent.map(|p| p as usize);

    // Which bones keep a segment of their own.
    let mut count = vec![0usize; n];
    for s in &vox.samples {
        count[(s.bone as usize).min(n - 1)] += 1;
    }
    let mut merged = count.clone();
    let mut surv = vec![false; n];
    for b in (0..n).rev() {
        if merged[b] >= opts.min_voxels.max(1) || protected[b] {
            surv[b] = true;
        } else if let Some(p) = parent_of(b) {
            merged[p] += merged[b];
        }
    }
    if !surv.iter().any(|s| *s) {
        let best = (0..n).max_by(|a, b| count[*a].cmp(&count[*b]).then(b.cmp(a))).unwrap_or(0);
        surv[best] = true;
    }
    let has_surviving_ancestor = |b: usize| {
        let mut a = parent_of(b);
        while let Some(p) = a {
            if surv[p] {
                return true;
            }
            a = parent_of(p);
        }
        false
    };
    let top: Vec<usize> = (0..n).filter(|b| surv[*b] && !has_surviving_ancestor(*b)).collect();
    // The skeleton's root bone has no volume of its own: it follows the heaviest top-level segment.
    let h = if surv[0] { 0 } else { top.iter().copied().max_by(|a, b| merged[*a].cmp(&merged[*b]).then(b.cmp(a))).unwrap_or(0) };
    let mut seg_bone = vec![0usize; n];
    for b in 0..n {
        seg_bone[b] = if surv[b] {
            b
        } else if b == 0 {
            h
        } else {
            seg_bone[parent_of(b).unwrap_or(0)]
        };
    }
    let prim: Vec<usize> = (0..n).filter(|b| surv[*b]).collect();
    let mut seg_index = vec![usize::MAX; n];
    for (i, b) in prim.iter().enumerate() {
        seg_index[*b] = i;
    }
    let bone_segment: Vec<usize> = (0..n).map(|b| seg_index[seg_bone[b]]).collect();
    let ns = prim.len();

    // Mass properties from the voxels.
    let cell64 = cell as f64;
    let cell3 = cell64 * cell64 * cell64;
    let mut mass = vec![0.0f64; ns];
    let mut first = vec![[0.0f64; 3]; ns];
    let mut second = vec![[[0.0f64; 3]; 3]; ns];
    let frames: Vec<Xf> = prim.iter().map(|b| rest[*b]).collect();
    let frames_inv: Vec<Xf> = frames.iter().map(|f| f.inverse()).collect();
    let mut seg_vox: Vec<Vec<usize>> = vec![Vec::new(); ns];
    let mut volume = vec![0.0f64; ns];
    for (vi, s) in vox.samples.iter().enumerate() {
        let sg = bone_segment[(s.bone as usize).min(n - 1)];
        let p = frames_inv[sg].point(s.centre);
        let p = [p.x as f64, p.y as f64, p.z as f64];
        let m = s.density as f64 * cell3;
        mass[sg] += m;
        volume[sg] += cell3;
        for r in 0..3 {
            first[sg][r] += m * p[r];
            for c in 0..3 {
                second[sg][r][c] += m * p[r] * p[c];
            }
            // A voxel is a cube: its own second moment.
            second[sg][r][r] += m * cell64 * cell64 / 12.0;
        }
        seg_vox[sg].push(vi);
    }

    // Vertex groups per segment: collider points and skin class.
    let mut hull_src: Vec<Vec<Vec3>> = vec![Vec::new(); ns];
    let mut skin_votes = vec![[0u32; 4]; ns];
    for (vi, v) in mesh.vertices.iter().enumerate() {
        let sg = bone_segment[(dominant_bone(v.joints, v.weights) as usize).min(n - 1)];
        hull_src[sg].push(frames_inv[sg].point(Vec3::from(v.pos)));
        skin_votes[sg][tissue.skin_at(vi) as usize] += 1;
    }

    let mut segments = Vec::with_capacity(ns);
    let mut fallbacks: Vec<String> = Vec::new();
    for sg in 0..ns {
        let b = prim[sg];
        // A chain bone without voxels: a capsule around the bone, as wide as the mesh is there.
        let mut capsule: Vec<Vec3> = Vec::new();
        if mass[sg] <= 0.0 {
            fallbacks.push(skel.bones[b].name.clone());
            let len = skel.bones[b].length.max(cell);
            let radii: Vec<f32> = hull_src[sg].iter().map(|p| (p.x * p.x + p.z * p.z).sqrt()).collect();
            let r = if radii.is_empty() { (0.1 * len).max(cell) } else { (radii.iter().sum::<f32>() / radii.len() as f32).max(0.25 * cell) };
            let (l64, r64) = (len as f64, r as f64);
            let pi = std::f64::consts::PI;
            let vol = pi * r64 * r64 * l64 + 4.0 / 3.0 * pi * r64.powi(3);
            let m = tissue.default_density as f64 * vol;
            let cy = l64 / 2.0;
            // Inertia about the centre of mass of a solid cylinder along Y (the caps are ignored).
            let ixz = m * (3.0 * r64 * r64 + l64 * l64) / 12.0;
            let iy = 0.5 * m * r64 * r64;
            let i_diag = [ixz, iy, ixz];
            let half_tr = (i_diag[0] + i_diag[1] + i_diag[2]) / 2.0;
            mass[sg] = m;
            volume[sg] = vol;
            first[sg] = [0.0, m * cy, 0.0];
            let c = [0.0, cy, 0.0];
            for r_ in 0..3 {
                for k in 0..3 {
                    second[sg][r_][k] = (if r_ == k { half_tr - i_diag[r_] } else { 0.0 }) + m * c[r_] * c[k];
                }
            }
            for ring in 0..2 {
                for k in 0..8 {
                    let a = std::f32::consts::TAU * k as f32 / 8.0;
                    capsule.push(Vec3::new(r * a.cos(), ring as f32 * len, r * a.sin()));
                }
            }
            capsule.push(Vec3::new(0.0, -r, 0.0));
            capsule.push(Vec3::new(0.0, len + r, 0.0));
        }
        let m = mass[sg];
        let c = [first[sg][0] / m, first[sg][1] / m, first[sg][2] / m];
        let mut sc = second[sg];
        for r in 0..3 {
            for k in 0..3 {
                sc[r][k] -= m * c[r] * c[k];
            }
        }
        let tr = sc[0][0] + sc[1][1] + sc[2][2];
        let mut inertia = [[0.0f32; 3]; 3];
        for r in 0..3 {
            for k in 0..3 {
                inertia[r][k] = ((if r == k { tr } else { 0.0 }) - sc[r][k]) as f32;
            }
        }
        // Voxel cell centres of the segment, as a fallback collider source.
        let vox_pts: Vec<Vec3> = seg_vox[sg].iter().map(|i| frames_inv[sg].point(vox.samples[*i].centre)).collect();
        let hull = simplify_hull(&hull_src[sg], &vox_pts, &capsule, cell, opts.max_hull_points);
        let skin = {
            let v = &skin_votes[sg];
            let mut best = 0;
            for k in 1..4 {
                if v[k] > v[best] {
                    best = k;
                }
            }
            if v.iter().all(|x| *x == 0) {
                tissue.default_skin
            } else {
                [SkinClass::Fur, SkinClass::Pad, SkinClass::Keratin, SkinClass::Scales][best]
            }
        };
        let (mut ymin, mut ymax) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in &hull {
            ymin = ymin.min(p.y);
            ymax = ymax.max(p.y);
        }
        let bones: Vec<usize> = (0..n).filter(|bb| bone_segment[*bb] == sg).collect();
        segments.push(SegmentDesc {
            name: skel.bones[b].name.clone(),
            bone: b,
            bones,
            mass: m as f32,
            volume: volume[sg] as f32,
            com: Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32),
            inertia,
            hull,
            skin,
            rest: frames[sg],
            length: (ymax - ymin).max(cell),
            median_section: 0.0,
        });
    }

    let bone_in_segment: Vec<Xf> = (0..n).map(|b| frames_inv[bone_segment[b]].mul(&rest[b])).collect();

    // Joints: a segment hangs from the segment of its primary bone's parent.
    struct Edge {
        parent: usize,
        child: usize,
    }
    let mut edges: Vec<Edge> = Vec::new();
    for (sg, b) in prim.iter().enumerate() {
        if let Some(p) = parent_of(*b) {
            let ps = bone_segment[p];
            if ps != sg {
                edges.push(Edge { parent: ps, child: sg });
            }
        }
    }
    if edges.len() + 1 != ns {
        return Err(format!("segments do not form a tree ({} segments, {} joints)", ns, edges.len()));
    }

    // Segment tree helpers for effective inertia.
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); ns];
    for e in &edges {
        children[e.parent].push(e.child);
    }
    let world_props: Vec<WorldProps> = segments
        .iter()
        .map(|s| {
            let c = s.rest.point(s.com);
            (s.mass as f64, [c.x as f64, c.y as f64, c.z as f64], rotate_inertia(&s.inertia, s.rest.r))
        })
        .collect();
    let mut degree = vec![0usize; ns];
    for e in &edges {
        degree[e.parent] += 1;
        degree[e.child] += 1;
    }

    // Belly segment of every joint: where the muscles that move it lie.
    let chain_of =
        |b: usize| -> Vec<usize> { skel.chains.iter().enumerate().filter(|(_, c)| c.bones.iter().any(|x| *x as usize == b)).map(|(i, _)| i).collect() };
    let belly: Vec<usize> = edges
        .iter()
        .map(|e| {
            let (pc, cc) = (chain_of(segments[e.parent].bone), chain_of(segments[e.child].bone));
            let same_chain = pc.iter().any(|c| cc.contains(c));
            if !same_chain && !cc.is_empty() {
                e.child
            } else {
                e.parent
            }
        })
        .collect();
    let mut belly_count = vec![0usize; ns];
    for b in &belly {
        belly_count[*b] += 1;
    }
    // Largest cross-section of a segment perpendicular to its bone axis, from its voxels.
    let max_section = |sg: usize| -> f32 {
        let slab = 2.0 * cell;
        let axis = frames[sg].r * Vec3::Y;
        let mut bins: std::collections::BTreeMap<i32, usize> = std::collections::BTreeMap::new();
        for i in &seg_vox[sg] {
            let t = (vox.samples[*i].centre - frames[sg].t).dot(axis);
            *bins.entry((t / slab).floor() as i32).or_insert(0) += 1;
        }
        let n = bins.values().copied().max().unwrap_or(0);
        (n as f32 * cell * cell * cell / slab).max(cell * cell)
    };

    // Median cross-section of every segment perpendicular to its bone axis.
    for sg in 0..ns {
        let slab = 2.0 * cell;
        let axis = frames[sg].r * Vec3::Y;
        let mut bins: std::collections::BTreeMap<i32, usize> = std::collections::BTreeMap::new();
        for i in &seg_vox[sg] {
            let t = (vox.samples[*i].centre - frames[sg].t).dot(axis);
            *bins.entry((t / slab).floor() as i32).or_insert(0) += 1;
        }
        let mut counts: Vec<usize> = bins.values().copied().collect();
        counts.sort_unstable();
        let section =
            if counts.is_empty() { segments[sg].volume / segments[sg].length.max(cell) } else { counts[counts.len() / 2] as f32 * cell * cell * cell / slab };
        segments[sg].median_section = section.max(cell * cell);
    }

    let mut joints = Vec::with_capacity(edges.len());
    for (ei, e) in edges.iter().enumerate() {
        let cb = segments[e.child].bone;
        let anchor = rest[cb];
        let parent_anchor = frames_inv[e.parent].mul(&anchor);
        let limit = skel.bones[cb].limit;

        // Effective inertia: the child's subtree against the rest of the body.
        let mut sub = vec![false; ns];
        let mut stack = vec![e.child];
        while let Some(s) = stack.pop() {
            sub[s] = true;
            stack.extend(children[s].iter().copied());
        }
        let a = [anchor.t.x as f64, anchor.t.y as f64, anchor.t.z as f64];
        let inside: Vec<_> = (0..ns).filter(|s| sub[*s]).map(|s| world_props[s]).collect();
        let outside: Vec<_> = (0..ns).filter(|s| !sub[*s]).map(|s| world_props[s]).collect();
        let ic = inertia_about(&inside, a).max(1e-12);
        let ip = inertia_about(&outside, a).max(1e-12);
        let effective_inertia = (ic * ip / (ic + ip)) as f32;

        // The limb's thickness at the joint: the thinner of the two segments it joins.
        let area = segments[e.parent].median_section.min(segments[e.child].median_section).max(cell * cell);
        let radius = (area / std::f32::consts::PI).sqrt();
        let moment_arm = MOMENT_ARM_FRACTION * radius;
        let fibre_length = FIBRE_FRACTION * segments[e.parent].length.min(segments[e.child].length);
        let bs = belly[ei];
        let belly_area = if segments[bs].volume > 0.0 { max_section(bs) } else { area };
        let muscle_mass = MUSCLE_MASS_FRACTION * segments[bs].mass / belly_count[bs].max(1) as f32;
        joints.push(JointDesc {
            name: skel.bones[cb].name.clone(),
            parent: e.parent,
            child: e.child,
            parent_anchor,
            swing: limit.swing,
            twist: limit.twist,
            muscle: MuscleDesc {
                area: belly_area,
                joint_area: area,
                radius,
                moment_arm,
                fibre_length,
                muscle_mass,
                tau_max: MUSCLE_STRESS * MUSCLE_AREA_FRACTION * belly_area * moment_arm,
                omega_max: MUSCLE_SPEED * fibre_length / moment_arm,
                p_max: MUSCLE_POWER * muscle_mass,
            },
            effective_inertia,
        });
    }

    let root_segment = match skel.find_role(BoneRole::Hips) {
        Some(b) => bone_segment[b],
        None => (0..ns).max_by(|a, b| segments[*a].mass.total_cmp(&segments[*b].mass).then(b.cmp(a))).unwrap_or(0),
    };

    let desc = PhysicalBodyDesc { segments, joints, bone_segment, bone_in_segment, root_segment, cell, bounds_lo: vox.lo, bounds_hi: vox.hi, fallbacks };
    desc.validate()?;
    Ok(desc)
}

/// At most `max` points whose convex hull approximates the hull of `pts`. Falls back to the
/// voxel cell centres, then to a box, when the vertices are degenerate (flat or too few).
fn simplify_hull(pts: &[Vec3], vox_pts: &[Vec3], capsule: &[Vec3], cell: f32, max: usize) -> Vec<Vec3> {
    let max = max.max(8);
    let pick = |src: &[Vec3]| -> Vec<Vec3> {
        if src.len() <= max {
            return src.to_vec();
        }
        let mut dirs: Vec<Vec3> = vec![Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z];
        let extra = max - dirs.len();
        let golden = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
        for i in 0..extra {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / extra as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let phi = golden * i as f32;
            dirs.push(Vec3::new(r * phi.cos(), y, r * phi.sin()));
        }
        let mut chosen: Vec<usize> = Vec::new();
        for d in dirs {
            let mut best = 0;
            let mut bv = f32::NEG_INFINITY;
            for (i, p) in src.iter().enumerate() {
                let v = p.dot(d);
                if v > bv {
                    bv = v;
                    best = i;
                }
            }
            if !chosen.contains(&best) {
                chosen.push(best);
            }
        }
        chosen.sort_unstable();
        chosen.into_iter().map(|i| src[i]).collect()
    };
    for src in [pts, vox_pts] {
        let h = pick(src);
        if is_solid(&h, cell * 0.05) {
            return h;
        }
    }
    if !capsule.is_empty() {
        return capsule.to_vec();
    }
    // Box around the voxel centres (or the vertices), at least one cell thick.
    let src = if vox_pts.is_empty() { pts } else { vox_pts };
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for p in src {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    if !lo.is_finite() {
        lo = Vec3::ZERO;
        hi = Vec3::ZERO;
    }
    let pad = Vec3::splat(0.5 * cell);
    let (lo, hi) = (lo - pad, hi + pad);
    let mut out = Vec::with_capacity(8);
    for i in 0..8 {
        out.push(Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z }));
    }
    out
}

/// True when the points are not (nearly) coplanar or collinear: some tetrahedron among
/// them has a volume above `eps` times the squared diameter.
fn is_solid(pts: &[Vec3], eps: f32) -> bool {
    if pts.len() < 4 {
        return false;
    }
    let a = pts[0];
    // Farthest point from a.
    let mut b = pts[0];
    let mut best = 0.0;
    for p in pts {
        let d = (*p - a).length_squared();
        if d > best {
            best = d;
            b = *p;
        }
    }
    if best <= 0.0 {
        return false;
    }
    let ab = b - a;
    // Farthest from the line ab.
    let mut c = a;
    let mut bestc = 0.0;
    for p in pts {
        let d = ab.cross(*p - a).length_squared();
        if d > bestc {
            bestc = d;
            c = *p;
        }
    }
    if bestc <= 0.0 {
        return false;
    }
    let n = ab.cross(c - a).normalize_or_zero();
    let thickness = pts.iter().map(|p| (*p - a).dot(n).abs()).fold(0.0, f32::max);
    thickness > eps
}
