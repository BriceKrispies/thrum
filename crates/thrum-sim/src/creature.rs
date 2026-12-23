//! The central creature representation: one definition linked to its derived geometry,
//! skeleton, mind and motor system, with transactional, dependency-aware live edits.
use crate::generated::{self, GenStaged, GenState};
use crate::physics::{skill_library_path, PhysicsState};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thrum_core::blueprint::{Blueprint, Issue, Severity};
use thrum_core::clock::Instant;
use thrum_core::def::{CreatureDef, ParamInfo};
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::Xf;
use thrum_core::mesh::{SkinnedMesh, Vertex, KIND_BODY};
use thrum_core::skeleton::{EyePose, Pose, Skeleton};
use thrum_core::world::Terrain;
use thrum_core::{Mat4, Vec3};
use thrum_live::{creature_graph, DepGraph, Proposal, RevisionStore};
use thrum_mind::Mind;
use thrum_morph::{Decal, MeshStats};
use thrum_motor::{Motor, MotorDiag};

/// Everything derived from a definition's morphology and materials, or for a generated
/// creature, from its generator.
#[derive(Clone, Debug)]
pub struct CreatureAssets {
    pub blueprint: Blueprint,
    pub mesh: SkinnedMesh,
    pub skeleton: Skeleton,
    pub decals: Vec<Decal>,
    pub stats: MeshStats,
    /// Linear skin colour around the eyes (roughness in alpha), used for eyelids.
    pub lid_color: [f32; 4],
    /// Baked textures of a generated creature; `None` for part-based creatures.
    pub textures: Option<Arc<thrum_gen_core::BakedTextures>>,
    /// Face bones (eyes, eyelids, brows, muzzle, jaw) of a generated creature.
    pub face: Option<thrum_gen_bridge::FaceControls>,
    /// Validation findings from the generator (mesh, rig, skin, physics and material), or from the
    /// physics checks of a part-based creature.
    pub gen_diagnostics: Vec<thrum_gen_core::Diagnostic>,
    /// The physical body (docs/physics.md): built from the generator for a generated creature, from
    /// the mesh, skeleton and tissue of the parts otherwise. `None` when it could not be built.
    pub physics: Option<thrum_physics::PhysicalBodyDesc>,
    /// The strength and settle checks, computed on first request; see [`CreatureAssets::physics_report`].
    pub(crate) physics_cache: std::sync::OnceLock<Result<thrum_physics::PhysicsReport, String>>,
}

#[derive(Clone, Debug, Default, Serialize, thiserror::Error)]
#[error("{}", errors.join("; "))]
pub struct ApplyError {
    pub errors: Vec<String>,
    pub issues: Vec<Issue>,
}

pub(crate) fn lid_color(mesh: &SkinnedMesh, bp: &Blueprint) -> [f32; 4] {
    let mut sum = [0.0f32; 4];
    let mut n = 0.0;
    for e in &bp.eyes {
        for v in &mesh.vertices {
            if v.kind == KIND_BODY && (Vec3::from(v.pos) - e.center).length() < e.radius * 1.5 {
                for k in 0..4 {
                    sum[k] += v.color[k];
                }
                n += 1.0;
            }
        }
    }
    if n < 1.0 {
        return [0.6, 0.45, 0.3, 0.8];
    }
    [sum[0] / n, sum[1] / n, sum[2] / n, sum[3] / n]
}

fn issue_errors(bp: &Blueprint) -> Vec<String> {
    bp.issues.iter().filter(|i| i.severity == Severity::Error).map(|i| format!("{} ({}): {}", i.code, i.part, i.message)).collect()
}

impl CreatureAssets {
    /// Full build. Fails without side effects when the anatomy has error-level issues.
    pub fn build(def: &CreatureDef, timings: &mut BTreeMap<String, f32>) -> Result<CreatureAssets, ApplyError> {
        if def.generator.is_some() {
            return Err(generated::gen_err("generated creatures are built through their generator, not from morphology parts"));
        }
        let t = Instant::now();
        let blueprint = thrum_morph::resolve(def);
        timings.insert("blueprint".into(), t.elapsed().as_secs_f32() * 1e3);
        let errors = issue_errors(&blueprint);
        if !errors.is_empty() {
            return Err(ApplyError { errors, issues: blueprint.issues });
        }
        let cell = def.morphology.cell_size;
        let t = Instant::now();
        let (mut mesh, stats) = thrum_morph::build_surface(&blueprint, cell);
        timings.insert("surface".into(), t.elapsed().as_secs_f32() * 1e3);
        let t = Instant::now();
        let skeleton = thrum_rig::build_skeleton(&blueprint);
        timings.insert("skeleton".into(), t.elapsed().as_secs_f32() * 1e3);
        let t = Instant::now();
        thrum_rig::bind(&blueprint, &mut mesh, cell);
        timings.insert("skin_weights".into(), t.elapsed().as_secs_f32() * 1e3);
        if let Err(e) = thrum_rig::check_binding(&skeleton, &mesh) {
            return Err(ApplyError { errors: vec![format!("rig integrity: {e}")], issues: blueprint.issues });
        }
        if skeleton.bones.len() > 128 {
            return Err(ApplyError { errors: vec![format!("{} bones exceed the 128 the renderer skins", skeleton.bones.len())], issues: blueprint.issues });
        }
        let mut assets = CreatureAssets {
            blueprint,
            mesh,
            skeleton,
            decals: Vec::new(),
            stats,
            lid_color: [0.0; 4],
            textures: None,
            face: None,
            gen_diagnostics: Vec::new(),
            physics: None,
            physics_cache: std::sync::OnceLock::new(),
        };
        assets.repaint(def, timings);
        // A browser grows its creatures while someone waits, so it leaves out the physical body unless
        // the gait asks for one.
        if cfg!(not(target_arch = "wasm32")) || def.motor.params.get("physics").is_some_and(|p| *p > 0.0) {
            assets.attach_physics(def, timings);
        }
        Ok(assets)
    }

    /// The body as bytes, to grow it on one thread and give it to a creature on another: a browser
    /// can share nothing else between two. Only for creatures made of parts.
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        let head = serde_json::to_vec(&(&self.blueprint, &self.skeleton, &self.mesh.parts, self.mesh.vertices.len(), self.mesh.indices.len()))
            .map_err(|e| e.to_string())?;
        let mut out = (head.len() as u32).to_le_bytes().to_vec();
        out.extend(head);
        out.extend(bytemuck::cast_slice::<Vertex, u8>(&self.mesh.vertices));
        out.extend(bytemuck::cast_slice::<u32, u8>(&self.mesh.indices));
        out.extend(bytemuck::cast_slice::<f32, u8>(&self.mesh.vertex_u));
        out.extend(bytemuck::cast_slice::<u16, u8>(&self.mesh.vertex_part));
        Ok(out)
    }

    /// A body out of the bytes [`CreatureAssets::to_bytes`] made of it, for the definition it was grown from.
    pub fn from_bytes(def: &CreatureDef, bytes: &[u8]) -> Result<CreatureAssets, String> {
        let mut rest = bytes;
        let mut take = |n: usize| {
            let (a, b) = rest.split_at_checked(n).ok_or("the body is cut short")?;
            rest = b;
            Ok::<_, String>(a)
        };
        let len = u32::from_le_bytes(take(4)?.try_into().map_err(|_| "the body is cut short")?) as usize;
        let (blueprint, skeleton, parts, vertices, indices): (Blueprint, Skeleton, Vec<String>, usize, usize) =
            serde_json::from_slice(take(len)?).map_err(|e| e.to_string())?;
        let mesh = SkinnedMesh {
            vertices: bytemuck::pod_collect_to_vec(take(vertices * std::mem::size_of::<Vertex>())?),
            indices: bytemuck::pod_collect_to_vec(take(indices * 4)?),
            vertex_u: bytemuck::pod_collect_to_vec(take(vertices * 4)?),
            vertex_part: bytemuck::pod_collect_to_vec(take(vertices * 2)?),
            parts,
        };
        thrum_rig::check_binding(&skeleton, &mesh)?;
        Ok(CreatureAssets {
            decals: thrum_morph::resolve_decals(def, &blueprint),
            lid_color: lid_color(&mesh, &blueprint),
            blueprint,
            mesh,
            skeleton,
            stats: MeshStats::default(),
            textures: None,
            face: None,
            gen_diagnostics: Vec::new(),
            physics: None,
            physics_cache: std::sync::OnceLock::new(),
        })
    }

    /// Build the physical body description of a part-based creature from its mesh and skeleton.
    /// The checks are not run here; see [`CreatureAssets::physics_report`]. A failure is a
    /// `physics.build` warning and leaves the body absent.
    fn attach_physics(&mut self, def: &CreatureDef, timings: &mut BTreeMap<String, f32>) {
        let t = Instant::now();
        let tissue = thrum_physics::TissueInput::for_creature(def, &self.mesh);
        match thrum_physics::PhysicalBodyDesc::build(&self.skeleton, &self.mesh, &tissue) {
            Ok(desc) => self.physics = Some(desc),
            Err(e) => self.gen_diagnostics.push(thrum_gen_core::Diagnostic::warning("physics.build", format!("cannot build the physical body: {e}"))),
        }
        timings.insert("physics".into(), t.elapsed().as_secs_f32() * 1e3);
    }

    /// The strength and settle checks of the physical body (docs/physics.md, section 4). They are
    /// simulated on the first call, and the first call appends the `physics.strength` and
    /// `physics.settle` diagnostics to [`CreatureAssets::gen_diagnostics`] (a failed check appends
    /// `physics.build`). `None` when there is no body.
    pub fn physics_report(&mut self) -> Option<&thrum_physics::PhysicsReport> {
        let desc = self.physics.as_ref()?;
        let skeleton = &self.skeleton;
        let result = self.physics_cache.get_or_init(|| thrum_physics::inspect(desc, skeleton));
        if !self.gen_diagnostics.iter().any(|d| d.code.starts_with("physics.")) {
            match result {
                Ok(report) => self.gen_diagnostics.extend(report.diagnostics()),
                Err(e) => self.gen_diagnostics.push(thrum_gen_core::Diagnostic::warning("physics.build", e.clone())),
            }
        }
        result.as_ref().ok()
    }

    /// Recompute only colour-dependent artifacts.
    pub fn repaint(&mut self, def: &CreatureDef, timings: &mut BTreeMap<String, f32>) {
        let t = Instant::now();
        thrum_morph::paint(def, &self.blueprint, &mut self.mesh);
        timings.insert("paint".into(), t.elapsed().as_secs_f32() * 1e3);
        let t = Instant::now();
        self.decals = thrum_morph::resolve_decals(def, &self.blueprint);
        self.lid_color = lid_color(&self.mesh, &self.blueprint);
        timings.insert("look".into(), t.elapsed().as_secs_f32() * 1e3);
    }
}

/// The outcome of a live definition edit.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ApplyReport {
    pub revision: String,
    pub seq: u64,
    /// Definition sections that changed, e.g. `def.materials`.
    pub changed: Vec<String>,
    /// Artifacts rebuilt, in build order, with their build times in milliseconds.
    pub rebuilt: Vec<(String, f32)>,
    /// Artifacts that stayed valid.
    pub untouched: Vec<String>,
    pub warnings: Vec<Issue>,
    pub total_ms: f32,
    pub unchanged: bool,
}

/// The most recent simulated frame of a creature.
#[derive(Clone, Debug)]
pub struct Frame {
    pub root: Xf,
    pub pose: Pose,
    pub eyes: Vec<EyePose>,
    pub diag: MotorDiag,
}

pub struct Creature {
    pub id: String,
    pub def: CreatureDef,
    pub assets: CreatureAssets,
    pub mind: Mind,
    pub motor: Motor,
    pub intent: MotorIntent,
    pub feedback: BodyFeedback,
    pub frame: Frame,
    pub deps: DepGraph,
    pub revisions: RevisionStore<CreatureDef>,
    /// Bumped whenever the mesh geometry / colours or the static look changes, so
    /// renderers know to re-upload.
    pub mesh_version: u64,
    pub look_version: u64,
    /// Set when the geometry (and possibly the rig) came from an imported asset
    /// rather than from the procedural definition.
    pub override_source: Option<String>,
    pub(crate) was_moving: bool,
    /// The generator and its last generated output, for generated creatures. Not serialized.
    pub(crate) gen: Option<GenState>,
    /// The physical body, its controller and skill library when `def.motor.physicality` is not `Animated` and the
    /// body could be built (docs/physics.md, section 5).
    pub physics: Option<PhysicsState>,
    /// Secondary motion of the soft parts in animated mode (see `secondary.rs`).
    pub secondary: crate::secondary::Secondary,
    /// An outside steering command (`steer` stimulus): move towards this point at this fraction
    /// of top speed, overriding where the mind wants to go. `None` leaves the mind in charge.
    pub steer: Option<(thrum_core::Vec3, f32)>,
    /// The ground the physical body stands on (set by the world).
    pub(crate) terrain: Terrain,
    /// The creature's skill library file (`assets/skills/<id>.skills.json` under the asset root
    /// by default). Read when the body is first built, written by `physics.learn`.
    pub skill_library: PathBuf,
}

impl Creature {
    /// Build a creature with relative asset paths resolved against the process working directory.
    pub fn new(def: CreatureDef, pos: Vec3, yaw: f32) -> Result<Creature, ApplyError> {
        Self::new_in(def, pos, yaw, &generated::default_asset_root())
    }

    /// Build a creature, resolving the generator's relative paths against `asset_root`.
    pub fn new_in(def: CreatureDef, pos: Vec3, yaw: f32, asset_root: &Path) -> Result<Creature, ApplyError> {
        Self::with_body(def, pos, yaw, asset_root, None)
    }

    /// Build a creature around a body grown elsewhere, when there is one.
    pub fn with_body(def: CreatureDef, pos: Vec3, yaw: f32, asset_root: &Path, body: Option<CreatureAssets>) -> Result<Creature, ApplyError> {
        validate_def(&def)?;
        let mut timings = BTreeMap::new();
        let (assets, gen) = if let Some(body) = body {
            (body, None)
        } else if def.generator.is_some() {
            let (state, assets, gen_timings) = generated::create(&def, asset_root)?;
            timings = gen_timings;
            (assets, Some(state))
        } else {
            (CreatureAssets::build(&def, &mut timings)?, None)
        };
        let mind = Mind::new(&def).map_err(|e| ApplyError { errors: vec![e.to_string()], issues: vec![] })?;
        let motor = Motor::new(&assets.skeleton, &def.motor, def.seed, pos, yaw).map_err(|e| ApplyError { errors: vec![e], issues: vec![] })?;
        let mut deps = if gen.is_some() { generated::generated_graph() } else { creature_graph() };
        for (name, ms) in &timings {
            let _ = deps.mark_built(name, *ms);
        }
        let frame = Frame {
            root: Xf::new(pos, thrum_core::Quat::from_rotation_y(yaw)),
            pose: assets.skeleton.rest_pose(),
            eyes: vec![EyePose::default(); assets.skeleton.eyes.len()],
            diag: MotorDiag::default(),
        };
        let def_id = def.id.clone();
        let mut c = Creature {
            id: def.id.clone(),
            revisions: RevisionStore::new(def.clone(), "load"),
            def,
            assets,
            mind,
            motor,
            intent: MotorIntent::default(),
            feedback: BodyFeedback { pos, yaw, ..Default::default() },
            frame,
            deps,
            mesh_version: 1,
            look_version: 1,
            override_source: None,
            was_moving: false,
            gen,
            physics: None,
            secondary: Default::default(),
            steer: None,
            terrain: Terrain::Flat,
            skill_library: skill_library_path(asset_root, &def_id),
        };
        c.sync_physics(true);
        Ok(c)
    }

    /// Where this creature's skill library is read from and saved to.
    pub fn skill_library_path(&self) -> PathBuf {
        self.skill_library.clone()
    }

    /// Put the physical body (if any) on `terrain`, rebuilding it when the ground differs.
    pub fn set_terrain(&mut self, terrain: Terrain) {
        if terrain != self.terrain {
            self.terrain = terrain;
            self.sync_physics(true);
        }
    }

    /// Give the motor's dynamic trunk (WG-4834) the body's mass properties and each leg's
    /// joint torques, from the physical body description. Without one the motor keeps its estimate.
    pub fn sync_trunk(&mut self) {
        let Some(desc) = self.assets.physics.as_ref() else { return };
        // The trunk's collider leaves out the kinematic legs and the soft appendages (ears, tail),
        // which would not carry the body if they touched the ground.
        let rig = &self.motor.rig;
        let mut off: Vec<usize> = rig.legs.iter().flat_map(|l| l.bones).collect();
        off.extend(rig.ears.iter().flat_map(|e| e.bones.iter().copied()));
        off.extend(rig.tail.iter().copied());
        let mass = thrum_physics::TrunkMass::from_desc(desc, &off);
        let tau: Vec<[f32; 3]> = self.motor.rig.legs.iter().map(|l| l.bones.map(|b| thrum_physics::trunk::joint_tau(desc, b).unwrap_or(0.0))).collect();
        self.motor.set_body(mass, &tau);
    }

    /// Make the physical body match the definition and assets: absent when `motor.physicality` is `Animated`
    /// or there is no body description, (re)built at the creature's current place when `rebuilt`
    /// (the anatomy changed) or when it is missing. The skill library carries over; skills
    /// learnt for an earlier body no longer fit its hash.
    pub fn sync_physics(&mut self, rebuilt: bool) {
        self.sync_trunk();
        self.secondary.sync(&self.assets.skeleton, self.assets.physics.as_ref(), &self.def.motor.secondary);
        // `Assisted` is wired by WG-4791; until then it runs the same physical body as `Realistic`.
        let Some(desc) = self.assets.physics.as_ref().filter(|_| self.def.motor.physicality.runs_physical_body()) else {
            self.physics = None;
            return;
        };
        if !rebuilt && self.physics.is_some() {
            return;
        }
        let library = match self.physics.take() {
            Some(p) => p.library,
            None => thrum_physics::SkillCache::load(&self.skill_library).unwrap_or_else(|e| {
                tracing::warn!(creature = %self.id, error = %e, "skill library unreadable; starting empty");
                thrum_physics::SkillCache::default()
            }),
        };
        match PhysicsState::new(desc, &self.assets.skeleton, &self.terrain, self.feedback.pos, self.feedback.yaw, library) {
            Ok(p) => self.physics = Some(p),
            Err(e) => tracing::warn!(creature = %self.id, error = %e, "physical body unavailable; the creature stays kinematic"),
        }
    }

    /// Skinning matrices in world space for the current frame.
    pub fn skin_matrices(&self) -> Vec<Mat4> {
        self.frame.pose.skin_matrices(&self.assets.skeleton, &self.frame.root.to_mat4())
    }

    /// Transactional live edit. The candidate is fully validated (structure, bounds,
    /// anatomy constraints, behaviour policy, motor program, rig integrity) and its
    /// artifacts are built before anything becomes live. On failure the running
    /// revision is untouched and the candidate is kept for inspection.
    pub fn apply_def(&mut self, candidate: CreatureDef, message: &str, author: &str, paths: Vec<String>) -> Result<ApplyReport, ApplyError> {
        self.apply_with_body(candidate, message, author, paths, None)
    }

    /// The same edit with the body it leads to, when that was grown elsewhere.
    pub fn apply_with_body(
        &mut self,
        candidate: CreatureDef,
        message: &str,
        author: &str,
        paths: Vec<String>,
        body: Option<CreatureAssets>,
    ) -> Result<ApplyReport, ApplyError> {
        if candidate.generator.is_some() || self.def.generator.is_some() {
            return self.apply_generated(candidate, message, author, paths);
        }
        let t0 = Instant::now();
        let cur = &self.def;
        let mut changed: Vec<&'static str> = Vec::new();
        if candidate.morphology != cur.morphology {
            changed.push("def.morphology");
        }
        if candidate.materials != cur.materials {
            changed.push("def.materials");
        }
        if candidate.personality != cur.personality {
            changed.push("def.personality");
        }
        if candidate.perception != cur.perception {
            changed.push("def.perception");
        }
        if candidate.behavior != cur.behavior {
            changed.push("def.behavior");
        }
        if candidate.motor != cur.motor {
            changed.push("def.motor");
        }

        // Validate and stage.
        let mut timings = BTreeMap::new();
        let mut staged: Option<CreatureAssets> = None;
        let mut staged_issues = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        if candidate.id != cur.id {
            errors.push(format!("creature id cannot change (`{}` -> `{}`)", cur.id, candidate.id));
        }
        if let Err(e) = validate_def(&candidate) {
            errors.extend(e.errors);
        }
        if errors.is_empty() && changed.contains(&"def.morphology") {
            match body.map_or_else(|| CreatureAssets::build(&candidate, &mut timings), Ok) {
                Ok(a) => {
                    if let Err(e) = thrum_motor::MotorRig::new(&a.skeleton) {
                        errors.push(format!("motor rig: {e}"));
                    }
                    staged = Some(a);
                }
                Err(e) => {
                    errors.extend(e.errors);
                    staged_issues = e.issues;
                }
            }
        }
        let outcome = self.revisions.propose(candidate.clone(), message, author, paths, |_| if errors.is_empty() { Ok(()) } else { Err(errors.clone()) });
        let (revision, seq) = match outcome {
            Proposal::Rejected(r) => {
                tracing::warn!(creature = %self.id, errors = ?r.errors, "definition edit rejected; previous revision keeps running");
                return Err(ApplyError { errors: r.errors.clone(), issues: staged_issues });
            }
            Proposal::Unchanged(r) => {
                return Ok(ApplyReport { revision: r.id.clone(), seq: r.seq, unchanged: true, ..Default::default() });
            }
            Proposal::Committed(r) => (r.id.clone(), r.seq),
        };
        let report = self.install(candidate, &changed, staged, timings, t0);
        Ok(ApplyReport { revision, seq, ..report })
    }

    /// Transactional edit of a generated creature. Same contract as the part-based path: the
    /// candidate is staged (regenerated where its generator inputs changed) before it is proposed.
    fn apply_generated(&mut self, candidate: CreatureDef, message: &str, author: &str, paths: Vec<String>) -> Result<ApplyReport, ApplyError> {
        let t0 = Instant::now();
        let mut errors: Vec<String> = Vec::new();
        if candidate.id != self.def.id {
            errors.push(format!("creature id cannot change (`{}` -> `{}`)", self.def.id, candidate.id));
        }
        if candidate.generator.is_some() != self.def.generator.is_some() {
            errors.push("a creature cannot change between generated and part-based anatomy".into());
        }
        if let Err(e) = validate_def(&candidate) {
            errors.extend(e.errors);
        }
        let mut staged: Option<GenStaged> = None;
        if errors.is_empty() {
            match self.gen.as_mut() {
                Some(state) => match generated::stage(state, &candidate, &self.def) {
                    Ok(s) => staged = Some(s),
                    Err(e) => errors.extend(e.errors),
                },
                None => errors.push("creature has no generator".into()),
            }
        }
        let outcome = self.revisions.propose(candidate.clone(), message, author, paths, |_| if errors.is_empty() { Ok(()) } else { Err(errors.clone()) });
        let (revision, seq) = match outcome {
            Proposal::Rejected(r) => {
                tracing::warn!(creature = %self.id, errors = ?r.errors, "definition edit rejected; previous revision keeps running");
                return Err(ApplyError { errors: r.errors.clone(), issues: vec![] });
            }
            Proposal::Unchanged(r) => {
                return Ok(ApplyReport { revision: r.id.clone(), seq: r.seq, unchanged: true, ..Default::default() });
            }
            Proposal::Committed(r) => (r.id.clone(), r.seq),
        };
        let Some(staged) = staged else {
            return Err(ApplyError { errors: vec!["generated edit was not staged".into()], issues: vec![] });
        };
        let report = self.install_generated(candidate, staged, t0);
        Ok(ApplyReport { revision, seq, ..report })
    }

    /// Make a staged generated definition live. Geometry is replaced only when the geometry
    /// stages re-ran; a texture-only change swaps the textures and keeps mesh, skeleton and rig.
    fn install_generated(&mut self, def: CreatureDef, staged: GenStaged, t0: Instant) -> ApplyReport {
        let mut timings: BTreeMap<String, f32> = BTreeMap::new();
        let inval = self.deps.invalidate(&staged.changed, "definition edit").ok();
        let dirty: Vec<String> = inval.as_ref().map(|i| i.dirty.clone()).unwrap_or_default();
        let is_dirty = |n: &str| dirty.iter().any(|d| d == n);
        let geometry_dirty = is_dirty("generated_geometry");
        let GenStaged { generated, assets, changed } = staged;
        if geometry_dirty {
            if let Some(a) = assets {
                self.assets = a;
                self.mesh_version += 1;
                self.look_version += 1;
            }
        } else if is_dirty("textures") {
            self.assets.textures = Some(Arc::new(generated.textures.clone()));
            self.assets.gen_diagnostics = generated.diagnostics.clone();
            self.look_version += 1;
        }
        if is_dirty("motor_rig") {
            let t = Instant::now();
            if geometry_dirty {
                if let Err(e) = self.motor.rebind(&self.assets.skeleton) {
                    tracing::error!(error = %e, "motor rebind failed");
                }
                self.sync_trunk();
                self.frame.pose = self.assets.skeleton.rest_pose();
                self.frame.eyes = vec![EyePose::default(); self.assets.skeleton.eyes.len()];
            }
            if let Err(e) = self.motor.set_program(&def.motor) {
                tracing::error!(error = %e, "motor program rejected after validation");
            }
            timings.insert("motor_rig".into(), t.elapsed().as_secs_f32() * 1e3);
        }
        if is_dirty("policy") {
            if let Err(e) = self.mind.set_policy(&def.behavior) {
                tracing::error!(error = %e, "policy rejected after validation");
            }
        }
        if is_dirty("mind_config") {
            self.mind.set_personality(def.personality);
            self.mind.set_perception(def.perception);
        }
        let mut rebuilt = Vec::new();
        for name in &dirty {
            let ms = match name.as_str() {
                "generated_geometry" => {
                    generated.timings.iter().filter(|(k, _)| !matches!(k.as_str(), "document" | "material" | "textures")).map(|(_, v)| *v).sum::<f32>()
                }
                "textures" => generated.timings.iter().filter(|(k, _)| matches!(k.as_str(), "material" | "textures")).map(|(_, v)| *v).sum::<f32>(),
                other => timings.get(other).copied().unwrap_or(0.0),
            };
            let _ = self.deps.mark_built(name, ms);
            rebuilt.push((name.clone(), ms));
        }
        self.gen_generated(generated);
        self.def = def;
        self.sync_physics(geometry_dirty);
        ApplyReport {
            revision: String::new(),
            seq: 0,
            changed: changed.iter().map(|s| s.to_string()).collect(),
            rebuilt,
            untouched: inval.map(|i| i.untouched).unwrap_or_default(),
            warnings: vec![],
            total_ms: t0.elapsed().as_secs_f32() * 1e3,
            unchanged: false,
        }
    }

    /// Keep the generator's latest output as the base of the next regeneration.
    fn gen_generated(&mut self, generated: thrum_gen::Generated) {
        if let Some(state) = self.gen.as_mut() {
            state.generated = generated;
        }
    }

    /// Make a validated definition live, rebuilding only what its changes invalidate.
    fn install(
        &mut self,
        def: CreatureDef,
        changed: &[&'static str],
        staged: Option<CreatureAssets>,
        mut timings: BTreeMap<String, f32>,
        t0: Instant,
    ) -> ApplyReport {
        let inval = self.deps.invalidate(changed, "definition edit").ok();
        let dirty: Vec<String> = inval.as_ref().map(|i| i.dirty.clone()).unwrap_or_default();
        let is_dirty = |n: &str| dirty.iter().any(|d| d == n);
        if is_dirty("blueprint") {
            if self.override_source.take().is_some() {
                tracing::warn!(creature = %self.id, "morphology edit discards the imported geometry override");
            }
            let assets = match staged {
                Some(a) => Some(a),
                None => CreatureAssets::build(&def, &mut timings).ok(),
            };
            if let Some(a) = assets {
                self.assets = a;
                self.mesh_version += 1;
                self.look_version += 1;
            }
        } else if is_dirty("paint") || is_dirty("look") {
            self.assets.repaint(&def, &mut timings);
            self.mesh_version += 1;
            self.look_version += 1;
        }
        if is_dirty("gpu_mesh") {
            timings.insert("gpu_mesh".into(), 0.0);
        }
        if is_dirty("motor_rig") {
            let t = Instant::now();
            if is_dirty("skeleton") {
                if let Err(e) = self.motor.rebind(&self.assets.skeleton) {
                    tracing::error!(error = %e, "motor rebind failed");
                }
                self.sync_trunk();
                self.frame.pose = self.assets.skeleton.rest_pose();
                self.frame.eyes = vec![EyePose::default(); self.assets.skeleton.eyes.len()];
            }
            if let Err(e) = self.motor.set_program(&def.motor) {
                tracing::error!(error = %e, "motor program rejected after validation");
            }
            timings.insert("motor_rig".into(), t.elapsed().as_secs_f32() * 1e3);
        }
        if is_dirty("policy") {
            let t = Instant::now();
            if let Err(e) = self.mind.set_policy(&def.behavior) {
                tracing::error!(error = %e, "policy rejected after validation");
            }
            timings.insert("policy".into(), t.elapsed().as_secs_f32() * 1e3);
        }
        if is_dirty("mind_config") {
            let t = Instant::now();
            self.mind.set_personality(def.personality);
            self.mind.set_perception(def.perception);
            timings.insert("mind_config".into(), t.elapsed().as_secs_f32() * 1e3);
        }
        let mut rebuilt = Vec::new();
        for name in &dirty {
            let ms = timings.get(name).copied().unwrap_or(0.0);
            let _ = self.deps.mark_built(name, ms);
            rebuilt.push((name.clone(), ms));
        }
        let anatomy_changed = is_dirty("blueprint") || is_dirty("skeleton");
        self.def = def;
        self.sync_physics(anatomy_changed);
        ApplyReport {
            revision: String::new(),
            seq: 0,
            changed: changed.iter().map(|s| s.to_string()).collect(),
            rebuilt,
            untouched: inval.map(|i| i.untouched).unwrap_or_default(),
            warnings: self.assets.blueprint.issues.clone(),
            total_ms: t0.elapsed().as_secs_f32() * 1e3,
            unchanged: false,
        }
    }

    fn switch_to(&mut self, def: CreatureDef) -> ApplyReport {
        if def.generator.is_some() || self.def.generator.is_some() {
            let t0 = Instant::now();
            let staged = match self.gen.as_mut() {
                Some(state) => generated::stage(state, &def, &self.def),
                None => Err(generated::gen_err("creature has no generator")),
            };
            return match staged {
                Ok(staged) => {
                    let mut r = self.install_generated(def, staged, t0);
                    r.revision = self.revisions.head().id.clone();
                    r.seq = self.revisions.head().seq;
                    r
                }
                Err(e) => {
                    // Revisions were validated when committed; a failure here means the asset
                    // inputs changed underneath them, so the running state is kept and logged.
                    tracing::error!(creature = %self.id, errors = ?e.errors, "revision could not be re-generated; running state kept");
                    ApplyReport {
                        revision: self.revisions.head().id.clone(),
                        seq: self.revisions.head().seq,
                        total_ms: t0.elapsed().as_secs_f32() * 1e3,
                        ..Default::default()
                    }
                }
            };
        }
        let t0 = Instant::now();
        let cur = &self.def;
        let mut changed: Vec<&'static str> = Vec::new();
        for (name, differs) in [
            ("def.morphology", def.morphology != cur.morphology),
            ("def.materials", def.materials != cur.materials),
            ("def.personality", def.personality != cur.personality),
            ("def.perception", def.perception != cur.perception),
            ("def.behavior", def.behavior != cur.behavior),
            ("def.motor", def.motor != cur.motor),
        ] {
            if differs {
                changed.push(name);
            }
        }
        let mut r = self.install(def, &changed, None, BTreeMap::new(), t0);
        r.revision = self.revisions.head().id.clone();
        r.seq = self.revisions.head().seq;
        r
    }

    /// Step back to the previous revision (already validated when it was committed).
    pub fn undo(&mut self) -> Option<ApplyReport> {
        let def = self.revisions.undo()?.value.clone();
        Some(self.switch_to(def))
    }

    pub fn redo(&mut self) -> Option<ApplyReport> {
        let def = self.revisions.redo()?.value.clone();
        Some(self.switch_to(def))
    }

    /// Move to any revision in the history by id (or prefix) or sequence number.
    pub fn checkout(&mut self, id_or_seq: &str) -> Result<ApplyReport, String> {
        let def = self.revisions.checkout(id_or_seq).map_err(|e| e.to_string())?.value.clone();
        Ok(self.switch_to(def))
    }

    /// The definition with one generator parameter overridden (`gen.<path>`). Bounds are checked
    /// by the generator before anything is staged.
    pub(crate) fn gen_def_with_param(&mut self, path: &str, value: f32) -> Result<CreatureDef, ApplyError> {
        let key = path.strip_prefix("gen.").ok_or_else(|| generated::gen_err(format!("unknown parameter `{path}`")))?;
        let state = self.gen.as_mut().ok_or_else(|| generated::gen_err(format!("`{path}`: creature has no generator")))?;
        let mut def = self.def.clone();
        let g = def.generator.as_mut().ok_or_else(|| generated::gen_err(format!("`{path}`: creature has no generator")))?;
        let spec = generated::to_spec(g, &state.root)?;
        let next = thrum_gen::set_param(&mut state.generator, &spec, key, f64::from(value)).map_err(generated::gen_err)?;
        g.overrides = next.overrides;
        Ok(def)
    }

    /// Every parameter of the creature with its bounds: morphology parameters for part-based
    /// creatures, and `gen.`-prefixed generator parameters for generated ones.
    pub fn param_infos(&mut self) -> Result<Vec<ParamInfo>, ApplyError> {
        let mut out = self.def.morph_params();
        if let Some(state) = self.gen.as_mut() {
            out.extend(generated::param_infos(state, &self.def)?);
        }
        Ok(out)
    }

    /// Set one parameter by path through the transactional edit path.
    pub fn set_param(&mut self, path: &str, value: f32, author: &str) -> Result<ApplyReport, ApplyError> {
        if path.starts_with("gen.") {
            let def = self.gen_def_with_param(path, value)?;
            return self.apply_def(def, &format!("set {path} = {value}"), author, vec![path.to_string()]);
        }
        let mut def = self.def.clone();
        if let Some(name) = path.strip_prefix("motor.") {
            def.motor.params.insert(name.to_string(), value);
        } else if let Some(name) = path.strip_prefix("perception.") {
            let p = &mut def.perception;
            match name {
                "fov_deg" => p.fov_deg = value,
                "view_range" => p.view_range = value,
                "hearing_range" => p.hearing_range = value,
                "near_sense" => p.near_sense = value,
                "memory_span" => p.memory_span = value,
                _ => return Err(ApplyError { errors: vec![format!("unknown parameter `{path}`")], issues: vec![] }),
            }
        } else {
            def.set_param(path, value).map_err(|e| ApplyError { errors: vec![e.to_string()], issues: vec![] })?;
        }
        self.apply_def(def, &format!("set {path} = {value}"), author, vec![path.to_string()])
    }
}

/// Structural, policy and motor-program validation of a definition (no geometry).
pub fn validate_def(def: &CreatureDef) -> Result<(), ApplyError> {
    let mut errors: Vec<String> = Vec::new();
    if let Err(es) = def.validate() {
        errors.extend(es.iter().map(|e| e.to_string()));
    }
    if def.format_version > thrum_core::FORMAT_VERSION {
        errors.push(format!("definition format_version {} is newer than supported {}", def.format_version, thrum_core::FORMAT_VERSION));
    }
    if let Err(e) = thrum_mind::validate_policy(&def.behavior) {
        errors.push(format!("behavior: {e}"));
    }
    if let Err(e) = thrum_motor::Program::compile(&def.motor) {
        errors.push(format!("motor: {e}"));
    }
    if let Some(style) = &def.materials.style {
        if !thrum_core::def::RENDER_STYLES.contains(&style.as_str()) {
            errors.push(format!("materials.style `{style}`: use one of {:?} or leave it out for strand fur", thrum_core::def::RENDER_STYLES));
        }
    }
    if let Err(e) = def.motor.secondary.validate() {
        errors.push(format!("motor: {e}"));
    }
    let p = &def.perception;
    if !(p.fov_deg > 0.0 && p.fov_deg <= 360.0 && p.view_range > 0.0 && p.hearing_range >= 0.0 && p.near_sense >= 0.0 && p.memory_span > 0.0) {
        errors.push("perception: values out of range".into());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApplyError { errors, issues: vec![] })
    }
}

/// What happened when imported geometry replaced the procedural asset.
#[derive(Clone, Debug, Default, Serialize)]
pub struct OverrideReport {
    pub source: String,
    pub vertices: usize,
    pub triangles: usize,
    /// True when the imported skeleton replaced the procedural one.
    pub rig_replaced: bool,
    /// True when the imported bones matched the procedural rig by name and were remapped onto it.
    pub rig_matched: bool,
    pub notes: Vec<String>,
}

impl Creature {
    /// Rebuild every derived artifact from the live definition, discarding any
    /// imported override.
    pub fn rebuild_all(&mut self) -> Result<Vec<(String, f32)>, ApplyError> {
        if self.gen.is_some() {
            return Err(generated::gen_err("a generated creature has no procedural geometry to rebuild; edit its generator parameters instead"));
        }
        let mut timings = BTreeMap::new();
        let assets = CreatureAssets::build(&self.def, &mut timings)?;
        self.assets = assets;
        self.override_source = None;
        let t = Instant::now();
        self.motor.rebind(&self.assets.skeleton).map_err(|e| ApplyError { errors: vec![e], issues: vec![] })?;
        self.sync_trunk();
        timings.insert("motor_rig".into(), t.elapsed().as_secs_f32() * 1e3);
        self.frame.pose = self.assets.skeleton.rest_pose();
        self.frame.eyes = vec![EyePose::default(); self.assets.skeleton.eyes.len()];
        self.mesh_version += 1;
        self.look_version += 1;
        self.sync_physics(true);
        for (k, v) in &timings {
            let _ = self.deps.mark_built(k, *v);
        }
        Ok(timings.into_iter().collect())
    }

    /// Regenerate skeleton, skin weights and the motor rig from the current blueprint.
    pub fn regenerate_rig(&mut self) -> Result<Vec<(String, f32)>, ApplyError> {
        if self.gen.is_some() {
            return Err(generated::gen_err("a generated creature's rig comes from its generator; it cannot be regenerated from morphology"));
        }
        if self.override_source.is_some() {
            return Err(ApplyError {
                errors: vec!["the geometry is an imported override; call creature.rebuild to return to procedural geometry first".into()],
                issues: vec![],
            });
        }
        let mut out = Vec::new();
        let t = Instant::now();
        let skeleton = thrum_rig::build_skeleton(&self.assets.blueprint);
        out.push(("skeleton".to_string(), t.elapsed().as_secs_f32() * 1e3));
        let t = Instant::now();
        thrum_rig::bind(&self.assets.blueprint, &mut self.assets.mesh, self.def.morphology.cell_size);
        out.push(("skin_weights".to_string(), t.elapsed().as_secs_f32() * 1e3));
        thrum_rig::check_binding(&skeleton, &self.assets.mesh).map_err(|e| ApplyError { errors: vec![format!("rig integrity: {e}")], issues: vec![] })?;
        self.assets.skeleton = skeleton;
        let t = Instant::now();
        self.motor.rebind(&self.assets.skeleton).map_err(|e| ApplyError { errors: vec![e], issues: vec![] })?;
        self.sync_trunk();
        out.push(("motor_rig".to_string(), t.elapsed().as_secs_f32() * 1e3));
        self.frame.pose = self.assets.skeleton.rest_pose();
        self.mesh_version += 1;
        self.sync_physics(true);
        for (k, v) in &out {
            let _ = self.deps.mark_built(k, *v);
        }
        Ok(out)
    }

    /// Replace the surface (and, when it differs, the rig) with imported data. The
    /// procedural definition is kept: personality, behaviour and motor program still
    /// apply, but morphology parameters no longer shape the surface until
    /// `rebuild_all` discards the override.
    pub fn set_override(&mut self, mut mesh: SkinnedMesh, skeleton: Option<Skeleton>, source: &str) -> Result<OverrideReport, ApplyError> {
        let err = |m: String| ApplyError { errors: vec![m], issues: vec![] };
        let mut report = OverrideReport { source: source.to_string(), vertices: mesh.vertices.len(), triangles: mesh.indices.len() / 3, ..Default::default() };
        if mesh.vertices.is_empty() || mesh.indices.is_empty() {
            return Err(err("imported mesh is empty".into()));
        }
        let current = &self.assets.skeleton;
        let mut new_skeleton: Option<Skeleton> = None;
        match skeleton {
            Some(imp) => {
                let all_known = imp.bones.iter().all(|b| current.bone_index(&b.name).is_some());
                if all_known {
                    // Same bones (possibly in another order): keep the procedural rig and remap joints by name.
                    let map: Vec<u16> = imp.bones.iter().map(|b| current.bone_index(&b.name).unwrap_or(0) as u16).collect();
                    for v in &mut mesh.vertices {
                        for j in &mut v.joints {
                            *j = map.get(*j as usize).copied().unwrap_or(0);
                        }
                    }
                    report.rig_matched = true;
                    if imp.bones.len() < current.bones.len() {
                        report.notes.push(format!(
                            "the import carries {} of the {} procedural bones; the rest keep their procedural definition",
                            imp.bones.len(),
                            current.bones.len()
                        ));
                    }
                    let moved = imp
                        .bones
                        .iter()
                        .enumerate()
                        .filter(|(i, b)| {
                            current.bone_index(&b.name).map(|ci| (current.rest_world[ci].t - imp.rest_world[*i].t).length() > 1e-3).unwrap_or(false)
                        })
                        .count();
                    if moved > 0 {
                        report.notes.push(format!("{moved} bone(s) sit elsewhere in the imported rig; the procedural rest pose is kept, so those rig edits are not applied (geometry and weights are)"));
                    }
                } else {
                    imp.check().map_err(|e| err(format!("imported skeleton: {e}")))?;
                    thrum_motor::MotorRig::new(&imp).map_err(|e| {
                        err(format!("the imported rig cannot be driven by motor control ({e}); supply a sidecar with bone roles, or keep the Thrum bone names"))
                    })?;
                    if imp.bones.len() > 128 {
                        return Err(err(format!("{} bones exceed the 128 the renderer skins", imp.bones.len())));
                    }
                    report.rig_replaced = true;
                    report.notes.push("the imported rig replaces the procedural rig".into());
                    new_skeleton = Some(imp);
                }
            }
            None => {
                report.notes.push("the import has no skin; the surface is bound rigidly and will not deform".into());
                let hips = current.find_role(thrum_core::skeleton::BoneRole::Hips).unwrap_or(0) as u16;
                for v in &mut mesh.vertices {
                    v.joints = [hips, 0, 0, 0];
                    v.weights = [1.0, 0.0, 0.0, 0.0];
                }
            }
        }
        let skel_ref = new_skeleton.as_ref().unwrap_or(current);
        // Eyes are shaded procedurally from socket-local directions, which glTF does not carry.
        for v in &mut mesh.vertices {
            if v.kind & 255 == thrum_core::mesh::KIND_EYE {
                let p = Vec3::from(v.pos);
                let nearest = skel_ref
                    .eyes
                    .iter()
                    .enumerate()
                    .min_by(|a, b| (a.1.center - p).length().partial_cmp(&(b.1.center - p).length()).unwrap_or(std::cmp::Ordering::Equal));
                match nearest {
                    Some((i, e)) => {
                        let z = e.forward.normalize_or(Vec3::Z);
                        let x = e.up.cross(z).normalize_or(Vec3::X);
                        let y = z.cross(x);
                        let d = (p - e.center).normalize_or(z);
                        v.aux = [d.dot(x), d.dot(y), d.dot(z), i as f32];
                    }
                    None => v.kind = KIND_BODY,
                }
            }
        }
        thrum_rig::check_binding(skel_ref, &mesh).map_err(|e| err(format!("imported binding: {e}")))?;
        if mesh.vertex_part.len() != mesh.vertices.len() {
            mesh.vertex_part = vec![0; mesh.vertices.len()];
            mesh.vertex_u = vec![0.0; mesh.vertices.len()];
            if mesh.parts.is_empty() {
                mesh.parts = vec!["imported".into()];
            }
        }
        if let Some(sk) = new_skeleton {
            self.assets.skeleton = sk;
            self.motor.rebind(&self.assets.skeleton).map_err(err)?;
            self.sync_trunk();
            self.frame.pose = self.assets.skeleton.rest_pose();
            self.frame.eyes = vec![EyePose::default(); self.assets.skeleton.eyes.len()];
            // The body description was built for the procedural rig; it no longer fits.
            self.sync_physics(true);
        }
        self.assets.mesh = mesh;
        self.override_source = Some(source.to_string());
        self.mesh_version += 1;
        report.notes.push("procedural morphology parameters no longer shape this surface; creature.rebuild returns to procedural geometry".into());
        Ok(report)
    }
}
