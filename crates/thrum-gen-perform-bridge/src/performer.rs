//! The performer for one generated creature: the vendored `thrum_gen_behaviour::Performer`
//! behind Thrum's motor contract.

use crate::mapping::{requests, UNMAPPED};
use crate::{PerformError, PerformFrame, PerformState, TICK_DT};
use glam::{Quat, Vec3};
use std::collections::BTreeSet;
use std::path::Path;
use thrum_core::intent::{BodyFeedback, MotorIntent};
use thrum_core::math::Xf;
use thrum_core::skeleton::{BoneRole, EyePose, Pose};
use thrum_gen::Generated;
use thrum_gen_behaviour::{Intended, Intention, LiveInputs, Performer as Vendored, PerformerConfig, PerformerState, Personality, Subject};
use thrum_gen_bridge::Bridged;
use thrum_gen_core::{AnatomyGraph, OntogenError, RigData};
use thrum_gen_motion::{Repertoire, Scene, TemplateStore};
use thrum_gen_rig::Articulation;

/// The creature repertoire of the repository. Its templates sit beside it.
const REPERTOIRE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/gen/repertoire/creature.repertoire.json");

/// Notes every performer carries, listed once.
fn base_notes() -> Vec<String> {
    vec![
        UNMAPPED.to_string(),
        "the vendored scene is flat at height 0; the ground function only offsets the root height".to_string(),
        "top speed is the Thrum default; the vendored top speed is not reported".to_string(),
        "eye lids and pupils are not produced by the vendored frame; eyes are posed by their bones".to_string(),
    ]
}

fn vendored_text(e: &OntogenError) -> String {
    format!("[{}] {}", e.code, e.message)
}

/// The inputs the vendored performer is built from. Kept so a restore can rebuild it.
struct Setup {
    graph: AnatomyGraph,
    rig: RigData,
    articulation: Articulation,
    personality: Personality,
    repertoire: Repertoire,
    templates: TemplateStore,
    scene: Scene,
}

fn personality_of(generated: &Generated) -> Personality {
    let read = |name: &str, slot: &mut f32| {
        if let Some(v) = generated.document.personality.get(name) {
            *slot = v.to_f32().clamp(0.0, 1.0);
        }
    };
    let mut p = Personality::default();
    read("boldness", &mut p.boldness);
    read("sociability", &mut p.sociability);
    read("energy", &mut p.energy);
    read("curiosity", &mut p.curiosity);
    read("calm", &mut p.calm);
    read("affection", &mut p.affection);
    p
}

fn setup(generated: &Generated) -> Result<Setup, PerformError> {
    let text = std::fs::read_to_string(REPERTOIRE).map_err(|e| PerformError::Repertoire { path: REPERTOIRE.to_string(), message: e.to_string() })?;
    let repertoire: Repertoire = serde_json::from_str(&text).map_err(|e| PerformError::Repertoire { path: REPERTOIRE.to_string(), message: e.to_string() })?;
    let dir = Path::new(REPERTOIRE).parent().unwrap_or(Path::new("."));
    let templates = TemplateStore::load(&repertoire, dir).map_err(|e| PerformError::Repertoire { path: REPERTOIRE.to_string(), message: vendored_text(&e) })?;
    let articulation =
        thrum_gen_rig::articulate(&generated.graph, &generated.rig, Some(&generated.mesh)).map_err(|e| PerformError::Performer(vendored_text(&e)))?;
    Ok(Setup {
        graph: generated.graph.clone(),
        rig: generated.rig.clone(),
        articulation,
        personality: personality_of(generated),
        repertoire,
        templates,
        scene: Scene::default(),
    })
}

fn build(setup: &Setup, seed: u64) -> Result<Vendored, PerformError> {
    let subject = Subject { graph: &setup.graph, rig: &setup.rig, articulation: &setup.articulation };
    let config = PerformerConfig { seed, ..PerformerConfig::default() };
    Vendored::new(subject, &setup.personality, &setup.repertoire, &setup.templates, &setup.scene, PerformerState::standing([0.0; 3], 0.0), config)
        .map_err(|e| PerformError::Performer(vendored_text(&e)))
}

/// 64-bit FNV-1a over little-endian bytes; floats enter by their bit patterns.
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= u64::from(*x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.bytes(&v.to_bits().to_le_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        self.u64(v.len() as u64);
        for x in v {
            self.f32(*x);
        }
    }
    fn finish(self) -> u64 {
        self.0
    }
}

/// A generated creature's performer, in Thrum's motor contract.
pub struct Performer {
    seed: u64,
    setup: Setup,
    inner: Vendored,
    history: Vec<MotorIntent>,
    /// Thrum bone index -> rig bone index, when the generated rig has the bone.
    bone_map: Vec<Option<usize>>,
    /// Thrum bones that carry the root (kept at rest: the root transform is separate).
    is_root: Vec<bool>,
    /// Thrum rest locals, used for bones the vendored pose omits.
    rest: Vec<Xf>,
    head_bone: Option<usize>,
    eye_bones: Vec<usize>,
    base_notes: Vec<String>,
    pending: Vec<String>,
    noted: BTreeSet<String>,
    last_body: Option<Intention>,
    last_look: Option<Intention>,
    prev_pos: Vec3,
}

impl Performer {
    /// A performer for `generated`, which `bridged` converted to Thrum's types. `seed` is the
    /// creature seed of the vendored performer (variants and instantiated performances).
    pub fn new(generated: &Generated, bridged: &Bridged, seed: u64) -> Result<Self, PerformError> {
        let bones = bridged.skeleton.bones.len();
        if bridged.bone_ids.len() != bones {
            return Err(PerformError::BoneIds { bones, ids: bridged.bone_ids.len() });
        }
        let setup = setup(generated)?;
        let inner = build(&setup, seed)?;
        let bone_map = bridged.bone_ids.iter().map(|id| setup.rig.bone_index(id)).collect();
        let is_root = bridged.skeleton.bones.iter().map(|b| b.role == BoneRole::Root).collect();
        let rest = bridged.skeleton.rest_pose().local;
        let base = base_notes();
        Ok(Performer {
            seed,
            inner,
            history: Vec::new(),
            bone_map,
            is_root,
            rest,
            head_bone: bridged.skeleton.find_role(BoneRole::Head),
            eye_bones: bridged.face.eyes.iter().map(|e| e.eye).collect(),
            pending: base.clone(),
            noted: base.iter().cloned().collect(),
            base_notes: base,
            last_body: None,
            last_look: None,
            prev_pos: Vec3::ZERO,
            setup,
        })
    }

    /// Advance one fixed tick (`TICK_DT`) under `intent` and return the frame in Thrum's types.
    /// `ground` gives the ground height at (x, z); it offsets the root height only.
    pub fn step(&mut self, intent: &MotorIntent, ground: &dyn Fn(f32, f32) -> f32) -> PerformFrame {
        let tick = self.history.len() as u64;
        self.history.push(intent.clone());
        let mut notes = std::mem::take(&mut self.pending);

        let req = requests(intent, tick);
        if self.last_body.as_ref() != Some(&req.body) {
            self.last_body = Some(req.body.clone());
            self.send(req.body, &mut notes);
        }
        if let Some(look) = req.look {
            if self.last_look.as_ref() != Some(&look) {
                self.last_look = Some(look.clone());
                self.send(look, &mut notes);
            }
        }
        if let Some(startle) = req.startle {
            self.send(startle, &mut notes);
        }
        if let Err(e) = self.inner.tick(TICK_DT, &LiveInputs::none()) {
            self.note(format!("performer tick failed: {}", vendored_text(&e)), &mut notes);
        }
        self.compose(intent, ground, notes)
    }

    fn send(&mut self, intention: Intention, notes: &mut Vec<String>) {
        let text = match self.inner.intend(intention) {
            Ok(Intended::Unserved(u)) => {
                for r in &u.reasons {
                    let text = format!("unserved {}: {} ({})", u.intention.id, r.code, r.detail);
                    self.note(text, notes);
                }
                return;
            }
            Ok(_) => return,
            Err(e) => format!("intention refused: {}", vendored_text(&e)),
        };
        self.note(text, notes);
    }

    fn note(&mut self, text: String, notes: &mut Vec<String>) {
        if self.noted.insert(text.clone()) {
            notes.push(text);
        }
    }

    fn compose(&mut self, intent: &MotorIntent, ground: &dyn Fn(f32, f32) -> f32, notes: Vec<String>) -> PerformFrame {
        let frame = self.inner.frame();
        let model = thrum_gen_rig::forward(&self.setup.rig, &frame.pose);
        let bone_map = &self.bone_map;
        let model_at = |thrum: usize| -> Option<Vec3> { bone_map.get(thrum).copied().flatten().and_then(|j| model.get(j)).map(|(t, _)| Vec3::from_array(*t)) };

        let t = frame.root.translation;
        let pos = Vec3::new(t[0], ground(t[0], t[2]) + t[1], t[2]);
        let root = Xf::new(pos, Quat::from_array(frame.root.rotation));

        let local: Vec<Xf> = self
            .rest
            .iter()
            .enumerate()
            .map(|(i, rest)| {
                if self.is_root[i] {
                    return *rest;
                }
                match self.bone_map[i].and_then(|j| frame.pose.locals.get(j)) {
                    Some(tf) => Xf::new(Vec3::from_array(tf.translation), Quat::from_array(tf.rotation)),
                    None => *rest,
                }
            })
            .collect();

        let eyes_at: Vec<Vec3> = self.eye_bones.iter().filter_map(|&b| model_at(b)).map(|p| root.point(p)).collect();
        let eye_pos = if eyes_at.is_empty() {
            self.head_bone.and_then(model_at).map(|p| root.point(p)).unwrap_or(pos + Vec3::Y * 0.25)
        } else {
            eyes_at.iter().copied().sum::<Vec3>() / eyes_at.len() as f32
        };

        let forward = root.r * Vec3::Z;
        let head_dir = self
            .head_bone
            .and_then(|b| self.bone_map.get(b).copied().flatten())
            .and_then(|j| model.get(j))
            .map(|(_, r)| root.dir(Quat::from_array(*r) * Vec3::Z).normalize_or(forward))
            .unwrap_or(forward);

        let flat_step = Vec3::new(pos.x - self.prev_pos.x, 0.0, pos.z - self.prev_pos.z);
        let speed = flat_step.length() / TICK_DT;
        let top_speed = BodyFeedback::default().top_speed;
        let arrived =
            intent.move_target.filter(|p| p.is_finite()).is_some_and(|p| Vec3::new(p.x - pos.x, 0.0, p.z - pos.z).length() <= intent.standoff.max(0.0));
        let feedback = BodyFeedback {
            pos,
            yaw: forward.x.atan2(forward.z),
            speed,
            top_speed,
            eye_pos,
            head_dir,
            arrived,
            blocked: false,
            exertion: (speed / top_speed).clamp(0.0, 1.0),
            radius: BodyFeedback::default().radius,
            flipping: false,
            leaping: false,
        };

        let gait = self.inner.state().current.as_ref().map_or_else(|| "still".to_string(), |c| c.capability.clone());
        let eyes = vec![EyePose::default(); self.eye_bones.len()];
        self.prev_pos = pos;
        PerformFrame { root, pose: Pose { local }, eyes, feedback, gait, notes }
    }

    /// Everything needed to continue this performer.
    pub fn state(&self) -> PerformState {
        PerformState { seed: self.seed, history: self.history.clone() }
    }

    /// Continue from `state`, which must come from a performer of the same seed and creature.
    /// The vendored performer is rebuilt and replayed through the recorded intents.
    pub fn restore(&mut self, state: &PerformState) -> Result<(), PerformError> {
        if state.seed != self.seed {
            return Err(PerformError::Seed { state: state.seed, seed: self.seed });
        }
        self.inner = build(&self.setup, self.seed)?;
        self.history.clear();
        self.last_body = None;
        self.last_look = None;
        self.prev_pos = Vec3::ZERO;
        self.pending = self.base_notes.clone();
        self.noted = self.base_notes.iter().cloned().collect();
        for intent in &state.history {
            let _ = self.step(intent, &|_, _| 0.0);
        }
        Ok(())
    }

    /// FNV-1a over the bit patterns of the performer's frame, state and history length.
    pub fn hash(&self) -> u64 {
        let mut h = Fnv::new();
        h.u64(self.history.len() as u64);
        let f = self.inner.frame();
        h.f32(f.time);
        h.f32s(&f.root.translation);
        h.f32s(&f.root.rotation);
        h.f32s(&f.root.scale);
        for t in &f.pose.locals {
            h.f32s(&t.translation);
            h.f32s(&t.rotation);
            h.f32s(&t.scale);
        }
        for (name, v) in &f.pose.morphs {
            h.bytes(name.as_bytes());
            h.f32(*v);
        }
        h.f32s(&f.channels);
        let s = self.inner.state();
        h.f32s(&s.position);
        h.f32(s.heading);
        h.f32s(&self.prev_pos.to_array());
        h.finish()
    }
}
