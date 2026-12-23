//! Tool families: scene and creature inspection, modification, revisions.
use crate::session::{NoParams, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thrum_core::def::{param_specs, CreatureDef, PartDef, TRAIT_NAMES};
use thrum_core::Vec3;
use thrum_sim::{summarize, ApplyError, ApplyReport};

#[derive(Deserialize, JsonSchema)]
struct CreatureRef {
    /// Creature id. Optional when exactly one creature is loaded.
    creature: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ParamsQuery {
    creature: Option<String>,
    /// Only parameters whose path starts with this prefix, e.g. `ear.` or `personality.`.
    prefix: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct HistoryQuery {
    creature: Option<String>,
    /// Return this many of the most recent per-tick samples (default 0: summary only).
    last: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct Create {
    /// Path to a creature definition JSON file (relative to the repository root).
    path: Option<String>,
    /// Or an inline creature definition object.
    def: Option<Value>,
    /// World position [x, y, z]; y is snapped to the ground.
    pos: Option<[f32; 3]>,
    /// Heading in radians; 0 faces +Z.
    yaw: Option<f32>,
    /// Watch the file and hot-reload it when it changes (default true for `path`).
    watch: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct SetParam {
    creature: Option<String>,
    /// Parameter path: `<part>.<param>`, `personality.<trait>`, `motor.<param>` or `perception.<param>`.
    path: String,
    value: f32,
}

#[derive(Deserialize, JsonSchema)]
struct SetParams {
    creature: Option<String>,
    /// Several parameters applied atomically as one revision.
    values: BTreeMap<String, f32>,
    message: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ModifyPart {
    creature: Option<String>,
    /// `add`, `update` or `remove`.
    op: String,
    /// For add / update: a part definition `{id, kind, parent, mirror, params, material}`.
    part: Option<Value>,
    /// For remove: the part id. Parts attached to it are removed too.
    id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct SetDefinition {
    creature: Option<String>,
    /// A complete creature definition, or use `section` + `value` to replace one section.
    def: Option<Value>,
    /// One of `morphology`, `materials`, `personality`, `perception`, `behavior`, `motor`.
    section: Option<String>,
    value: Option<Value>,
    message: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct SetMaterial {
    creature: Option<String>,
    /// Surface material to change (default `body`).
    surface: Option<String>,
    /// sRGB colour [r, g, b] in 0..1.
    color: Option<[f32; 3]>,
    roughness: Option<f32>,
    /// Eye colours, any of `sclera`, `iris`, `pupil` as sRGB triples.
    eye: Option<BTreeMap<String, [f32; 3]>>,
    nose_color: Option<[f32; 3]>,
    /// A paint layer object to add or replace by id.
    layer: Option<Value>,
    /// Id of a paint layer to remove.
    remove_layer: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct SavePath {
    creature: Option<String>,
    /// Destination file. Defaults to the file the creature was loaded from.
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Checkout {
    creature: Option<String>,
    /// Revision id (or a unique prefix of at least 6 characters) or sequence number.
    revision: String,
}

#[derive(Deserialize, JsonSchema)]
struct RevisionDiff {
    creature: Option<String>,
    /// Revision id / sequence number; defaults to the parent of `b`.
    a: Option<String>,
    /// Revision id / sequence number; defaults to the head.
    b: Option<String>,
}

fn apply_err(s: &mut Session, source: &str, e: ApplyError) -> ToolError {
    s.fail_validation(source, e.errors.clone());
    ToolError::failed(format!("edit rejected; the previous revision keeps running: {}", e.errors.join("; ")))
        .with(json!({"errors": e.errors, "issues": e.issues}))
}

fn applied(r: ApplyReport) -> ToolResult {
    Ok(serde_json::to_value(r).unwrap_or(Value::Null))
}

fn apply(s: &mut Session, id: &str, def: CreatureDef, message: &str, paths: Vec<String>) -> ToolResult {
    match s.world.apply_def(id, def, message, "tool", paths) {
        Ok(r) => applied(r),
        Err(e) => Err(apply_err(s, message, e)),
    }
}

/// Flatten every numeric leaf of two definitions into path -> (a, b) where they differ.
fn diff_values(prefix: &str, a: &Value, b: &Value, out: &mut Vec<Value>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                let p = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                diff_values(&p, x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null), out);
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                diff_values(&format!("{prefix}[{i}]"), u, v, out);
            }
        }
        _ if a != b => out.push(json!({"path": prefix, "from": a, "to": b})),
        _ => {}
    }
}

/// Refusal for structure edits (parts, rebuild, rig regeneration) on a generated creature. The
/// alternative names the tool that changes its shape.
fn generated_refusal(tool: &str) -> ToolError {
    ToolError::invalid(format!(
        "`{tool}` is not available for a generated creature: its anatomy, surface and rig come from its generator. \
         Change its shape with creature.set_param on `gen.genome.<trait>` (see creature.params), its material with `gen.material.<name>`, \
         or replace its generator with creature.set_definition / creature.create"
    ))
}

/// The `generator` section of `creature.inspect`: null for part-based creatures.
fn generator_section(c: &thrum_sim::Creature) -> Value {
    let Some(g) = c.def.generator.as_ref() else { return Value::Null };
    let textures = c.assets.textures.as_ref().map(|t| {
        json!({
            "base_color": [t.base_color.width, t.base_color.height],
            "metallic_roughness": [t.metallic_roughness.width, t.metallic_roughness.height],
            "normal": [t.normal.width, t.normal.height],
            "fur": [t.fur.width, t.fur.height],
        })
    });
    json!({
        "species": g.species,
        "seed": g.seed,
        "quality": g.quality,
        "texture_size": g.texture_size,
        "art": g.art,
        "profile": g.profile,
        "document": g.document,
        "overrides": g.overrides,
        "diagnostics": {"count": c.assets.gen_diagnostics.len(), "items": serde_json::to_value(&c.assets.gen_diagnostics).unwrap_or(Value::Null)},
        "textures": textures,
        "face": c.assets.face.as_ref().map(|f| serde_json::to_value(f).unwrap_or(Value::Null)),
    })
}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!("scene.describe", "inspect", "Summary of the whole session: tick, environment, objects, creatures, camera, lighting.", NoParams, |s, _| {
            Ok(json!({
                "tick": s.world.tick, "time": s.world.time(), "running": s.running, "recording": s.world.is_recording(),
                "environment": s.world.env, "objects": s.world.objects,
                "creatures": s.world.creatures.iter().map(|c| json!({"id": c.id, "name": c.def.name, "pos": c.feedback.pos, "yaw": c.feedback.yaw, "intent": c.intent.intent_id, "revision": c.revisions.head().id})).collect::<Vec<_>>(),
                "camera": s.camera, "lighting": s.lighting.name, "mode": s.mode, "overlays": s.overlays,
            }))
        }),
        tool!("creature.list", "inspect", "List loaded creatures.", NoParams, |s, _| {
            Ok(json!(s
                .world
                .creatures
                .iter()
                .map(|c| json!({
                    "id": c.id, "name": c.def.name, "description": c.def.description, "revision": c.revisions.head().id,
                    "parts": c.def.morphology.parts.len(), "bones": c.assets.skeleton.bones.len(), "vertices": c.assets.mesh.vertices.len(),
                    "legs": c.motor.rig.legs.len(), "source": s.sources.get(&c.id),
                }))
                .collect::<Vec<_>>()))
        }),
        tool!(
            "creature.inspect",
            "inspect",
            "Anatomical structure of a creature: placed parts, mesh statistics, bounds, constraint issues.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let (lo, hi) = s.creature_bounds(&id)?;
                let c = s.creature(&id)?;
                let bp = &c.assets.blueprint;
                Ok(json!({
                    "id": c.id, "name": c.def.name, "description": c.def.description, "seed": c.def.seed,
                    "revision": c.revisions.head().id, "revision_seq": c.revisions.head().seq,
                    "parts": bp.parts.iter().map(|p| json!({"name": p.name, "definition": p.def_id, "kind": p.kind, "side": p.side, "parent": p.parent.map(|i| bp.parts[i as usize].name.clone()), "material": p.material, "center": p.frame.t, "half_extents": p.radii, "scale": p.scale, "bone": bp.bones[p.bone as usize].name})).collect::<Vec<_>>(),
                    "primitives": bp.prims.len(), "mesh": c.assets.stats, "bounds": {"min": lo, "max": hi, "size": hi - lo},
                    "issues": bp.issues, "geometry_source": if c.override_source.is_some() { "imported" } else { "procedural" }, "override": c.override_source,
                    "body_plan": {"legs": c.motor.rig.legs.len(), "arms": c.motor.rig.arms.len(), "ears": c.motor.rig.ears.len(), "tail_bones": c.motor.rig.tail.len(), "eyes": c.motor.rig.eyes.len(), "leg_length": c.motor.rig.leg_length},
                    "generator": generator_section(c),
                }))
            }
        ),
        tool!(
            "creature.params",
            "inspect",
            "Every addressable parameter with value, bounds, default and description: morphology (or, for a generated creature, `gen.genome.*` shape traits and `gen.material.*` material parameters), personality, motor, perception.",
            ParamsQuery,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
                let infos = c.param_infos().map_err(|e| ToolError::failed(e.errors.join("; ")))?;
                let mut out: Vec<Value> = infos
                    .into_iter()
                    .map(|i| {
                        let group = match i.path.strip_prefix("gen.") {
                            Some(rest) if rest.starts_with("genome.") => "generator.genome",
                            Some(rest) if rest.starts_with("material.") => "generator.material",
                            Some(_) => "generator",
                            None => "morphology",
                        };
                        json!({"path": i.path, "value": i.value, "min": i.min, "max": i.max, "default": i.default, "explicit": i.explicit, "doc": i.doc, "group": group})
                    })
                    .collect();
                for t in TRAIT_NAMES {
                    out.push(json!({"path": format!("personality.{t}"), "value": c.def.personality.get(t), "min": 0.0, "max": 1.0, "group": "personality"}));
                }
                for spec in thrum_motor::SPECS {
                    out.push(json!({"path": format!("motor.{}", spec.name), "value": c.motor.params().get(spec.name), "min": spec.min, "max": spec.max, "default": spec.default, "explicit": c.def.motor.params.contains_key(spec.name), "doc": spec.doc, "group": "motor"}));
                }
                let pc = &c.def.perception;
                for (n, v) in [
                    ("fov_deg", pc.fov_deg),
                    ("view_range", pc.view_range),
                    ("hearing_range", pc.hearing_range),
                    ("near_sense", pc.near_sense),
                    ("memory_span", pc.memory_span),
                ] {
                    out.push(json!({"path": format!("perception.{n}"), "value": v, "group": "perception"}));
                }
                if let Some(prefix) = p.prefix {
                    out.retain(|v| v["path"].as_str().map(|x| x.starts_with(&prefix)).unwrap_or(false));
                }
                Ok(json!(out))
            }
        ),
        tool!(
            "creature.skeleton",
            "inspect",
            "Skeletal hierarchy: bones with parents, roles, lengths and joint limits; chains; eyes; attachments; proxies.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let c = s.creature(&id)?;
                let sk = &c.assets.skeleton;
                Ok(json!({
                    "bones": sk.bones.iter().enumerate().map(|(i, b)| json!({"index": i, "name": b.name, "parent": b.parent.map(|p| sk.bones[p as usize].name.clone()), "role": b.role, "side": b.side, "length": b.length, "limit_deg": {"swing": b.limit.swing.to_degrees(), "twist": b.limit.twist.to_degrees()}, "part": b.part, "rest_position": sk.rest_world[i].t})).collect::<Vec<_>>(),
                    "chains": sk.chains, "eyes": sk.eyes, "attachments": sk.attachments, "proxies": sk.proxies.len(),
                    "integrity": thrum_rig::check_binding(sk, &c.assets.mesh).err(),
                }))
            }
        ),
        tool!("creature.materials", "inspect", "Surface materials, paint layers, eye and nose colours, decals.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            Ok(serde_json::to_value(&s.creature(&id)?.def.materials).unwrap_or(Value::Null))
        }),
        tool!(
            "creature.constraints",
            "inspect",
            "Active anatomical constraints: current issues, and the bounds each part kind enforces.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let c = s.creature(&id)?;
                let kinds: std::collections::BTreeSet<_> = c.def.morphology.parts.iter().map(|p| p.kind).collect();
                Ok(json!({
                    "issues": c.assets.blueprint.issues,
                    "rules": [
                        "every parameter is clamped to its [min, max]; out-of-range edits are rejected",
                        "leg.unreachable (error): a leg must be able to reach the ground from its attachment",
                        "leg.overbent (warning): a leg folded below 45% of its length at rest",
                        "part.too_thin (error): limbs, tails and ears must be thicker than about 1.3 mesh cells",
                        "eye.too_large (error): an eye may not exceed 75% of the skull radius; eye.large / eye.overlap warn",
                        "balance.com_outside_support (warning): the centre of mass should lie over the feet",
                        "attachment rules: legs, arms, tails and necks attach to the torso; heads to a neck or torso; muzzles, eyes, ears and horns to a head; jaws to a muzzle",
                    ],
                    "bounds": kinds.into_iter().map(|k| json!({"kind": k, "params": param_specs(k)})).collect::<Vec<_>>(),
                    "generated": c.def.generator.is_some(),
                    "generator_diagnostics": c.assets.gen_diagnostics,
                    "note": if c.def.generator.is_some() { "generated creature: the part rules above do not apply; its generator reports its own diagnostics, and its bounds are the gen.* parameters from creature.params" } else { "" },
                }))
            }
        ),
        tool!(
            "creature.state",
            "inspect",
            "Live internal state: personality, mind state with percepts and appraisals, graph values, current intent, body feedback, motor diagnostics.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let c = s.creature(&id)?;
                Ok(
                    json!({"tick": s.world.tick, "personality": c.def.personality, "mind": c.mind.explain(), "intent": c.intent, "body": c.feedback, "motor": c.frame.diag}),
                )
            }
        ),
        tool!(
            "creature.history",
            "inspect",
            "Behaviour history since the creature was added: intent timeline, time per intent, distances, fear.",
            HistoryQuery,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let i = s.world.creatures.iter().position(|c| c.id == id).unwrap_or(0);
                let h = &s.world.history[i];
                let tail: Vec<_> = h.iter().rev().take(p.last.unwrap_or(0).min(2000)).rev().collect();
                Ok(json!({"summary": summarize(h), "samples": tail}))
            }
        ),
        tool!("creature.definition", "inspect", "The complete live creature definition.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            Ok(serde_json::to_value(&s.creature(&id)?.def).unwrap_or(Value::Null))
        }),
        tool!(
            "creature.create",
            "modify",
            "Create a creature from a definition file or inline definition (or apply it as a new revision if the id already exists).",
            Create,
            |s, p| {
                match (p.path, p.def) {
                    (Some(path), _) => {
                        let full = s.in_path(&path);
                        let existed: Vec<String> = s.world.creatures.iter().map(|c| c.id.clone()).collect();
                        let r = s.load_creature_file(&full, "tool")?;
                        let id = r["creature"].as_str().unwrap_or_default().to_string();
                        if !existed.contains(&id) {
                            if let (Some(pos), Some(c)) = (p.pos, s.world.creature_mut(&id)) {
                                let def = c.def.clone();
                                let yaw = p.yaw.unwrap_or(0.0);
                                s.world.remove_creature(&id);
                                s.world.add_creature(def, Vec3::from(pos), yaw).map_err(|e| ToolError::failed(e.to_string()))?;
                            }
                        }
                        if p.watch.unwrap_or(true) {
                            s.watch(&full, "creature")?;
                        }
                        Ok(r)
                    }
                    (None, Some(def)) => {
                        let def: CreatureDef = serde_json::from_value(def).map_err(|e| ToolError::invalid(format!("def: {e}")))?;
                        let id = def.id.clone();
                        if s.world.creature(&id).is_some() {
                            return apply(s, &id, def, "inline definition", vec![]);
                        }
                        match s.world.add_creature(def, Vec3::from(p.pos.unwrap_or([0.0; 3])), p.yaw.unwrap_or(0.0)) {
                            Ok(c) => Ok(json!({"creature": id, "created": true, "revision": c.revisions.head().id, "warnings": c.assets.blueprint.issues})),
                            Err(e) => Err(apply_err(s, "creature.create", e)),
                        }
                    }
                    _ => Err(ToolError::invalid("pass `path` or `def`")),
                }
            }
        ),
        tool!("creature.remove", "modify", "Remove a creature from the world.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            Ok(json!({"removed": s.world.remove_creature(&id)}))
        }),
        tool!(
            "creature.set_param",
            "modify",
            "Set one bounded parameter (morphology, personality, motor, perception, or a generated creature's `gen.genome.*` / `gen.material.*`). Rebuilds only what depends on it.",
            SetParam,
            |s, p| {
                let id = s.pick(&p.creature)?;
                match s.world.set_param(&id, &p.path, p.value, "tool") {
                    Ok(r) => applied(r),
                    Err(e) => Err(apply_err(s, &format!("creature.set_param {}", p.path), e)),
                }
            }
        ),
        tool!(
            "creature.set_params",
            "modify",
            "Set several parameters atomically as one revision; all are validated before any becomes live.",
            SetParams,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let mut def = s.creature(&id)?.def.clone();
                for (path, value) in &p.values {
                    if path.starts_with("gen.") {
                        return Err(ToolError::invalid(format!(
                            "`{path}`: generator parameters are validated against the generator one at a time; call creature.set_param for each `gen.*` path"
                        )));
                    }
                    if let Some(name) = path.strip_prefix("motor.") {
                        def.motor.params.insert(name.to_string(), *value);
                    } else {
                        def.set_param(path, *value).map_err(|e| ToolError::invalid(e.to_string()))?;
                    }
                }
                let msg = p.message.unwrap_or_else(|| format!("set {} parameters", p.values.len()));
                apply(s, &id, def, &msg, p.values.keys().cloned().collect())
            }
        ),
        tool!("creature.modify_part", "modify", "Add, update or remove an anatomical part (structure edit).", ModifyPart, |s, p| {
            let id = s.pick(&p.creature)?;
            if s.creature(&id)?.def.generator.is_some() {
                return Err(generated_refusal("creature.modify_part"));
            }
            let mut def = s.creature(&id)?.def.clone();
            let label;
            match p.op.as_str() {
                "add" | "update" => {
                    let part: PartDef = serde_json::from_value(p.part.ok_or_else(|| ToolError::invalid("`part` is required"))?)
                        .map_err(|e| ToolError::invalid(format!("part: {e}")))?;
                    label = format!("{} part {}", p.op, part.id);
                    match def.morphology.parts.iter_mut().find(|x| x.id == part.id) {
                        Some(existing) if p.op == "update" => *existing = part,
                        Some(_) => return Err(ToolError::invalid(format!("part `{}` already exists; use op `update`", part.id))),
                        None if p.op == "add" => def.morphology.parts.push(part),
                        None => return Err(ToolError::invalid(format!("part `{}` does not exist; use op `add`", part.id))),
                    }
                }
                "remove" => {
                    let target = p.id.ok_or_else(|| ToolError::invalid("`id` is required"))?;
                    label = format!("remove part {target}");
                    let mut doomed = vec![target];
                    loop {
                        let more: Vec<String> = def
                            .morphology
                            .parts
                            .iter()
                            .filter(|x| x.parent.as_ref().map(|pp| doomed.contains(pp)).unwrap_or(false) && !doomed.contains(&x.id))
                            .map(|x| x.id.clone())
                            .collect();
                        if more.is_empty() {
                            break;
                        }
                        doomed.extend(more);
                    }
                    def.morphology.parts.retain(|x| !doomed.contains(&x.id));
                    def.materials.layers.iter_mut().for_each(|l| l.parts.retain(|x| !doomed.contains(x)));
                    def.materials.decals.retain(|d| !doomed.iter().any(|x| d.anchor == *x || d.anchor.starts_with(&format!("{x}."))));
                }
                other => return Err(ToolError::invalid(format!("unknown op `{other}`; use add, update or remove"))),
            }
            apply(s, &id, def, &label, vec![])
        }),
        tool!(
            "creature.set_definition",
            "modify",
            "Replace the whole definition or one section (morphology, materials, personality, perception, behavior, motor). Validated before it becomes live.",
            SetDefinition,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let def = match (p.def, p.section, p.value) {
                    (Some(d), _, _) => serde_json::from_value::<CreatureDef>(d).map_err(|e| ToolError::invalid(format!("def: {e}")))?,
                    (None, Some(section), Some(value)) => {
                        let mut v = serde_json::to_value(&s.creature(&id)?.def).map_err(|e| ToolError::failed(e.to_string()))?;
                        if !["morphology", "materials", "personality", "perception", "behavior", "motor"].contains(&section.as_str()) {
                            return Err(ToolError::invalid(format!("unknown section `{section}`")));
                        }
                        v[section.as_str()] = value;
                        match serde_json::from_value::<CreatureDef>(v) {
                            Ok(d) => d,
                            Err(e) => {
                                s.fail_validation(&format!("creature.set_definition {section}"), vec![e.to_string()]);
                                return Err(ToolError::invalid(format!("{section}: {e}")));
                            }
                        }
                    }
                    _ => return Err(ToolError::invalid("pass `def`, or `section` and `value`")),
                };
                apply(s, &id, def, &p.message.unwrap_or_else(|| "set definition".into()), vec![])
            }
        ),
        tool!(
            "creature.set_material",
            "modify",
            "Change colours, roughness, eye colours or paint layers. Repaints without rebuilding geometry or rig.",
            SetMaterial,
            |s, p| {
                let id = s.pick(&p.creature)?;
                let mut def = s.creature(&id)?.def.clone();
                let surface = p.surface.unwrap_or_else(|| "body".into());
                if p.color.is_some() || p.roughness.is_some() {
                    let m =
                        def.materials.surfaces.entry(surface.clone()).or_insert(thrum_core::def::SurfaceMaterial { color: [0.8, 0.8, 0.8], roughness: 0.75 });
                    if let Some(c) = p.color {
                        m.color = c;
                    }
                    if let Some(r) = p.roughness {
                        m.roughness = r.clamp(0.02, 1.0);
                    }
                }
                if let Some(eye) = p.eye {
                    for (k, v) in eye {
                        match k.as_str() {
                            "sclera" => def.materials.eye.sclera = v,
                            "iris" => def.materials.eye.iris = v,
                            "pupil" => def.materials.eye.pupil = v,
                            other => return Err(ToolError::invalid(format!("unknown eye colour `{other}`"))),
                        }
                    }
                }
                if let Some(n) = p.nose_color {
                    def.materials.nose_color = n;
                }
                if let Some(layer) = p.layer {
                    let layer: thrum_core::def::PaintLayer = serde_json::from_value(layer).map_err(|e| ToolError::invalid(format!("layer: {e}")))?;
                    match def.materials.layers.iter_mut().find(|l| l.id == layer.id) {
                        Some(l) => *l = layer,
                        None => def.materials.layers.push(layer),
                    }
                }
                if let Some(rm) = p.remove_layer {
                    def.materials.layers.retain(|l| l.id != rm);
                }
                apply(s, &id, def, "material edit", vec![format!("materials.{surface}")])
            }
        ),
        tool!(
            "creature.rebuild",
            "modify",
            "Force a full rebuild of geometry, rig, weights and paint from the live definition (also clears any imported override).",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                if s.creature(&id)?.def.generator.is_some() {
                    return Err(generated_refusal("creature.rebuild"));
                }
                let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
                match c.rebuild_all() {
                    Ok(t) => Ok(json!({"rebuilt": t, "stats": c.assets.stats, "issues": c.assets.blueprint.issues})),
                    Err(e) => Err(apply_err(s, "creature.rebuild", e)),
                }
            }
        ),
        tool!(
            "creature.regenerate_rig",
            "modify",
            "Regenerate skeleton, skin weights and the motor rig from the current anatomy and report rig integrity.",
            CreatureRef,
            |s, p| {
                let id = s.pick(&p.creature)?;
                if s.creature(&id)?.def.generator.is_some() {
                    return Err(generated_refusal("creature.regenerate_rig"));
                }
                let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
                match c.regenerate_rig() {
                    Ok(t) => Ok(json!({"rebuilt": t, "bones": c.assets.skeleton.bones.len(), "chains": c.assets.skeleton.chains.len(), "integrity": "ok"})),
                    Err(e) => Err(apply_err(s, "creature.regenerate_rig", e)),
                }
            }
        ),
        tool!("creature.save", "modify", "Write the live definition to a JSON file.", SavePath, |s, p| {
            let id = s.pick(&p.creature)?;
            let path = match p.path {
                Some(p) => s.in_path(&p),
                None => s.sources.get(&id).cloned().ok_or_else(|| ToolError::invalid("the creature was not loaded from a file; pass `path`"))?,
            };
            let c = s.creature(&id)?;
            let text = serde_json::to_string_pretty(&c.def).map_err(|e| ToolError::failed(e.to_string()))?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| ToolError::failed(e.to_string()))?;
            }
            std::fs::write(&path, text).map_err(|e| ToolError::failed(format!("cannot write {}: {e}", path.display())))?;
            let rev_path = path.with_extension("revisions.json");
            let _ = c.revisions.save(&rev_path);
            Ok(json!({"path": path, "revision": c.revisions.head().id, "revisions_file": rev_path}))
        }),
        tool!("revision.list", "modify", "Revision history of a creature (oldest first) with the head marked.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.creature(&id)?;
            Ok(json!({"history": c.revisions.history(), "can_undo": c.revisions.can_undo(), "can_redo": c.revisions.can_redo()}))
        }),
        tool!("revision.undo", "modify", "Step back to the previous revision.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
            c.undo().map(|r| serde_json::to_value(r).unwrap_or(Value::Null)).ok_or_else(|| ToolError::failed("nothing to undo"))
        }),
        tool!("revision.redo", "modify", "Step forward again after an undo.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
            c.redo().map(|r| serde_json::to_value(r).unwrap_or(Value::Null)).ok_or_else(|| ToolError::failed("nothing to redo"))
        }),
        tool!("revision.checkout", "modify", "Make any revision in the history live.", Checkout, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.world.creature_mut(&id).ok_or_else(|| ToolError::invalid("unknown creature"))?;
            c.checkout(&p.revision).map(|r| serde_json::to_value(r).unwrap_or(Value::Null)).map_err(ToolError::invalid)
        }),
        tool!("revision.rejected", "modify", "Failed edit candidates kept for inspection, with their validation errors.", CreatureRef, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.creature(&id)?;
            Ok(json!(c
                .revisions
                .rejected()
                .map(|r| json!({"seq": r.seq, "message": r.message, "author": r.author, "errors": r.errors, "candidate": r.candidate}))
                .collect::<Vec<_>>()))
        }),
        tool!("revision.diff", "modify", "Field-level differences between two revisions of a creature definition.", RevisionDiff, |s, p| {
            let id = s.pick(&p.creature)?;
            let c = s.creature(&id)?;
            let b = match &p.b {
                Some(b) => c.revisions.get(b).ok_or_else(|| ToolError::invalid(format!("unknown revision `{b}`")))?,
                None => c.revisions.head(),
            };
            let a = match (&p.a, &b.parent) {
                (Some(a), _) => c.revisions.get(a).ok_or_else(|| ToolError::invalid(format!("unknown revision `{a}`")))?,
                (None, Some(parent)) => c.revisions.get(parent).ok_or_else(|| ToolError::failed("parent revision missing"))?,
                (None, None) => b,
            };
            let mut out = Vec::new();
            diff_values("", &serde_json::to_value(&a.value).unwrap_or(Value::Null), &serde_json::to_value(&b.value).unwrap_or(Value::Null), &mut out);
            Ok(json!({"a": a.id, "b": b.id, "changes": out}))
        }),
    ]
}
