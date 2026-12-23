//! Behaviour and presentation commands: reactions, personality, animation sampling, motion
//! reports, art direction and breeding. None of these needs a GPU.

use super::handlers::{creature_param, out_param, stored, summary};
use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::creature;
use crate::depgraph::{invalidated_by, Resource};
use crate::session::Session;
use crate::synth::{SynthOptions, Synthesizer};
use serde_json::{json, Map, Value};
use thrum_gen_core::expr::Expr;
use thrum_gen_core::{AnimationRequest, CreatureDocument, Emotion, MeshQuality, OntogenError, Result};
use thrum_gen_development as dev;

/// The stimuli `react` understands, from `thrum_gen_animation::Stimulus`.
pub const STIMULI: &[&str] = &["stranger", "owner", "food", "loud_noise", "threat", "play", "touch", "rest"];
/// The emotions, from `thrum_gen_animation::EMOTIONS`.
pub const EMOTIONS: &[&str] = &["neutral", "curiosity", "happiness", "fear", "anger", "fatigue", "affection", "alertness"];

/// Controller parameters of a creature: the defaults of its locomotion plan overridden by the
/// resolved parameters stored in the document (which include personality, social state and fatigue).
pub fn anim_params_of(doc: &CreatureDocument) -> thrum_gen_animation::AnimParams {
    let mut params = thrum_gen_animation::default_params(&doc.animation.locomotion);
    for (k, v) in &doc.animation.params {
        params.insert(k.clone(), v.to_f32());
    }
    params
}

fn unit_param(p: &Params, name: &str, default: f64) -> Result<f32> {
    let v = p.f64(name).unwrap_or(default);
    if !(0.0..=1.0).contains(&v) {
        return Err(OntogenError::new("command.invalid_param", format!("`{name}` is {v}, outside 0..=1")).subject(name).hint("give a number from 0 to 1"));
    }
    Ok(v as f32)
}

// ------------------------------------------------------------------------ react

fn react(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let kind = p.need("stimulus")?.to_string();
    let intensity = unit_param(p, "intensity", 1.0)?;
    let params = anim_params_of(&doc);
    let reaction = thrum_gen_animation::react(&params, &thrum_gen_animation::Stimulus { kind: kind.clone(), intensity });
    Ok(json!({
        "creature": summary(&doc),
        "stimulus": { "kind": kind, "intensity": intensity },
        "emotion": reaction.emotion,
        "animation": reaction.animation,
        "animation_supported": doc.animation.animations.contains(&reaction.animation),
        "approach": reaction.approach,
        "recovery_seconds": reaction.recovery_seconds,
        "personality": doc.personality,
        "state": { "fatigue": params.get("state.fatigue"), "bonding": params.get("social.bonding") },
    }))
}

// ------------------------------------------------------------------ personality

fn personality(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let species = doc.inline_species()?;
    let phenotype = dev::express_phenotype(species, &doc.genome, &doc.development)?;
    let env = dev::expression_env(&doc.genome, &doc.development, species, &phenotype);
    let axes = dev::express_personality(species, &doc.genome, &doc.development, &phenotype)?;
    let mut list = Vec::new();
    for (axis, expr) in &species.personality {
        let mut inputs = Map::new();
        for variable in Expr::parse(expr)?.variables() {
            inputs.insert(variable.clone(), env(&variable).map_or(Value::Null, |v| json!(v)));
        }
        list.push(json!({ "axis": axis, "value": axes.get(axis), "expression": expr, "inputs": inputs }));
    }
    Ok(json!({
        "creature": summary(&doc),
        "axes": list,
        "values": axes,
        "stored_matches": axes == doc.personality,
        "stage": doc.development.stage,
        "social": doc.development.social,
        "skills": doc.development.skills,
    }))
}

// ------------------------------------------------------------- animation.sample

fn animation_sample(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |session| {
        let doc = session.load_creature(p.need("creature")?)?;
        let animation = p.need("animation")?.to_string();
        let fps = p.f64("fps").unwrap_or(30.0);
        if !(1.0..=240.0).contains(&fps) {
            return Err(OntogenError::new("command.invalid_param", format!("`fps` must be between 1 and 240, got {fps}")).subject("fps"));
        }
        let fps = fps as f32;
        let art = session.synth.synthesize(&doc, SynthOptions::new(MeshQuality::Low, 16))?;
        let (rig, graph) = (&art.geometry.rig, &art.geometry.graph);
        let duration = if animation == "bind" {
            0.0
        } else {
            if !art.animations.iter().any(|a| a == &animation) {
                return Err(OntogenError::new("animation.unsupported", format!("this creature does not support the `{animation}` animation"))
                    .subject(animation)
                    .hint(format!("available: bind, {}", art.animations.join(", "))));
            }
            thrum_gen_animation::clip_duration(rig, graph, &art.anim_params, &animation)?
        };
        let frames = match p.ranged("frames", 1, 600)? {
            Some(n) => n as usize,
            None => ((duration * fps).round() as usize).clamp(1, 600),
        };
        let emotion = p.str("emotion").map(|name| Emotion { name: name.to_string(), intensity: p.f32("emotion_intensity").unwrap_or(1.0).clamp(0.0, 1.0) });
        let life = p.bool_or("life", true);
        let params = life_params(&art.anim_params, life);
        let row = |t: &thrum_gen_core::Transform| {
            json!([t.translation[0], t.translation[1], t.translation[2], t.rotation[0], t.rotation[1], t.rotation[2], t.rotation[3]])
        };
        let mut samples = Vec::new();
        for i in 0..frames {
            let time = i as f32 / fps;
            let request = AnimationRequest { animation: animation.clone(), time, emotion: emotion.clone(), ..Default::default() };
            let mut pose = if life { Synthesizer::pose(&art, &request)? } else { thrum_gen_animation::evaluate(rig, graph, &params, &request)? };
            thrum_gen_rig::clamp_pose(rig, &mut pose);
            samples.push(json!({ "index": i, "time": time, "locals": pose.locals.iter().map(row).collect::<Vec<_>>() }));
        }
        Ok(json!({
            "creature": summary(&doc),
            "animation": animation,
            "emotion": emotion,
            "fps": fps,
            "frames": frames,
            "duration_s": duration,
            "looping": !matches!(animation.as_str(), "sit" | "rest"),
            "layout": "locals[bone] = [tx, ty, tz, qx, qy, qz, qw]: the bone's transform relative to its parent",
            "bones": rig.bones.iter().map(|b| json!({ "id": b.id, "parent": b.parent.map(|i| rig.bones[i as usize].id.clone()) })).collect::<Vec<_>>(),
            "bind": rig.bones.iter().map(|b| row(&b.bind_local)).collect::<Vec<_>>(),
            "samples": samples,
        }))
    })
}

// ---------------------------------------------------------------- motion.report

/// The creature's controller parameters, with the life layer switched off when `life` is false.
fn life_params(params: &thrum_gen_animation::AnimParams, life: bool) -> thrum_gen_animation::AnimParams {
    let mut params = params.clone();
    if !life {
        params.insert("life".to_string(), 0.0);
    }
    params
}

/// One-line definitions of the liveness measures (docs/animation.md, "Liveness measures").
const LIVENESS_DEFINITIONS: &[(&str, &str)] = &[
    ("gaze_locked_fraction", "share of samples in which every eye is still relative to the skull (in-head angular speed below 2 deg/s); 1 is a stare locked to the skull"),
    ("world_gaze", "during fixations (the stretches between saccades), RMS angle between each eye's gaze and the direction to its mean gaze point, and RMS distance of the gaze point at the look-ahead distance from that mean; the same for the bare skull-forward ray"),
    ("saccades", "runs of world-gaze angular speed above 90 deg/s: count, per second, amplitude (deg) and duration (ms) spreads, and the least-squares main sequence duration = intercept + slope * amplitude"),
    ("eye_head_lead", "for saccades of at least 10 deg, how long (ms) the eyes' onset precedes the start of a new head movement along the shift (relative to the same animation without the life layer: speed along it above 20 deg/s, then at least 1 deg of travel); positive is eyes first"),
    ("blinks", "blinks are upper-lid closures above 85% of the closing limit: count, rate, mean interval, coefficient of variation of the intervals, periodicity (highest normalised autocorrelation of the closure signal at lags 0.4 s to half the window; near 1 for a fixed schedule) and the share that begin with a saccade"),
    ("left_right_asymmetry_deg", "RMS angle between each left lid, brow and ear control and the mirror image of its right partner"),
    ("loop_repetition", "1 - rms(F(t + loop) - F(t)) / (sqrt 2 * rms(F - mean F)) over the face controls F; 1 repeats exactly every motion loop (a still face counts as 1), 0 is unrelated"),
    ("state", "range of each internal state variable over the window (absent with the life layer off)"),
];

fn motion_report(session: &mut Session, p: &Params) -> Result<Value> {
    with_call_art(session, p, |session| {
        let doc = session.load_creature(p.need("creature")?)?;
        let animation = p.need("animation")?;
        let art = session.synth.synthesize(&doc, SynthOptions::new(MeshQuality::Low, 16))?;
        if !art.animations.iter().any(|a| a == animation) {
            return Err(OntogenError::new("animation.unsupported", format!("this creature does not support the `{animation}` animation"))
                .subject(animation)
                .hint(format!("available: {}", art.animations.join(", "))));
        }
        let params = life_params(&art.anim_params, p.bool_or("life", true));
        let report = thrum_gen_animation::motion_report(&art.geometry.rig, &art.geometry.graph, &params, animation)?;
        let seconds = p.f64("liveness_seconds").unwrap_or(20.0);
        let liveness = if seconds > 0.0 && animation != "stance" {
            let mut request = super::handlers::animation_request(p, animation)?;
            request.animation = animation.to_string();
            let fps = p.f64("liveness_fps").unwrap_or(120.0) as f32;
            let r = thrum_gen_animation::liveness_report(&art.geometry.rig, &art.geometry.graph, &params, &request, seconds as f32, fps)?;
            serde_json::to_value(r)?
        } else {
            Value::Null
        };
        let has = |issue: &str| report.issues.iter().any(|i| i == issue);
        let checks = json!({
            "foot_slide": { "passed": !has("foot_slide"), "value": report.rms_foot_slide, "unit": "m/s rms over planted feet" },
            "penetration": { "passed": !has("penetration"), "value": report.feet.iter().map(|f| f.max_penetration).fold(0.0f32, f32::max), "unit": "m below the ground" },
            "joint_limits": { "passed": !has("joint_limits") && report.joint_limit_clamps == 0, "value": report.joint_limit_clamps, "unit": "bones clamped over all samples" },
            "over_reach": { "passed": !has("over_reach"), "value": report.max_stretch, "unit": "fraction of the longest reach" },
            "stance": { "passed": !has("no_stance"), "value": report.all_feet_have_stance, "unit": "every foot planted for a while" },
        });
        Ok(json!({
            "creature": summary(&doc),
            "animation": animation,
            "report": report,
            "liveness": liveness,
            "liveness_definitions": LIVENESS_DEFINITIONS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<String, Value>>(),
            "passed": report.issues.is_empty(),
            "checks": checks,
            "issues": report.issues,
            "thresholds": "the thresholds are those of thrum-gen-animation's motion_report: an issue is raised for foot slide, penetration, over-reach, a foot that never plants, or any joint-limit clamp",
        }))
    })
}

// -------------------------------------------------------------------------- art

fn art_json(info: &crate::session::ArtInfo, art: &thrum_gen_core::ArtDirection) -> Value {
    json!({ "id": info.id, "name": info.name, "source": info.source, "hash": info.hash, "description": art.description,
        "values": art.flattened() })
}

fn art_show(session: &mut Session, p: &Params) -> Result<Value> {
    let active = session.art_info();
    let shown = match p.str("art") {
        Some(name) => {
            let loaded = session.load_art(name)?;
            let hash = thrum_gen_core::content_hash(&loaded.art)?;
            let info = crate::session::ArtInfo { id: loaded.art.id.clone(), name: loaded.art.name.clone(), source: loaded.source, hash };
            art_json(&info, &loaded.art)
        }
        None => art_json(&active, session.active_art()),
    };
    Ok(json!({ "active": active, "art": shown, "inspected_active": p.str("art").is_none(), "available": session.art_names() }))
}

fn art_set(session: &mut Session, p: &Params) -> Result<Value> {
    let previous = session.art_info();
    let loaded = session.load_art(p.need("art")?)?;
    session.set_art(loaded);
    let current = session.art_info();
    Ok(json!({
        "previous": previous,
        "active": current,
        "changed": previous.hash != current.hash,
        "invalidated": invalidated_by(&[Resource::ArtDirection]),
        "canonical_state_changed": false,
        "note": "geometry, textures and clips are rebuilt under the new art direction; genome, development state and phenotype are untouched",
    }))
}

// ------------------------------------------------------------------------ breed

fn breed(session: &mut Session, p: &Params) -> Result<Value> {
    let a = session.load_creature(p.need("a")?)?;
    let b = session.load_creature(p.need("b")?)?;
    let seed = p.u64("seed").unwrap_or(0);
    let child = creature::breed(&a, &b, seed, &session.created_by())?;
    let record = creature::breeding_of(&child)?;
    stored(
        session,
        &child,
        p,
        json!({
            "seed": seed,
            "parents": record.as_ref().map(|r| r.parents.iter().map(|x| json!({ "creature_id": x.creature_id, "state_hash": x.state_hash,
                "genome_hash": x.genome_hash, "shape_families": x.genome.shape_families })).collect::<Vec<_>>()),
            "shape_families": { "a": a.genome.shape_families, "b": b.genome.shape_families, "child": child.genome.shape_families },
            "traits": child.genome.traits,
        }),
    )
}

pub fn specs() -> Vec<CommandSpec> {
    let emotion = || opt("emotion", Ty::Enum(EMOTIONS), "Emotion layered on the animation: face controls and body language.");
    vec![
        CommandSpec::new("react", "Say how this creature reacts to a stimulus: the emotion, the animation, how far it approaches and how long it takes to recover (from its personality and state).",
          vec![creature_param(), req("stimulus", Ty::Enum(STIMULI), "What happened to the creature."),
               def("intensity", Ty::F64, "1", "Strength of the stimulus, 0..1.")],
          "`emotion` {name, intensity}, `animation`, `animation_supported`, `approach` (-1 retreat .. 1 approach), `recovery_seconds`, the `personality` and `state` that decided it.", react),
        CommandSpec::new("personality", "Show a creature's personality axes with the expressions and input values that produced them.",
          vec![creature_param()],
          "`axes`: per axis {axis, value, expression, inputs (every variable of the expression and its value)}; `values`; `stored_matches` (the document's stored axes equal the recomputed ones).", personality),
        CommandSpec::new("animation.sample", "Sample an animation (optionally with an emotion) into per-frame bone-local transforms an agent can play.",
          vec![creature_param(), req("animation", Ty::Str, "bind or an animation the creature supports (see `animation info`)."),
               emotion(), def("emotion_intensity", Ty::F64, "1", "Emotion strength 0..1."),
               def("fps", Ty::F64, "30", "Frames per second (1..240); frame i is at time i / fps."),
               opt("frames", Ty::U64, "How many frames (1..600); default: one cycle, round(duration * fps)."),
               def("life", Ty::Bool, "true", "Run the life layer (attention, internal state, state-driven face); false gives the motion without it."), art_param()],
          "`bones` (id, parent), `bind` locals, `samples`: per frame {index, time, locals[bone] = [tx, ty, tz, qx, qy, qz, qw]}, `duration_s`, `looping`.", animation_sample),
        CommandSpec::new("motion.report", "Measure the quality of one animation over a cycle: foot slide, penetration, joint-limit clamps, reach and stance, with a pass/fail summary.",
          {
              let mut v = vec![creature_param(), req("animation", Ty::Str, "An animation the creature supports (walk, trot, run, turn, idle, ...)."),
                  def("life", Ty::Bool, "true", "Run the life layer (attention, internal state, state-driven face); false measures the motion without it."),
                  def("liveness_seconds", Ty::F64, "20", "Seconds of the animation the liveness block measures, from `time` (0 skips it)."),
                  def("liveness_fps", Ty::F64, "120", "Sampling rate of the liveness block (30..480).")];
              v.extend(super::handlers::animation_params().into_iter().filter(|s| matches!(s.name, "time" | "speed" | "turn" | "look_at" | "points_of_interest" | "emotion" | "emotion_intensity")));
              v.push(art_param());
              v
          },
          "`report` (thrum-gen-animation's MotionReport), `checks` (per check passed/value/unit), `issues`, `passed`, `liveness` (gaze locked to the skull, world gaze drift, saccades, eye-head lead, blinks, symmetry, loop repetition, internal state ranges) and `liveness_definitions`.", motion_report),
        CommandSpec::new("art.show", "Show the art direction in force (or inspect another one without activating it) and the names that can be loaded.",
          vec![opt("art", Ty::Str, "An art direction to inspect without activating it: `default`, a name in the art directories, or a .json path. Omit for the active one.")],
          "`active` (id, name, source, hash), `art` (the inspected one, with every value), `available`.", art_show).varying(),
        CommandSpec::new("art.set", "Make an art direction the one used by every later render, export and evaluation in this session. Canonical state is untouched.",
          vec![req("art", Ty::Str, "`default`, a name looked up as <name>.json in the art directories (examples/art), or a path to an art .json file. It is validated first.")],
          "`previous`, `active`, `changed`, `invalidated` (the derived resources an art change rebuilds).", art_set).varying().stateful(),
        CommandSpec::new("breed", "Create offspring of two creatures of one species: the genome comes from inheritance, the provenance records both parents, and the child replays from them.",
          vec![req("a", Ty::Path, "First parent."), req("b", Ty::Path, "Second parent (same species definition)."),
               req("seed", Ty::U64, "Seed of the inheritance draw; the child's identity is (species, both parents' genome hashes, this seed)."), out_param()],
          "`creature` (the child, at tick 0), `parents` (id, state hash, genome hash, shape families), `shape_families`, `traits`, `handle`, `out`.", breed).stateful(),
    ]
}
