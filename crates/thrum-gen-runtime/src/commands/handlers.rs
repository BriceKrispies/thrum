//! Canonical commands: generation, inspection, development, replay, branching,
//! comparison and explanation. None of these needs a GPU.

use super::{art_param, def, opt, req, with_call_art, CommandSpec, Params, Ty};
use crate::creature::{self, EventInput};
use crate::session::Session;
use crate::synth::{SynthOptions, Synthesizer};
use serde_json::{json, Value};
use std::path::Path;
use thrum_gen_core::{AnimationRequest, CreatureDocument, EventKind, MeshQuality, OntogenError, Result};
use thrum_gen_development as dev;

pub const QUALITIES: &[&str] = &["low", "medium", "high"];

pub fn creature_param() -> super::ParamSpec {
    req("creature", Ty::Path, "Creature to operate on: a creature .json file, or a `mem:`/`live:` handle held by the session (see `session list`).")
}
pub fn out_param() -> super::ParamSpec {
    opt("out", Ty::Path, "Where to store the resulting creature. A file path: the file is written first, then an immutable snapshot is kept in memory. `mem:<name>` or `live:<name>`: stored in session memory under exactly that handle, replacing what was there. Omit to keep only the snapshot `mem:<creature id>@<state hash prefix>`. The result always carries its `handle`.")
}

pub fn quality(p: &Params) -> MeshQuality {
    p.str("quality").and_then(MeshQuality::parse).unwrap_or(MeshQuality::Medium)
}

/// Compact identity/state summary used in most results.
pub fn summary(doc: &CreatureDocument) -> Value {
    json!({
        "creature_id": doc.creature_id,
        "species": { "id": doc.species.id, "revision": doc.species.revision, "hash": doc.species.content_hash },
        "seed": doc.seed,
        "generator": doc.generator.version,
        "tick": doc.development.tick,
        "stage": doc.development.stage,
        "growth": doc.development.growth,
        "elder": doc.development.elder,
        "state_hash": doc.hashes.state,
        "event_count": doc.events.count,
        "nodes": doc.morphology.nodes.len(),
        "bones": doc.rig.bones.len(),
        "height_m": doc.morphology.height,
        "length_m": doc.morphology.length,
        "features": doc.features.active,
        "palette": doc.material.palette,
        "pattern": doc.material.pattern.kind,
        "topology_hash": doc.morphology.topology_hash,
        "branched_from": doc.provenance.branched_from,
        "parents": creature::breeding_of(doc).ok().flatten().map(|b| b.parents.iter().map(|p| p.creature_id.clone()).collect::<Vec<_>>()),
    })
}

pub(crate) fn stored(session: &mut Session, doc: &CreatureDocument, p: &Params, mut result: Value) -> Result<Value> {
    let (handle, out) = session.store_creature(doc, p.str("out"))?;
    if let Some(obj) = result.as_object_mut() {
        obj.insert("handle".into(), json!(handle));
        obj.insert("out".into(), json!(out));
        obj.insert("creature".into(), summary(doc));
    }
    Ok(result)
}

fn generate(session: &mut Session, p: &Params) -> Result<Value> {
    let (species, source) = session.load_species(p.need("species")?)?;
    let seed = p.u64("seed").unwrap_or(0);
    let doc = creature::generate(&species, seed, &session.created_by())?;
    stored(session, &doc, p, json!({ "species_source": source, "traits": doc.genome.traits }))
}

fn inspect(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let species = doc.inline_species()?;
    let section = p.str("section").unwrap_or("all");
    let want = |name: &str| section == "all" || section == name;
    let mut out = serde_json::Map::new();
    out.insert("creature".into(), summary(&doc));
    if want("traits") {
        let traits: Vec<Value> = doc
            .genome
            .traits
            .iter()
            .map(|(id, v)| {
                let d = species.traits.get(id);
                json!({ "id": id, "value": v, "min": d.map(|d| d.min), "max": d.map(|d| d.max),
                        "category": d.map(|d| d.category.clone()), "description": d.map(|d| d.description.clone()) })
            })
            .collect();
        out.insert("traits".into(), json!(traits));
    }
    if want("phenotype") {
        let params: Vec<Value> = species
            .phenotype
            .iter()
            .map(|d| json!({ "id": d.id, "value": doc.morphology.params.get(&d.id), "min": d.min, "max": d.max, "unit": d.unit, "expr": d.expr, "description": d.description }))
            .collect();
        out.insert("phenotype".into(), json!(params));
    }
    if want("development") {
        let d = &doc.development;
        out.insert(
            "development".into(),
            json!({ "tick": d.tick, "stage": d.stage, "maturation": d.maturation, "growth": d.growth, "elder": d.elder,
                "nutrition": d.nutrition, "nourishment": d.nourishment,
                "temporary": { "exposure": d.exposure, "nutrition_hold": d.nutrition_hold },
                "persistent": { "adaptations": d.adaptations, "conditioning": d.conditioning },
                "permanent": { "features": d.features, "injuries": d.injuries, "anchors": d.anchors, "removed": d.removed, "truncated": d.truncated },
                "ledger_entries": d.ledger.len() }),
        );
    }
    if want("anatomy") {
        out.insert("anatomy".into(), json!({ "nodes": doc.morphology.nodes, "topology_hash": doc.morphology.topology_hash }));
    }
    if want("rig") {
        out.insert("rig".into(), serde_json::to_value(&doc.rig)?);
    }
    if want("material") {
        out.insert("material".into(), serde_json::to_value(&doc.material)?);
    }
    if want("animation") {
        out.insert("animation".into(), serde_json::to_value(&doc.animation)?);
    }
    if want("events") {
        out.insert("events".into(), json!({ "count": doc.events.count, "hash": doc.events.hash, "log": doc.inline_events()? }));
    }
    if want("provenance") {
        out.insert("provenance".into(), serde_json::to_value(&doc.provenance)?);
        out.insert("hashes".into(), serde_json::to_value(&doc.hashes)?);
        out.insert("generator".into(), serde_json::to_value(&doc.generator)?);
        out.insert("assets".into(), serde_json::to_value(&doc.assets)?);
    }
    if out.len() == 1 && section != "summary" {
        return Err(OntogenError::new("command.invalid_param", format!("unknown section `{section}`")).subject("section"));
    }
    Ok(Value::Object(out))
}

fn apply_inputs(session: &mut Session, p: &Params, inputs: Vec<EventInput>) -> Result<Value> {
    let mut doc = session.load_creature(p.need("creature")?)?;
    let origin = session.origin.clone();
    let report = creature::apply_events(&mut doc, inputs, p.flag("allow_reorder"), &origin)?;
    stored(session, &doc, p, json!({ "report": report }))
}

fn advance(session: &mut Session, p: &Params) -> Result<Value> {
    let ticks = p.u64("ticks").unwrap_or(1);
    let input = EventInput { schema: None, id: None, creature_id: None, tick: None, seq: None, kind: EventKind::TimeAdvance { ticks }, source: None };
    apply_inputs(session, p, vec![input])
}

fn event_apply(session: &mut Session, p: &Params) -> Result<Value> {
    let mut inputs = Vec::new();
    if let Some(path) = p.str("input") {
        inputs.extend(crate::reload::read_event_inputs(Path::new(path))?);
    }
    if let Some(v) = p.json("events") {
        inputs.extend(creature::parse_event_inputs(v.clone())?);
    }
    if inputs.is_empty() {
        return Err(OntogenError::new("command.missing_param", "give events with `input` (a file) or `events` (inline JSON)")
            .hint("assets/gen/events/ contains ready-made event files"));
    }
    apply_inputs(session, p, inputs)
}

fn replay(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    if p.flag("verify") && p.flag("geometry") && doc.hashes.geometry.is_none() {
        return Err(OntogenError::new(
            "replay.no_recorded_geometry",
            "the creature records no geometry hash, so there is nothing to verify the regenerated mesh against",
        )
        .subject(doc.creature_id.clone())
        .hint("export a package (`export --format dir`) or run `mesh.stats --record --out <file>` to record the geometry and rig hashes first"));
    }
    let (rebuilt, report) = creature::replay(&doc)?;
    let mut result = json!({ "replay": report, "verified": report.verified });
    if p.flag("geometry") {
        // Recorded hashes are those under the built-in art direction, whatever the session uses.
        let art = session.with_art(None, |s| s.synth.synthesize(&rebuilt, SynthOptions::new(MeshQuality::Medium, 64)))?;
        let geometry_matches = doc.hashes.geometry.as_ref().map(|h| h == &art.geometry.geometry_hash);
        let rig_matches = doc.hashes.rig.as_ref().map(|h| h == &art.geometry.rig_hash);
        result["geometry"] = json!({
            "geometry_hash": art.geometry.geometry_hash, "recorded_geometry_hash": doc.hashes.geometry, "geometry_matches": geometry_matches,
            "rig_hash": art.geometry.rig_hash, "recorded_rig_hash": doc.hashes.rig, "rig_matches": rig_matches,
            "vertices": art.geometry.mesh.vertex_count(), "triangles": art.geometry.mesh.triangle_count(), "bones": art.geometry.rig.bones.len(),
        });
        if geometry_matches == Some(false) || rig_matches == Some(false) {
            result["verified"] = json!(false);
        }
    }
    if p.flag("verify") && result["verified"] != json!(true) {
        return Err(OntogenError::new("replay.mismatch", "the creature does not reproduce from its species, seed and event history")
            .subject(doc.creature_id.clone())
            .hint(format!("details: {}", serde_json::to_string(&result).unwrap_or_default())));
    }
    if p.has("out") {
        return stored(session, &rebuilt, p, result);
    }
    result["creature"] = summary(&rebuilt);
    Ok(result)
}

fn rewind(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let out = creature::rewind(&doc, p.u64("tick").unwrap_or(0))?;
    stored(session, &out, p, json!({ "from_tick": doc.development.tick }))
}

fn branch(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let out = creature::branch(&doc, p.u64("at_tick"), p.need("label")?)?;
    stored(session, &out, p, json!({ "branched_from": out.provenance.branched_from }))
}

fn migrate(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let (species, source) = session.load_species(p.need("species")?)?;
    let change = crate::depgraph::classify_species_change(doc.inline_species()?, &species);
    let out = creature::migrate(&doc, &species)?;
    stored(
        session,
        &out,
        p,
        json!({ "species_source": source, "change": change,
        "state_hash_before": doc.hashes.state, "creature_id_before": doc.creature_id }),
    )
}

fn compare(session: &mut Session, p: &Params) -> Result<Value> {
    let a = session.load_creature(p.need("a")?)?;
    let b = session.load_creature(p.need("b")?)?;
    let species = a.inline_species()?;
    let same_species = a.species.content_hash == b.species.content_hash;
    let diff = if same_species && a.genome == b.genome { Some(dev::diff_states(species, &a.genome, &a.development, &b.development)?) } else { None };
    let mut params = serde_json::Map::new();
    for (k, va) in &a.morphology.params {
        if let Some(vb) = b.morphology.params.get(k) {
            if va != vb {
                let rel = if va.raw() != 0 { Some(((*vb - *va) / *va).to_f64()) } else { None };
                params.insert(k.clone(), json!({ "a": va, "b": vb, "delta": *vb - *va, "relative": rel }));
            }
        }
    }
    let ids = |d: &CreatureDocument| d.morphology.nodes.iter().map(|n| n.id.clone()).collect::<Vec<_>>();
    let (na, nb) = (ids(&a), ids(&b));
    let shared_events = a.inline_events()?.iter().zip(b.inline_events()?.iter()).take_while(|(x, y)| x == y).count();
    Ok(json!({
        "a": summary(&a), "b": summary(&b),
        "same_species": same_species, "same_genome": a.genome == b.genome, "same_state": a.hashes.state == b.hashes.state,
        "shared_event_prefix": shared_events,
        "phenotype_changes": params,
        "nodes_only_in_a": na.iter().filter(|n| !nb.contains(n)).collect::<Vec<_>>(),
        "nodes_only_in_b": nb.iter().filter(|n| !na.contains(n)).collect::<Vec<_>>(),
        "topology_differs": a.morphology.topology_hash != b.morphology.topology_hash,
        "material_differs": a.material != b.material,
        "state_diff": diff,
    }))
}

fn explain(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let species = doc.inline_species()?;
    let explanation = dev::explain(species, &doc.genome, &doc.development, p.need("param")?)?;
    let events = doc.inline_events()?;
    let mut value = serde_json::to_value(&explanation)?;
    // Attach the full envelopes of contributing events so the cause is readable without a second query.
    let contributing: Vec<&thrum_gen_core::EventEnvelope> =
        events.iter().filter(|e| doc.development.ledger.iter().any(|c| c.event_id == e.id) && value.to_string().contains(&format!("\"{}\"", e.id))).collect();
    value["contributing_events"] = serde_json::to_value(contributing)?;
    value["creature"] = summary(&doc);
    Ok(value)
}

fn timeline(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let species = doc.inline_species()?;
    let events = doc.inline_events()?;
    let mut entries = Vec::new();
    let mut state = dev::initial_state(species, &doc.genome)?;
    let mut before = dev::express_phenotype(species, &doc.genome, &state)?;
    for (i, ev) in events.iter().enumerate() {
        // The state after this event and everything before it, under lazy-time replay semantics.
        let after_state = dev::replay(species, &doc.genome, &events[..=i], None)?;
        let after = dev::express_phenotype(species, &doc.genome, &after_state)?;
        let mut changes = serde_json::Map::new();
        for (k, v) in &after {
            let old = before.get(k).copied().unwrap_or_default();
            if old != *v {
                changes.insert(k.clone(), json!([old, v]));
            }
        }
        let activated: Vec<&String> = after_state.features.keys().filter(|f| !state.features.contains_key(*f)).collect();
        entries.push(json!({
            "index": i, "id": ev.id, "tick": ev.tick, "seq": ev.seq, "type": ev.type_name(), "event": ev,
            "tick_after": after_state.tick, "stage_after": after_state.stage,
            "phenotype_changes": changes, "features_activated": activated,
        }));
        state = after_state;
        before = after;
    }
    Ok(json!({ "creature": summary(&doc), "stages": species.life_stages, "maturity_tick": species.growth.maturity_tick, "timeline": entries }))
}

fn mesh_stats(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    if p.flag("record") && !p.has("out") {
        return Err(OntogenError::new("command.missing_param", "`record` needs `out`: the file the creature is written to with its geometry hashes")
            .subject("out")
            .hint("pass `--out <creature.json>` (or `mem:<name>`) together with `--record`"));
    }
    let art = with_call_art(session, p, |s| s.synth.synthesize(&doc, SynthOptions::new(quality(p), 64)))?;
    let g = &art.geometry;
    let mut per_region = serde_json::Map::new();
    let mut counts = vec![0u32; g.mesh.region_names.len()];
    for r in &g.mesh.regions {
        if let Some(c) = counts.get_mut(*r as usize) {
            *c += 1;
        }
    }
    for (name, c) in g.mesh.region_names.iter().zip(counts) {
        per_region.insert(name.clone(), json!(c));
    }
    let errors =
        g.report.diagnostics.iter().filter(|d| d.severity == thrum_gen_core::Severity::Error).count() + g.rig_diagnostics.len() + g.skin_diagnostics.len();
    let result = json!({
        "creature": summary(&doc), "quality": g.mesh.quality.name(), "valid": errors == 0,
        "geometry_hash": g.geometry_hash, "rig_hash": g.rig_hash, "anatomy_hash": g.graph_hash,
        "report": g.report, "parts": g.mesh.parts.len(), "vertices_per_node": per_region,
        "rig": { "bones": g.rig.bones.len(), "diagnostics": g.rig_diagnostics },
        "skin": { "max_influences": 4, "diagnostics": g.skin_diagnostics },
        "timings_ms": art.timings, "cache": session.synth.stats(),
    });
    if !p.flag("record") {
        return Ok(result);
    }
    // The recorded hashes are always the medium-quality ones, whatever quality was inspected.
    let medium = session.canonical_geometry(&doc)?;
    let mut recorded = doc.clone();
    recorded.hashes.geometry = Some(medium.0);
    recorded.hashes.rig = Some(medium.1);
    stored(session, &recorded, p, result)
}

fn mesh_head_cage(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let graph = Synthesizer::anatomy(&doc)?;
    let cage = thrum_gen_mesh::head_cage(&graph, quality(p))?
        .ok_or_else(|| OntogenError::new("mesh.no_head_cage", "the creature has no caged head").subject("head"))?;
    let dir = Path::new(p.need("out_dir")?);
    let write = |name: &str, v: &Value| -> Result<()> {
        let bytes = serde_json::to_vec(v).map_err(|e| OntogenError::new("io.encode", e.to_string()))?;
        crate::session::write_atomic(&dir.join(name), &bytes)
    };
    write("cage.json", &serde_json::to_value(&cage).map_err(|e| OntogenError::new("io.encode", e.to_string()))?)?;
    write("graph.json", &serde_json::to_value(&graph).map_err(|e| OntogenError::new("io.encode", e.to_string()))?)?;
    // Self-intersections of the head's own surface (the head-cage vertices of the final mesh).
    let art = with_call_art(session, p, |s| s.synth.synthesize(&doc, SynthOptions::new(quality(p), 64)))?;
    let m = &art.geometry.mesh;
    let head: std::collections::BTreeSet<u32> = m.groups.get("cage").map(|g| g.iter().map(|x| x.0).collect()).unwrap_or_default();
    let tris: Vec<u32> = m.indices.chunks(3).filter(|t| t.iter().all(|v| head.contains(v))).flat_map(|t| t.iter().copied()).collect();
    let head_mesh = thrum_gen_core::MeshData { positions: m.positions.clone(), indices: tris, ..Default::default() };
    let pairs = thrum_gen_mesh::surface_intersections(&head_mesh, 100_000);
    let centroid = |t: u32| -> [f32; 3] {
        let mut c = [0.0f32; 3];
        for k in 0..3 {
            let v = head_mesh.indices[3 * t as usize + k] as usize;
            for (a, b) in c.iter_mut().zip(m.positions[v].iter()) {
                *a += b / 3.0;
            }
        }
        c
    };
    let spots: Vec<[f32; 3]> = pairs.iter().flat_map(|&(a, b)| [centroid(a), centroid(b)]).collect();
    write("intersections.json", &json!(spots))?;
    let head_pairs = pairs.len();
    // The same count with the mouth posed closed and fully open, when the head has those shapes.
    let mut posed = serde_json::Map::new();
    for (name, w) in [("jaw_close", 1.0f32), ("jaw_open", 1.0)] {
        let Some(t) = m.morphs.iter().find(|t| t.name == name) else { continue };
        let mut q = head_mesh.clone();
        for (i, d) in t.indices.iter().zip(t.d_pos.iter()) {
            let v = &mut q.positions[*i as usize];
            *v = [v[0] + w * d[0], v[1] + w * d[1], v[2] + w * d[2]];
        }
        let pairs = thrum_gen_mesh::surface_intersections(&q, 100_000);
        write(&format!("intersections_{name}.json"), &json!(pairs.iter().flat_map(|&(a, b)| [centroid(a), centroid(b)]).collect::<Vec<_>>()))?;
        posed.insert(name.to_string(), json!(pairs.len()));
    }
    Ok(json!({
        "head_self_intersections": head_pairs, "head_self_intersections_posed": posed, "head_triangles": head_mesh.indices.len() / 3,
        "creature": summary(&doc), "topology": cage.cage.id, "cage_vertices": cage.cage.positions.len(),
        "cage_faces": cage.cage.faces.len(), "vertices": cage.positions.len(), "groups": cage.cage.groups.keys().collect::<Vec<_>>(),
        "out_dir": dir.display().to_string(),
    }))
}

fn mesh_sculpt(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let graph = session.synth.designed(&doc, thrum_gen_design::LevelMask::ALL)?.graph;
    let s = thrum_gen_mesh::head_sculpt(&graph, quality(p))?;
    Ok(json!({ "creature": summary(&doc), "sculpt": s, "junctions": super::design_cmds::head_junctions(&graph) }))
}

fn anatomy_nodes(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let graph = Synthesizer::anatomy(&doc)?;
    let filter = p.str("node");
    let nodes: Vec<Value> = graph
        .nodes
        .iter()
        .filter(|n| filter.is_none_or(|f| f == n.id))
        .map(|n| {
            json!({ "id": n.id, "structure": n.structure, "kind": n.kind, "role": n.role, "category": n.category,
                "parent": n.parent, "attach_anchor": n.attach_anchor, "parent_segment": n.parent_segment, "side": n.side,
                "mirror_of": n.mirror_of, "length_m": n.chain_length(), "blend": n.blend, "stiffness": n.stiffness,
                "truncation": n.truncation, "segments": n.segments, "blobs": n.blobs.iter().map(|b| &b.name).collect::<Vec<_>>(),
                "anchors": n.anchors,
                "feature_anchors": doc.development.anchors.iter().filter(|a| a.node == n.id).collect::<Vec<_>>() })
        })
        .collect();
    if nodes.is_empty() {
        return Err(OntogenError::new("anatomy.unknown_node", format!("no anatomical node `{}`", filter.unwrap_or_default()))
            .hint(format!("nodes: {}", graph.nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>().join(", "))));
    }
    Ok(json!({ "creature": summary(&doc), "family": graph.family, "bounds_min": graph.bounds_min, "bounds_max": graph.bounds_max,
        "topology_hash": thrum_gen_anatomy::topology_hash(&graph), "nodes": nodes,
        "diagnostics": thrum_gen_anatomy::validate_anatomy(doc.inline_species()?, &graph) }))
}

fn provenance(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    Ok(json!({
        "creature_id": doc.creature_id, "contract": doc.contract, "generator": doc.generator, "anatomy_schema": doc.anatomy_schema,
        "reconstruction_identity": { "species_id": doc.species.id, "species_revision": doc.species.revision, "species_hash": doc.species.content_hash,
            "seed": doc.seed, "generator_version": doc.generator.version, "rng": doc.generator.rng, "events_hash": doc.events.hash, "event_count": doc.events.count },
        "hashes": doc.hashes, "provenance": doc.provenance, "assets": doc.assets,
    }))
}

/// Build an animation request from the shared animation parameters.
pub fn animation_request(p: &Params, default_animation: &str) -> Result<AnimationRequest> {
    let mut overrides = std::collections::BTreeMap::new();
    if let Some(v) = p.json("overrides") {
        let obj = v.as_object().ok_or_else(|| {
            OntogenError::new("command.invalid_param", "`overrides` must be an object mapping bone ids to [x, y, z] degrees").subject("overrides")
        })?;
        for (bone, angles) in obj {
            let a: Vec<f32> = angles.as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()).unwrap_or_default();
            if a.len() != 3 {
                return Err(OntogenError::new("command.invalid_param", format!("override for `{bone}` needs [x, y, z] degrees")).subject(bone.clone()));
            }
            overrides.insert(bone.clone(), [a[0], a[1], a[2]]);
        }
    }
    Ok(AnimationRequest {
        animation: p.str("animation").unwrap_or(default_animation).to_string(),
        time: p.f32("time").unwrap_or(0.0),
        speed: p.f32("speed"),
        turn: p.f32("turn").unwrap_or(0.0),
        look_at: p.vec3("look_at")?,
        expression: p.str("expression").map(str::to_string),
        overrides,
        points_of_interest: points_of_interest(p)?,
        emotion: p
            .str("emotion")
            .map(|name| thrum_gen_core::Emotion { name: name.to_string(), intensity: p.f32("emotion_intensity").unwrap_or(1.0).clamp(0.0, 1.0) }),
    })
}

/// `points_of_interest`: a JSON array of `{position: [x, y, z], salience?, label?}`.
fn points_of_interest(p: &Params) -> Result<Vec<thrum_gen_core::PointOfInterest>> {
    let Some(v) = p.json("points_of_interest") else {
        return Ok(Vec::new());
    };
    let bad = || {
        OntogenError::new("command.invalid_param", "`points_of_interest` must be an array of {\"position\": [x, y, z], \"salience\": 0..1, \"label\": \"...\"}")
            .subject("points_of_interest")
    };
    let list: Vec<thrum_gen_core::PointOfInterest> = serde_json::from_value(v.clone()).map_err(|_| bad())?;
    if list.iter().any(|q| !q.position.iter().all(|x| x.is_finite()) || !q.salience.is_finite()) {
        return Err(bad());
    }
    Ok(list.into_iter().map(|q| thrum_gen_core::PointOfInterest { salience: q.salience.clamp(0.0, 1.0), ..q }).collect())
}

pub fn animation_params() -> Vec<super::ParamSpec> {
    vec![
        def("animation", Ty::Str, "bind", "Animation: bind, idle, walk, run, turn, sit, rest, look, express."),
        def("time", Ty::F64, "0", "Seconds into the animation."),
        opt("speed", Ty::F64, "Locomotion speed in m/s; omit for the creature's natural speed."),
        def("turn", Ty::F64, "0", "Turning rate from -1 (right) to 1 (left)."),
        opt("look_at", Ty::Numbers, "Model-space point x,y,z the head looks at."),
        opt("points_of_interest", Ty::Json, "Things the creature may attend to: a JSON array of objects {\"position\": [x, y, z], \"salience\": 0..1 (default 0.5), \"label\": \"...\"} in model space. Without them it attends to where it is heading, with occasional glances; `look_at` overrides them. On the command line pass the array as a JSON string."),
        opt("expression", Ty::Enum(&["alert", "happy", "shy", "shake"]), "Expression for the `express` animation."),
        opt("emotion", Ty::Enum(&["neutral", "curiosity", "happiness", "fear", "anger", "fatigue", "affection", "alertness"]), "Emotion layered on the animation: face controls and body language."),
        def("emotion_intensity", Ty::F64, "1", "Emotion strength 0..1."),
        opt("overrides", Ty::Json, "Pose overrides: a JSON object mapping a bone id to exactly three numbers [x, y, z], the extra rotation in degrees about that bone's local axes, for example {\"tail/0\": [0, 40, 0]}. On the command line pass the object as a JSON string. An unknown bone id is an error."),
    ]
}

fn pose(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let art = session.synth.synthesize(&doc, SynthOptions::new(MeshQuality::Low, 64))?;
    let request = animation_request(p, "bind")?;
    let mut pose = Synthesizer::pose(&art, &request)?;
    let clamps = if p.bool_or("clamp", true) { thrum_gen_rig::clamp_pose(&art.geometry.rig, &mut pose) } else { 0 };
    let world = thrum_gen_rig::world_matrices(&art.geometry.rig, &pose);
    let bones: Vec<Value> = art
        .geometry
        .rig
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| {
            json!({ "id": b.id, "parent": b.parent.map(|pi| art.geometry.rig.bones[pi as usize].id.clone()), "role": b.role,
                "local": pose.locals.get(i), "model_position": [world[i][12], world[i][13], world[i][14]] })
        })
        .collect();
    Ok(json!({ "creature": summary(&doc), "request": request, "joint_limit_clamps": clamps, "bones": bones }))
}

fn animation_info(session: &mut Session, p: &Params) -> Result<Value> {
    let doc = session.load_creature(p.need("creature")?)?;
    let art = session.synth.synthesize(&doc, SynthOptions::new(MeshQuality::Low, 64))?;
    let (rig, graph) = (&art.geometry.rig, &art.geometry.graph);
    let mut list = Vec::new();
    for name in &art.animations {
        let duration = thrum_gen_animation::clip_duration(rig, graph, &art.anim_params, name)?;
        let gait = match name.as_str() {
            "walk" | "run" | "turn" => Some(thrum_gen_animation::gait_info(rig, graph, &art.anim_params, name)?),
            _ => None,
        };
        list.push(json!({ "animation": name, "duration_s": duration, "gait": gait }));
    }
    Ok(json!({ "creature": summary(&doc), "locomotion": art.locomotion, "params": art.anim_params, "animations": list }))
}

fn species_list(session: &mut Session, _p: &Params) -> Result<Value> {
    let mut list = Vec::new();
    for name in session.species_names() {
        match session.load_species(&name) {
            Ok((s, source)) => list.push(json!({ "name": name, "id": s.id, "revision": s.revision, "family": s.family, "display_name": s.name,
                "description": s.description, "source": source, "hash": thrum_gen_core::content_hash(&s)?,
                "traits": s.traits.len(), "structures": s.body_plan.structures.len() })),
            Err(error) => list.push(json!({ "name": name, "error": error })),
        }
    }
    Ok(json!({ "species": list }))
}

fn species_validate(session: &mut Session, p: &Params) -> Result<Value> {
    let (species, source) = session.load_species(p.need("species")?)?;
    let mut diagnostics = thrum_gen_genetics::validate_species(&species);
    let mut probes = Vec::new();
    if !thrum_gen_core::has_errors(&diagnostics) {
        // Probe: the species must actually produce creatures, young and grown, across seeds.
        for seed in 0..p.ranged("probe_seeds", 0, 1000)?.unwrap_or(6) {
            let outcome = (|| {
                let mut doc = creature::generate(&species, seed, "probe")?;
                let ticks = species.growth.maturity_tick;
                creature::apply_events(
                    &mut doc,
                    vec![EventInput { schema: None, id: None, creature_id: None, tick: None, seq: None, kind: EventKind::TimeAdvance { ticks }, source: None }],
                    false,
                    "probe",
                )?;
                Ok::<_, OntogenError>(doc.hashes.state)
            })();
            match outcome {
                Ok(h) => probes.push(json!({ "seed": seed, "ok": true, "adult_state_hash": h })),
                Err(e) => {
                    diagnostics.push(thrum_gen_core::Diagnostic::error(&e.code, format!("seed {seed}: {}", e.message)).subject(format!("seed:{seed}")));
                    diagnostics.extend(e.diagnostics.clone());
                    probes.push(json!({ "seed": seed, "ok": false, "error": e }));
                }
            }
        }
    }
    Ok(json!({ "species": { "id": species.id, "revision": species.revision, "source": source, "hash": thrum_gen_core::content_hash(&species)? },
        "valid": !thrum_gen_core::has_errors(&diagnostics), "diagnostics": diagnostics, "probes": probes }))
}

fn cache(session: &mut Session, p: &Params) -> Result<Value> {
    let budget = p.ranged("budget_mb", 0, 65536)?;
    if p.flag("clear") {
        session.synth.clear();
    }
    if let Some(mb) = budget {
        let bytes = usize::try_from(mb).ok().and_then(|m| m.checked_mul(1 << 20)).ok_or_else(|| {
            OntogenError::new("command.invalid_param", format!("`budget_mb` {mb} does not fit this platform's address space")).subject("budget_mb")
        })?;
        session.synth.set_budget(bytes);
    }
    Ok(json!({ "cache": session.synth.stats(), "memory_handles": session.memory_handles() }))
}

fn profile(session: &mut Session, p: &Params) -> Result<Value> {
    let (species, _) = session.load_species(p.need("species")?)?;
    let seeds = crate::commands::render_cmds::parse_seeds(p.str("seeds").unwrap_or("1..8"))?;
    let ticks = p.u64("ticks").unwrap_or(0);
    let opts = SynthOptions::new(quality(p), texture_size(p)?);
    let mut rows = Vec::new();
    let mut sums = [0.0f64; 6];
    let mut maxes = [0.0f64; 6];
    for &seed in &seeds {
        let t0 = std::time::Instant::now();
        let mut doc = creature::generate(&species, seed, &session.created_by())?;
        let generate_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = std::time::Instant::now();
        if ticks > 0 {
            creature::apply_events(
                &mut doc,
                vec![EventInput { schema: None, id: None, creature_id: None, tick: None, seq: None, kind: EventKind::TimeAdvance { ticks }, source: None }],
                false,
                "profile",
            )?;
        }
        let develop_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let art = session.synth.synthesize(&doc, opts)?;
        let t = art.timings;
        let vals = [generate_ms, develop_ms, t.anatomy_ms as f64, t.mesh_ms as f64, t.rig_ms as f64, t.texture_ms as f64];
        for i in 0..6 {
            sums[i] += vals[i];
            maxes[i] = maxes[i].max(vals[i]);
        }
        rows.push(json!({ "seed": seed, "state_hash": doc.hashes.state, "generate_ms": generate_ms, "develop_ms": develop_ms,
            "anatomy_ms": t.anatomy_ms, "mesh_ms": t.mesh_ms, "rig_skin_ms": t.rig_ms, "texture_ms": t.texture_ms,
            "geometry_cached": t.geometry_cached, "vertices": art.geometry.mesh.vertex_count(), "triangles": art.geometry.mesh.triangle_count(),
            "bones": art.geometry.rig.bones.len(), "mesh_warnings": art.geometry.report.diagnostics.len() }));
    }
    let n = seeds.len().max(1) as f64;
    let names = ["generate_ms", "develop_ms", "anatomy_ms", "mesh_ms", "rig_skin_ms", "texture_ms"];
    let mut mean = serde_json::Map::new();
    let mut max = serde_json::Map::new();
    for i in 0..6 {
        mean.insert(names[i].into(), json!(sums[i] / n));
        max.insert(names[i].into(), json!(maxes[i]));
    }
    Ok(json!({ "species": species.id, "quality": opts.quality.name(), "texture_size": opts.texture_size, "ticks": ticks, "count": seeds.len(),
        "mean": mean, "max": max, "cache": session.synth.stats(), "creatures": rows }))
}

fn view(session: &mut Session, p: &Params) -> Result<Value> {
    if let Some(patch) = p.json("set") {
        let mut current = serde_json::to_value(&session.view)?;
        let (Some(cur), Some(new)) = (current.as_object_mut(), patch.as_object()) else {
            return Err(OntogenError::new("command.invalid_param", "`set` must be an object of view-state fields").subject("set"));
        };
        for (k, v) in new {
            if !cur.contains_key(k) {
                return Err(OntogenError::new("view.unknown_field", format!("view state has no field `{k}`"))
                    .subject(k.clone())
                    .hint(format!("fields: {}", cur.keys().cloned().collect::<Vec<_>>().join(", "))));
            }
            cur.insert(k.clone(), v.clone());
        }
        let updated: crate::session::ViewState = serde_json::from_value(current)
            .map_err(|e| OntogenError::new("view.invalid", format!("invalid view state: {e}")).hint("see `ontogen schema --command view`"))?;
        for (field, value) in [("creature", &updated.creature), ("compare_with", &updated.compare_with)] {
            if let (true, Some(reference)) = (new.contains_key(field), value) {
                session.load_creature(reference).map_err(|e| {
                    OntogenError::new("view.unknown_creature", format!("`{field}` is `{reference}`, which does not resolve to a creature: {}", e.message))
                        .subject(reference.clone())
                        .hint("use a creature file path or a `mem:`/`live:` handle held by this session (see `session.list`)")
                })?;
            }
        }
        session.view = updated;
    }
    Ok(json!({ "view": session.view }))
}

fn session_list(session: &mut Session, _p: &Params) -> Result<Value> {
    let handles = session.memory_info();
    Ok(json!({ "count": handles.len(), "handles": handles, "max_auto_snapshots": crate::session::MAX_AUTO_SNAPSHOTS }))
}

fn session_drop(session: &mut Session, p: &Params) -> Result<Value> {
    let dropped = session.drop_handle(p.need("handle")?)?;
    Ok(json!({ "dropped": dropped, "remaining": session.memory_handles().len() }))
}

/// Baked texture size, 16..=4096.
pub fn texture_size(p: &Params) -> Result<u32> {
    Ok(p.ranged("texture_size", 16, 4096)?.unwrap_or(1024) as u32)
}

pub fn specs() -> Vec<CommandSpec> {
    let species_help = "Species: a built-in name (`quadruped`, `biped`), which always means the built-in; any other bare name is looked up as `<name>.json` in the species directories (see `species list`); a value ending in `.json` or containing `/` or `\\` is a file path.";
    vec![
        CommandSpec::new("generate", "Generate a creature from a species definition and a numeric seed.",
          vec![req("species", Ty::Str, species_help),
               def("seed", Ty::U64, "0", "Unsigned 64-bit genesis seed."), out_param()],
          "`creature` summary, `handle`, `out`, `traits` (the inherited genome), `species_source`.", generate).stateful(),
        CommandSpec::new("inspect", "Show a creature's identity, traits, phenotype, development state, anatomy, rig, material, events and provenance.",
          vec![creature_param(), def("section", Ty::Enum(&["all", "summary", "traits", "phenotype", "development", "anatomy", "rig", "material", "animation", "events", "provenance"]), "all", "Limit the output to one section.")],
          "`creature` summary plus the requested sections.", inspect),
        CommandSpec::new("advance", "Advance simulated time by appending a time_advance event.",
          vec![creature_param(), def("ticks", Ty::U64, "1", "Ticks to advance (1..100000)."), out_param(),
               opt("allow_reorder", Ty::Bool, "Unused for time advances; accepted for symmetry with `event apply`.")],
          "`report` (ticks, stage, state hashes, phenotype_changes, features_activated, topology_changed), `creature`, `handle`, `out`.", advance).stateful(),
        CommandSpec::new("event.apply", "Validate and apply one or more developmental events.",
          vec![creature_param(), opt("input", Ty::Path, "File with one event, an array of events, or NDJSON."),
               opt("events", Ty::Json, "Inline events: one event object or an array of event objects in the `ontogen.event/1` shape (see `data_schemas.event`). Only `type` and `params` are required. Example: [{\"type\": \"activity\", \"params\": {\"activity\": \"swimming\", \"intensity\": 0.9, \"duration\": 60}}, {\"type\": \"time_advance\", \"params\": {\"ticks\": 120}}]. On the command line pass the JSON as a string.")
                   .follows("ontogen.event/1 (array or single)"),
               opt("allow_reorder", Ty::Bool, "Allow events earlier than the current tick: insert them in order and replay the history from genesis."), out_param()],
          "`report` as for `advance`, including `applied`, `already_applied` (idempotent repeats) and `no_effect` ids.", event_apply)
            .stateful()
            .needs_one_of(&[&["input", "events"]]),
        CommandSpec::new("replay", "Rebuild a creature from species, seed and events alone and compare it with the recorded state.",
          vec![creature_param(), opt("verify", Ty::Bool, "Fail with `replay.mismatch` unless everything reproduces. Together with `geometry`, fails with `replay.no_recorded_geometry` when the creature records no geometry hash."),
               opt("geometry", Ty::Bool, "Also regenerate mesh and rig and compare their hashes with the recorded ones (medium quality)."), out_param()],
          "`verified`, `replay` (per-aspect matches, recorded and replayed state hashes, mismatches), optional `geometry`.", replay),
        CommandSpec::new("rewind", "Produce the creature as it was at an earlier tick (history cut at that tick).",
          vec![creature_param(), req("tick", Ty::U64, "Tick to rewind to (not after the current tick)."), out_param()],
          "`creature` at that tick, `from_tick`, `handle`, `out`.", rewind).stateful(),
        CommandSpec::new("branch", "Start a new line of history that shares this creature's past up to a tick.",
          vec![creature_param(), req("label", Ty::Str, "Branch label; the new creature id is `<id>~<label>`."),
               opt("at_tick", Ty::U64, "Branch point; defaults to the current tick."), out_param()],
          "`creature` (the branch), `branched_from` (origin id, tick, state hash, event count), `handle`, `out`.", branch).stateful(),
        CommandSpec::new("compare", "Compare two creatures or two branches: phenotype, topology, state and contributing events.",
          vec![req("a", Ty::Path, "First creature."), req("b", Ty::Path, "Second creature.")],
          "`phenotype_changes` (a, b, delta, relative), node differences, `shared_event_prefix`, and `state_diff` when both share species and genome.", compare),
        CommandSpec::new("explain", "Explain why a phenotype parameter has its value: inputs, contributions and causing events.",
          vec![creature_param(), req("param", Ty::Str, "Phenotype parameter id (see `inspect --section phenotype`).")],
          "The parameter's value and expression, its transitive inputs, ledger contributions, and `contributing_events` (full envelopes).", explain),
        CommandSpec::new("timeline", "List every event with the phenotype changes and feature activations it caused.",
          vec![creature_param()],
          "`timeline`: per event {tick, type, event, tick_after, stage_after, phenotype_changes, features_activated}; `stages`.", timeline),
        CommandSpec::new("migrate", "Explicitly re-pin a creature to another species revision by regenerating it from its seed and events.",
          vec![creature_param(), req("species", Ty::Str, species_help), out_param()],
          "`creature` under the new definition, `change` (compatibility class, a `note` on what it means for existing creatures, `revision_changed`), previous id and state hash.", migrate).stateful(),
        CommandSpec::new("mesh.stats", "Generate geometry and report mesh statistics, validation findings, hashes and timings.",
          vec![creature_param(), def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."), art_param(),
               opt("record", Ty::Bool, "With `out`: write the creature back with `hashes.geometry` and `hashes.rig` filled from the medium-quality geometry, so `replay --verify --geometry` has something to check."),
               out_param()],
          "`valid`, `report` (counts, manifoldness, components, area, volume, diagnostics), `parts` (analytic parts; the mesh has 1 + parts components), `geometry_hash`, `rig_hash`, per-node vertex counts, rig and skin diagnostics, timings; with `record`: `handle`, `out`.", mesh_stats).varying(),
        CommandSpec::new("mesh.head_cage", "Dump a creature's head cage (vertices, faces, groups, labels, frame), its two-level subdivision and the anatomy graph as JSON files, to inspect the head's edge flow.",
          vec![creature_param(), def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."), req("out_dir", Ty::Path, "Directory that receives `cage.json` and `graph.json`.")],
          "`topology`, cage vertex and face counts, final vertex count, group names, `head_self_intersections` (intersecting triangle pairs of the head's own surface in the final mesh), `head_self_intersections_posed` (the same with the `jaw_close` and `jaw_open` shapes at weight 1, when the head has them) and `head_triangles`, `out_dir`.", mesh_head_cage),
        CommandSpec::new("mesh.sculpt", "Show the head's sculpt stack: the archetype's default operators with the design's sculpt edits applied, the cage groups and landmarks a region can name, the head width (the stack's unit) and any skipped edits. Edit it with `revise apply` and `{\"op\": \"sculpt\", \"edit\": ...}`.",
          vec![creature_param(), def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level.")],
          "`sculpt`: {topology, stack {schema, archetype, ops}, groups, landmarks, head_width, skipped}, or null for a head without a face cage; `junctions`: the head form's junction table [{relation, junction, edited}] (docs/sculptural-anatomy.md section 2).", mesh_sculpt),
        CommandSpec::new("anatomy.nodes", "Enumerate anatomical nodes with segments, joints, anchors and persistent feature anchors.",
          vec![creature_param(), opt("node", Ty::Str, "Only this node id.")],
          "`nodes`, `topology_hash`, bounds, anatomy `diagnostics`.", anatomy_nodes),
        CommandSpec::new("provenance", "Show generation provenance: reconstruction identity, hashes, operations, branch origin.",
          vec![creature_param()], "`reconstruction_identity`, `hashes`, `provenance`, `generator`, `assets`.", provenance),
        CommandSpec::new("pose", "Evaluate a skeletal pose from a semantic animation request and optional pose overrides.",
          { let mut v = vec![creature_param()]; v.extend(animation_params()); v.push(def("clamp", Ty::Bool, "true", "Enforce joint limits.")); v },
          "`bones`: id, parent, role, local transform, model-space position; `joint_limit_clamps`.", pose),
        CommandSpec::new("animation.info", "List available animations with durations, gait metrics and resolved controller parameters.",
          vec![creature_param()], "`animations` (duration, gait: stride, cycle, speed, duty, foot phases), `params`, `locomotion`.", animation_info),
        CommandSpec::new("species.list", "List known species definitions: built-ins and `<name>.json` files in the species directories. A file that fails to parse is listed with its `error`.",
          vec![], "`species`: name, id, revision, family, hash, source; or name and error.", species_list).varying(),
        CommandSpec::new("species.validate", "Validate a species definition and probe that it generates creatures.",
          vec![req("species", Ty::Str, species_help), def("probe_seeds", Ty::U64, "6", "How many seeds to generate and grow to maturity (0..1000).")],
          "`valid`, `diagnostics` (constraint and structures named), `probes`.", species_validate),
        CommandSpec::new("cache", "Show, clear or resize the derived-artifact cache.",
          vec![opt("clear", Ty::Bool, "Drop every cached artifact."), opt("budget_mb", Ty::U64, "Set the memory budget in MiB (0..65536).")],
          "`cache` statistics per artifact class (entries, bytes, budget, hits, misses, evictions).", cache).varying().stateful(),
        CommandSpec::new("profile", "Generate a batch of creatures and report per-stage timings and mesh statistics.",
          vec![req("species", Ty::Str, species_help), def("seeds", Ty::Str, "1..8", "Seed range `a..b` (inclusive, at most 4097 seeds) or a comma-separated list."),
               def("ticks", Ty::U64, "0", "Ticks to advance each creature before synthesis."),
               def("quality", Ty::Enum(QUALITIES), "medium", "Mesh quality level."), def("texture_size", Ty::U64, "1024", "Baked texture size (16..4096).")],
          "`mean` and `max` milliseconds per stage, per-creature rows, cache statistics.", profile).varying(),
        CommandSpec::new("view", "Get or update the session's view state (camera, timeline selection, animation, overlays).",
          vec![opt("set", Ty::Json, "JSON object of view-state fields to change, for example {\"timeline_tick\": 100, \"selection\": \"ear.left\"}. `creature` and `compare_with` must resolve to a creature (`view.unknown_creature`).")],
          "`view`: the full view state. Hot reloads change it only to keep it valid, and report each change.", view).varying().stateful(),
        CommandSpec::new("session.list", "List the creatures held in session memory.",
          vec![], "`handles`: {handle, creature_id, tick, state_hash, kind: auto|named|live}; `count`; `max_auto_snapshots`.", session_list).varying(),
        CommandSpec::new("session.drop", "Release a creature held in session memory (a `live:` creature that is bound is refused: use `live close`).",
          vec![req("handle", Ty::Str, "The `mem:` or `live:` handle to release.")],
          "`dropped` (the released handle's info), `remaining` count.", session_drop).varying().stateful(),
    ]
}
