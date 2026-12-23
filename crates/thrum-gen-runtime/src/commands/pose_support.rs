//! What the `pose.*` commands share, and what later motion commands reuse: reading a pose from
//! parameters (channels, patterns, goals, limit policy), solving it, measuring the result
//! (landmarks, support contacts, centre of mass) and rendering a posed creature.

use super::{def, opt, ParamSpec, Params, Ty};
use crate::session::{RenderOptions, Session};
use crate::synth::{Artifacts, SynthOptions};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use thrum_gen_core::{ContentHash, CreatureDocument, MeshQuality, OntogenError, Pose, Result, TextureImage};
use thrum_gen_deform::{helper_pose, DeformedSurface, Deformer};
use thrum_gen_render::{style_from_art, CameraSpec, HeatRange, Overlays, SceneCreature, SceneRequest};
use thrum_gen_rig::{
    channel_names, landmark_positions, match_channels, skin_matrices, solve_pose, world_matrices, Articulation, ControlKind, ControlState, Goal, LimitMode,
    SolveNote, SolveOptions,
};

/// An axis-aligned box, `(min, max)`.
pub(crate) type Bounds = ([f32; 3], [f32; 3]);

/// A support whose contact point is within this share of the reference length of the ground
/// counts as planted.
const PLANTED_SHARE: f32 = 0.02;

/// The identity placement: the root frame at the origin.
pub(crate) const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

// ------------------------------------------------------------------ the creature

/// A creature at one tick with its derived artifacts and articulation.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub doc: CreatureDocument,
    pub art: Artifacts,
    pub articulation: Arc<Articulation>,
}

/// The creature a reference names, at `tick` when given.
pub(crate) fn load(session: &Session, reference: &str, tick: Option<u64>) -> Result<CreatureDocument> {
    super::render_cmds::at_tick(session.load_creature(reference)?, tick)
}

/// Synthesize a document with `opts` and derive its articulation.
pub(crate) fn prepare_doc(session: &mut Session, doc: CreatureDocument, opts: SynthOptions) -> Result<Prepared> {
    let art = session.synth.synthesize(&doc, opts)?;
    let articulation = session.articulation(&art)?;
    Ok(Prepared { doc, art, articulation })
}

/// [`load`] then [`prepare_doc`].
pub(crate) fn prepare(session: &mut Session, reference: &str, tick: Option<u64>, opts: SynthOptions) -> Result<Prepared> {
    let doc = load(session, reference, tick)?;
    prepare_doc(session, doc, opts)
}

/// Synthesis options of commands that never draw: the coarsest mesh and the smallest texture.
/// The articulation does not depend on either.
pub(crate) fn analysis_options() -> SynthOptions {
    SynthOptions::new(MeshQuality::Low, 16)
}

// ------------------------------------------------------------------ names

fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The `n` names nearest to `target` by edit distance, ties in byte order.
pub(crate) fn nearest<I: IntoIterator<Item = String>>(names: I, target: &str, n: usize) -> Vec<String> {
    let mut scored: Vec<(usize, String)> = names.into_iter().map(|s| (edit_distance(&s, target), s)).collect();
    scored.sort();
    scored.dedup();
    scored.into_iter().take(n).map(|(_, s)| s).collect()
}

fn unknown_channel_hint(art: &Articulation, name: &str) -> String {
    let mut text = format!("`{name}`: nearest channels: {}", nearest(channel_names(art), name, 5).join(", "));
    if let Some((control, _)) = name.rsplit_once(':') {
        if let Some(c) = art.control(control) {
            text.push_str(&format!("; components of `{control}`: {}", c.components.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
    }
    text
}

fn bad_value(key: &str, v: &Value) -> OntogenError {
    OntogenError::new("pose.value", format!("channel `{key}` needs a finite number, got `{v}`"))
        .subject(key)
        .hint("a pose maps channel ids to numbers: {\"attitude:crouch\": 0.6}")
}

// ------------------------------------------------------------------ pose input

/// Parameters shared by every command that takes a pose, solved with goals and a limit policy.
pub(crate) fn pose_input_params() -> Vec<ParamSpec> {
    vec![
        opt("pose", Ty::Json, "The pose: a JSON object of channel to value (`{\"attitude:crouch\": 0.6, \"head:yaw\": 40}`), or the text `channel=value&channel=value`. A key may be a pattern: `*` wildcards (`ear.*:lift`) or an `@group` with an optional component (`@ears:lift`); it sets every channel it matches, and an exact channel beats a pattern. Absent channels are neutral. Units are those of `articulation show --detail controls`."),
        opt("goals", Ty::Json, "IK goals, model space: `[{\"effector\": \"leg.front.left/foot\", \"position\": [x, y, z], \"pitch\": 0, \"weight\": 1}]`. `effector` is an effector control or a chain control (its tip); `pitch` and `weight` are optional (weight 1)."),
        def("limits", Ty::Enum(&["clamp", "allow", "free"]), "clamp", "Joint limit policy: `clamp` (soft knee at the limits), `allow` (limits widened by `excess`) or `free`. A clamp is reported in `notes`."),
        def("excess", Ty::F64, "0.25", "With `limits: allow`: the share of each range's width added beyond its limits."),
        def("lenient", Ty::Bool, "false", "A channel the creature does not have becomes a note instead of the error `pose.unknown_channel`."),
    ]
}

/// The limit policy of a call.
pub(crate) fn limit_mode(p: &Params) -> Result<LimitMode> {
    Ok(match p.str("limits").unwrap_or("clamp") {
        "free" => LimitMode::Free,
        "allow" => {
            let excess = p.f64("excess").unwrap_or(0.25);
            if !(0.0..=4.0).contains(&excess) {
                return Err(OntogenError::new("command.invalid_param", format!("`excess` is {excess}, outside 0..=4")).subject("excess"));
            }
            LimitMode::Allow { excess: excess as f32 }
        }
        _ => LimitMode::Clamp,
    })
}

/// `channel=value` terms joined by `&`, or an object, as `(key, value)` pairs.
fn entries(v: &Value) -> Result<Vec<(String, f32)>> {
    let number = |key: &str, v: &Value| -> Result<f32> {
        let f = match v {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        f.filter(|f| f.is_finite()).map(|f| f as f32).ok_or_else(|| bad_value(key, v))
    };
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Object(m) => m.iter().map(|(k, v)| Ok((k.clone(), number(k, v)?))).collect(),
        Value::String(s) => s
            .split('&')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|term| {
                let (k, v) = term.rsplit_once('=').ok_or_else(|| {
                    OntogenError::new("pose.parse", format!("pose term `{term}` is not `channel=value`"))
                        .subject(term)
                        .hint("write `attitude:crouch=0.5&head:yaw=40`, or pass a JSON object")
                })?;
                Ok((k.trim().to_string(), number(k.trim(), &Value::String(v.to_string()))?))
            })
            .collect(),
        other => Err(OntogenError::new("pose.parse", format!("a pose is an object or `channel=value&...` text, got `{other}`"))
            .subject("pose")
            .hint("{\"attitude:crouch\": 0.6}")),
    }
}

/// A pose as written, resolved against an articulation.
pub(crate) struct PoseSpec {
    /// Every channel set, patterns expanded.
    pub state: ControlState,
    /// For each pattern key: the channels it matched.
    pub expanded: BTreeMap<String, Vec<String>>,
    /// Notes for channels dropped under `lenient`.
    pub notes: Vec<Value>,
}

/// Resolve a pose value (`pose` parameter form) against `art`: expand patterns, then apply exact
/// channels over them. Unknown channels are `pose.unknown_channel` (all of them listed) unless
/// `lenient`, when each becomes a note.
pub(crate) fn resolve_pose(art: &Articulation, v: &Value, lenient: bool) -> Result<PoseSpec> {
    let items = entries(v)?;
    let mut spec = PoseSpec { state: ControlState::new(), expanded: BTreeMap::new(), notes: Vec::new() };
    let mut unknown = Vec::new();
    for (key, value) in items.iter().filter(|(k, _)| k.contains('*') || k.starts_with('@')) {
        let matched = match_channels(art, key);
        if matched.is_empty() {
            unknown.push(key.clone());
        }
        for ch in &matched {
            spec.state.set(ch.clone(), *value);
        }
        spec.expanded.insert(key.clone(), matched);
    }
    for (key, value) in items.iter().filter(|(k, _)| !(k.contains('*') || k.starts_with('@'))) {
        if art.channel(key).is_some() {
            spec.state.set(key.clone(), *value);
        } else {
            unknown.push(key.clone());
        }
    }
    if !unknown.is_empty() {
        if !lenient {
            let hints: Vec<String> = unknown.iter().map(|u| unknown_channel_hint(art, u)).collect();
            return Err(OntogenError::new(
                "pose.unknown_channel",
                format!("this creature has no channel {}", unknown.iter().map(|u| format!("`{u}`")).collect::<Vec<_>>().join(", ")),
            )
            .subjects(unknown)
            .hint(hints.join("; ")));
        }
        for u in unknown {
            let nearest = nearest(channel_names(art), &u, 5);
            spec.notes.push(json!({ "code": "pose.unknown_channel", "channel": u, "nearest": nearest, "dropped": true }));
        }
    }
    Ok(spec)
}

/// The goals of a `goals` parameter, checked against the articulation.
pub(crate) fn parse_goals(art: &Articulation, v: Option<&Value>) -> Result<Vec<Goal>> {
    let Some(v) = v else {
        return Ok(Vec::new());
    };
    let bad = |what: String| {
        OntogenError::new("pose.goal", what)
            .subject("goals")
            .hint("[{\"effector\": \"leg.front.left/foot\", \"position\": [0.1, 0.2, 0.3], \"pitch\": 0, \"weight\": 1}]")
    };
    let list = v.as_array().ok_or_else(|| bad(format!("`goals` must be an array of goal objects, got `{v}`")))?;
    let targets = || art.controls.iter().filter(|c| matches!(c.kind, ControlKind::Effector | ControlKind::Chain)).map(|c| c.id.clone());
    let mut goals = Vec::new();
    for (i, g) in list.iter().enumerate() {
        let o = g.as_object().ok_or_else(|| bad(format!("goal {i} is not an object")))?;
        if let Some(extra) = o.keys().find(|k| !["effector", "position", "pitch", "weight"].contains(&k.as_str())) {
            return Err(bad(format!("goal {i} has no field `{extra}`")));
        }
        let effector = o.get("effector").and_then(Value::as_str).ok_or_else(|| bad(format!("goal {i} needs a string `effector`")))?;
        if !targets().any(|t| t == effector) {
            return Err(OntogenError::new("pose.goal", format!("goal {i}: `{effector}` is not an effector or chain control"))
                .subject(effector)
                .hint(format!("nearest: {}", nearest(targets(), effector, 5).join(", "))));
        }
        let position: Vec<f32> =
            o.get("position").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()).unwrap_or_default();
        if position.len() != 3 || position.iter().any(|x| !x.is_finite()) {
            return Err(bad(format!("goal {i} needs `position` as three numbers [x, y, z] in model space")));
        }
        let num = |name: &str| -> Result<Option<f32>> {
            match o.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(x) => x.as_f64().filter(|f| f.is_finite()).map(|f| Some(f as f32)).ok_or_else(|| bad(format!("goal {i}: `{name}` must be a number"))),
            }
        };
        goals.push(Goal {
            effector: effector.to_string(),
            position: [position[0], position[1], position[2]],
            pitch: num("pitch")?,
            weight: num("weight")?.unwrap_or(1.0),
        });
    }
    Ok(goals)
}

// ------------------------------------------------------------------ solving

/// A solved pose with the notes the solve produced, as JSON.
pub(crate) struct Solution {
    pub pose: Pose,
    pub state: ControlState,
    pub expanded: BTreeMap<String, Vec<String>>,
    pub notes: Vec<Value>,
    /// No channel off neutral and no goal: the pose is the bind pose.
    pub neutral: bool,
}

fn note_json(art: &Articulation, n: &SolveNote) -> Value {
    match n {
        SolveNote::Clamp(c) => {
            json!({ "code": "limit.clamp", "channel": c.channel, "channels": [c.channel], "wanted_deg": c.wanted, "got_deg": c.got })
        }
        SolveNote::Unreachable(u) => json!({ "code": "reach.unreachable", "effector": u.effector, "distance_short_m": u.distance_short }),
        SolveNote::Conflict(c) => json!({ "code": "constraint.conflict", "effector": c.effector, "weight": c.weight }),
        SolveNote::Unbound(u) => {
            json!({ "code": "pose.unbound", "channel": u.channel, "nearest": nearest(channel_names(art), &u.channel, 5) })
        }
    }
}

/// Solve a resolved pose with goals under a limit policy.
pub(crate) fn solve(art: &Articulation, rig: &thrum_gen_core::RigData, spec: PoseSpec, goals: &[Goal], mode: LimitMode) -> Solution {
    let limits = move |_: &str| mode;
    let solved = solve_pose(art, rig, &spec.state, &SolveOptions { limits: &limits, goals });
    let mut notes = spec.notes;
    // Clamps of the same size on neighbouring joints of a chain read as one note.
    let mut clamps: Vec<(f32, f32, Vec<String>)> = Vec::new();
    for n in &solved.notes {
        match n {
            SolveNote::Clamp(c) => match clamps.iter_mut().find(|(w, g, _)| *w == c.wanted && *g == c.got) {
                Some(group) => group.2.push(c.channel.clone()),
                None => clamps.push((c.wanted, c.got, vec![c.channel.clone()])),
            },
            other => notes.push(note_json(art, other)),
        }
    }
    for (wanted, got, channels) in clamps {
        notes.push(json!({ "code": "limit.clamp", "channel": channels[0], "channels": channels, "wanted_deg": wanted, "got_deg": got }));
    }
    let neutral = goals.is_empty() && spec.state.values.iter().all(|(k, v)| art.channel(k).is_none_or(|(_, c)| c.neutral == *v));
    Solution { pose: solved.pose, state: spec.state, expanded: spec.expanded, notes, neutral }
}

/// The pose of a call's `pose`, `goals` and limit parameters, solved.
pub(crate) fn solve_params(prep: &Prepared, p: &Params) -> Result<Solution> {
    let art = &prep.articulation;
    let spec = resolve_pose(art, p.json("pose").unwrap_or(&Value::Null), p.flag("lenient"))?;
    let goals = parse_goals(art, p.json("goals"))?;
    Ok(solve(art, &prep.art.geometry.rig, spec, &goals, limit_mode(p)?))
}

// ------------------------------------------------------------------ measuring

/// A support's contact point in a pose.
pub(crate) struct Contact {
    pub effector: String,
    pub girdle: u32,
    pub position: [f32; 3],
    /// Metres above the ground plane `y = 0`.
    pub height_m: f32,
    pub planted: bool,
}

/// Every support's contact point in `pose`.
pub(crate) fn contacts(art: &Articulation, landmarks: &BTreeMap<String, [f32; 3]>) -> Vec<Contact> {
    let tolerance = PLANTED_SHARE * art.reference_length;
    art.supports
        .iter()
        .filter_map(|s| {
            let position = *landmarks.get(&s.effector)?;
            Some(Contact { effector: s.effector.clone(), girdle: s.girdle, position, height_m: position[1], planted: position[1] <= tolerance })
        })
        .collect()
}

/// Signed distance from `(x, z)` to the convex hull of `points` (positive inside); `None` for
/// fewer than three points or a degenerate hull.
fn hull_margin(points: &[[f32; 2]], x: f32, z: f32) -> Option<f32> {
    let mut pts: Vec<[f32; 2]> = points.to_vec();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return None;
    }
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<[f32; 2]> = Vec::new();
    for pass in 0..2 {
        let start = hull.len();
        let iter: Vec<[f32; 2]> = if pass == 0 { pts.clone() } else { pts.iter().rev().copied().collect() };
        for p in iter {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    if hull.len() < 3 {
        return None;
    }
    let mut margin = f32::MAX;
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt().max(1e-9);
        margin = margin.min(cross(a, b, [x, z]) / len);
    }
    Some(margin)
}

/// The centre of mass over the planted supports.
fn com_json(art: &Articulation, landmarks: &BTreeMap<String, [f32; 3]>, contacts: &[Contact]) -> Value {
    let Some(com) = landmarks.get("com") else {
        return Value::Null;
    };
    let planted: Vec<[f32; 2]> = contacts.iter().filter(|c| c.planted).map(|c| [c.position[0], c.position[2]]).collect();
    let margin = hull_margin(&planted, com[0], com[2]);
    json!({ "model": com, "ground": [com[0], com[2]], "planted_supports": planted.len(),
        "inside_support": margin.map(|m| m >= 0.0), "margin_m": margin, "margin_L": margin.map(|m| m / art.reference_length.max(1e-6)) })
}

/// The landmarks a call reports: the names asked for (a landmark id, `bone:<id>`, `@supports` or
/// `@all`), or `com`, `body`, `head` and every support's effector.
pub(crate) fn report_landmarks(
    art: &Articulation,
    rig: &thrum_gen_core::RigData,
    pose: &Pose,
    asked: Option<Vec<String>>,
) -> Result<BTreeMap<String, [f32; 3]>> {
    let all = landmark_positions(art, rig, pose);
    let mut out = BTreeMap::new();
    let defaults = || ["com", "body", "head"].map(String::from).into_iter().chain(art.supports.iter().map(|s| s.effector.clone()));
    let Some(asked) = asked else {
        for n in defaults() {
            if let Some(p) = all.get(&n) {
                out.insert(n, *p);
            }
        }
        return Ok(out);
    };
    for name in asked {
        match name.as_str() {
            "@all" => out.extend(all.iter().map(|(k, v)| (k.clone(), *v))),
            "@supports" => out.extend(art.supports.iter().filter_map(|s| all.get(&s.effector).map(|p| (s.effector.clone(), *p)))),
            n if all.contains_key(n) => {
                out.insert(n.to_string(), all[n]);
            }
            n => match thrum_gen_rig::landmark_position(art, rig, pose, n) {
                Some(p) => {
                    out.insert(n.to_string(), p);
                }
                None => {
                    return Err(OntogenError::new("pose.landmark", format!("this creature has no landmark `{n}`"))
                        .subject(n)
                        .hint(format!("nearest: {}; groups: @supports, @all", nearest(all.keys().cloned(), n, 5).join(", "))))
                }
            },
        }
    }
    Ok(out)
}

/// The pose fields shared by `pose.solve` and `pose.render`.
pub(crate) fn solution_json(prep: &Prepared, sol: &Solution, landmarks: &BTreeMap<String, [f32; 3]>, full: bool) -> Result<Value> {
    let art = &prep.articulation;
    let rig = &prep.art.geometry.rig;
    let everything = landmark_positions(art, rig, &sol.pose);
    let cs = contacts(art, &everything);
    let mut o = Map::new();
    o.insert("creature".into(), super::handlers::summary(&prep.doc));
    o.insert("signature".into(), json!(art.signature));
    o.insert("proportion_key".into(), json!(art.proportion_key));
    o.insert("reference_length_m".into(), json!(art.reference_length));
    o.insert("channels".into(), json!(sol.state.values));
    o.insert("expanded".into(), json!(sol.expanded));
    o.insert("notes".into(), json!(sol.notes));
    o.insert("landmarks".into(), json!(landmarks));
    o.insert(
        "contacts".into(),
        json!(cs
            .iter()
            .map(|c| json!({ "effector": c.effector, "girdle": c.girdle, "position": c.position, "height_m": c.height_m, "planted": c.planted }))
            .collect::<Vec<_>>()),
    );
    o.insert("com".into(), com_json(art, &everything, &cs));
    o.insert("neutral".into(), json!(sol.neutral));
    o.insert("pose_hash".into(), json!(thrum_gen_core::content_hash(&sol.pose)?));
    if full {
        let locals: Vec<Value> = rig
            .bones
            .iter()
            .zip(&sol.pose.locals)
            .map(|(b, t)| json!({ "bone": b.id, "translation": t.translation, "rotation": t.rotation, "scale": t.scale }))
            .collect();
        o.insert("pose".into(), json!({ "locals": locals, "morphs": sol.pose.morphs }));
    }
    Ok(Value::Object(o))
}

/// A handful of measured values for an image's manifest entry.
pub(crate) fn numbers(art: &Articulation, landmarks: &BTreeMap<String, [f32; 3]>) -> Value {
    let cs = contacts(art, landmarks);
    json!({
        "com": landmarks.get("com"),
        "body": landmarks.get("body"),
        "support_heights_m": cs.iter().map(|c| (c.effector.clone(), c.height_m)).collect::<BTreeMap<_, _>>(),
        "planted": cs.iter().filter(|c| c.planted).count(),
    })
}

// ------------------------------------------------------------------ rendering

/// The bounds a pose is framed by: the creature's bounds and every landmark of the poses given.
pub(crate) fn frame_bounds<'a>(art: &Artifacts, poses: impl IntoIterator<Item = &'a BTreeMap<String, [f32; 3]>>) -> Bounds {
    let (mut lo, mut hi) = (art.geometry.graph.bounds_min, art.geometry.graph.bounds_max);
    for landmarks in poses {
        for p in landmarks.values() {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
    }
    lo[1] = lo[1].min(0.0);
    (lo, hi)
}

/// A deformer's surface for one drawn pose: the deformer (whose mesh and rig are uploaded), the control
/// state its correctives are driven by, and what is drawn instead of the runtime surface.
pub(crate) struct DeformDraw<'a> {
    pub deformer: &'a Deformer,
    /// The spec hash, the upload's cache key.
    pub key: &'a str,
    pub state: &'a ControlState,
    /// Draw this surface (the reference surface, or any other) through position overrides.
    pub surface: Option<DeformedSurface>,
    /// One scalar per vertex for the `heat` pass, over `heat`.
    pub scalars: Vec<f32>,
    pub heat: HeatRange,
}

impl<'a> DeformDraw<'a> {
    /// The runtime surface: the edited mesh and rig, correctives driven by `state`.
    pub fn runtime(deformer: &'a Deformer, key: &'a str, state: &'a ControlState) -> DeformDraw<'a> {
        DeformDraw { deformer, key, state, surface: None, scalars: Vec::new(), heat: HeatRange::default() }
    }
}

/// Draw a creature in a pose: skin and bone matrices from `pose`, its morph weights, contact
/// discs under the planted supports (with the `contacts` overlay), placed in the world by
/// `root_model`. `bounds` is the frame the camera fits (default: the creature's bounds, so every
/// tile of a sheet can share one). With `deform` the creature is the deformer's: its mesh (edited
/// weights, corrective morphs) and rig (helper bones) are drawn, the correctives driven by the
/// state, or the surface given to it is drawn as it is.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_posed(
    session: &mut Session,
    art: &Artifacts,
    articulation: &Articulation,
    pose: &Pose,
    root_model: [f32; 16],
    opts: &RenderOptions,
    bounds: Option<Bounds>,
    deform: Option<&DeformDraw>,
) -> Result<TextureImage> {
    let rig = &art.geometry.rig;
    let handle = match deform {
        Some(d) => session.gpu_handle_for(art, opts.clay, Some((d.key, d.deformer.mesh(), d.deformer.rig())))?,
        None => session.gpu_handle(art, opts.clay)?,
    };
    let mut creature = SceneCreature::new(handle);
    match deform {
        Some(d) => {
            let drawn = helper_pose(d.deformer.rig(), pose);
            creature.skin_matrices = skin_matrices(d.deformer.rig(), &drawn);
            creature.bone_world_matrices = world_matrices(d.deformer.rig(), &drawn);
            creature.morphs = pose.morphs.clone();
            creature.morphs.extend(d.deformer.corrective_weights(pose, d.state));
            if let Some(surface) = &d.surface {
                creature.override_positions = surface.positions.clone();
                creature.override_normals = surface.normals.clone();
            }
            creature.vertex_scalars = d.scalars.clone();
        }
        None => {
            creature.skin_matrices = skin_matrices(rig, pose);
            creature.bone_world_matrices = world_matrices(rig, pose);
            creature.morphs = pose.morphs.clone();
        }
    }
    creature.model = root_model;
    if opts.overlays.contacts {
        let landmarks = landmark_positions(articulation, rig, pose);
        creature.contact_points = contacts(articulation, &landmarks).into_iter().filter(|c| c.planted).map(|c| c.position).collect();
    }
    let (lo, hi) = bounds.unwrap_or((art.geometry.graph.bounds_min, art.geometry.graph.bounds_max));
    let (dx, dy, dz) = (root_model[12], root_model[13], root_model[14]);
    let frame = ([lo[0] + dx, lo[1].min(0.0) + dy, lo[2] + dz], [hi[0] + dx, hi[1] + dy, hi[2] + dz]);
    let scene = SceneRequest {
        creatures: vec![creature],
        camera: opts.camera,
        width: opts.width,
        height: opts.height,
        pass: opts.pass,
        lighting: opts.lighting,
        background: opts.background,
        overlays: opts.overlays,
        frame_bounds: Some(frame),
        style: Some(style_from_art(&art.geometry.graph.art)),
        fur: opts.fur && !opts.clay,
        heat: deform.map_or_else(HeatRange::default, |d| d.heat),
    };
    session.renderer()?.render(&scene)
}

fn overlay_names(o: &Overlays) -> Vec<&'static str> {
    [
        ("ground", o.ground),
        ("grid", o.grid),
        ("shadows", o.shadows),
        ("wireframe", o.wireframe),
        ("skeleton", o.skeleton),
        ("joint_axes", o.joint_axes),
        ("normals", o.normals),
        ("contacts", o.contacts),
    ]
    .into_iter()
    .filter_map(|(n, on)| on.then_some(n))
    .collect()
}

/// One entry of an evidence manifest (`images`): the image id is `img-` and eight hex digits of
/// the PNG hash, so the same pixels have the same id.
pub(crate) fn manifest_image(path: &str, png_hash: &ContentHash, camera: Value, pass: &str, overlays: &Overlays, numbers: Value) -> Value {
    json!({ "id": format!("img-{}", png_hash.short(8)), "path": path, "png_hash": png_hash, "camera": camera, "pass": pass,
        "overlays": overlay_names(overlays), "numbers": numbers })
}

/// The camera of an options struct as JSON.
pub(crate) fn camera_json(camera: &CameraSpec) -> Value {
    serde_json::to_value(camera).unwrap_or(Value::Null)
}

/// Round every fractional number of a result to a micrometre or a millionth, so a value that was
/// an `f32` does not print as its `f64` expansion (`0.6` rather than `0.6000000238418579`).
pub(crate) fn tidy(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.abs() < 1e30 => json!((f * 1e6).round() / 1e6 + 0.0),
            _ => Value::Number(n),
        },
        Value::Array(a) => Value::Array(a.into_iter().map(tidy).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, tidy(v))).collect()),
        other => other,
    }
}
