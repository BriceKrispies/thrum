//! Tool family `gen`: the Ontogen command service (vendored as `thrum-gen-runtime`) exposed
//! through the tool registry. A Thrum session holds one runtime session, created on first use.
//! Every operation, typed or generic, goes through [`dispatch`], which calls the runtime's own
//! `execute`; no runtime command is reimplemented here.
use crate::session::{NoParams, Session, ToolError, ToolResult, ToolSpec};
use crate::tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use thrum_gen_runtime::{execute, CommandRequest, Session as GenSession};

/// The runtime session held by a Thrum session. Created on first use, dropped by `gen.reset`.
#[derive(Default)]
pub struct GenState {
    runtime: Option<GenSession>,
}

impl GenState {
    /// The runtime session. On first use it is created with its species and art directories set
    /// under `root` (`assets/gen/species`, `assets/gen/art`), not taken from the environment.
    fn runtime(&mut self, root: &Path) -> &mut GenSession {
        self.runtime.get_or_insert_with(|| {
            let mut rt = GenSession::new("thrum");
            rt.species_dirs = vec![root.join("assets").join("gen").join("species")];
            rt.art_dirs = vec![root.join("assets").join("gen").join("art")];
            rt
        })
    }

    /// Drop the runtime session; the next `gen.*` call starts from an empty one.
    pub fn reset(&mut self) {
        self.runtime = None;
    }
}

/// Run any runtime command by its runtime name. Every `gen.*` tool, including `gen.command`,
/// goes through here. Runtime failures keep the runtime's error (`code`, `message`, `subjects`,
/// `hint`, `diagnostics`) in the tool error's `data`.
pub fn dispatch(state: &mut GenState, root: &Path, out_dir: &Path, name: &str, params: Value) -> ToolResult {
    let params = match params {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        other => return Err(ToolError::invalid(format!("`params` must be a JSON object, got `{other}`"))),
    };
    let params = resolve_paths(params, root, out_dir)?;
    if name == "inspect" {
        return inspect_with_physics(state, root, params);
    }
    run_runtime(state, root, name, params)
}

/// `inspect` with the Thrum-side `physics` section. The runtime does not know the physical body,
/// so the creature document is loaded from the runtime and its body is built by `thrum-gen`.
/// `section = "physics"` returns only that section (it regenerates the body and runs the settle check, so `all` leaves it out).
fn inspect_with_physics(state: &mut GenState, root: &Path, mut params: Map<String, Value>) -> ToolResult {
    let section = string_param(&params, "section").unwrap_or_else(|| "all".to_string());
    // The physics section regenerates the body and runs the settle check, so it is computed only
    // when asked for by name, never as part of `all`.
    let wants_physics = section == "physics";
    if section == "physics" {
        params.insert("section".to_string(), json!("summary"));
    }
    let creature = string_param(&params, "creature").ok_or_else(|| ToolError::invalid("`creature` is required"))?;
    let mut result = run_runtime(state, root, "inspect", params)?;
    if wants_physics {
        let doc = state.runtime(root).load_creature(&creature).map_err(|e| ToolError::failed(e.to_string()))?;
        let physics = physics_section(&doc, root)?;
        if let Value::Object(map) = &mut result {
            map.insert("physics".to_string(), physics);
        }
    }
    Ok(result)
}

/// The physics of a creature document: total and per-segment mass, per-joint muscle limits and
/// strength margins, and the `physics.*` diagnostics. Built at the low mesh quality.
fn physics_section(doc: &thrum_gen::CreatureDocument, root: &Path) -> Result<Value, ToolError> {
    let species = doc.inline_species().map_err(|e| ToolError::failed(e.to_string()))?.clone();
    let spec = thrum_gen::GenSpec {
        species: thrum_gen::SpeciesRef::Inline(Box::new(species)),
        seed: 0,
        events: Vec::new(),
        art: None,
        profile: None,
        quality: thrum_gen::MeshQuality::Low,
        texture_size: 16,
        overrides: std::collections::BTreeMap::new(),
        document: Some(Box::new(doc.clone())),
    };
    let mut generated = thrum_gen::Generator::new(root).generate(&spec).map_err(|e| ToolError::failed(e.to_string()))?;
    // The checks run here, on first request; their diagnostics join the creature's list then.
    let report = generated.physics_report().cloned();
    let diagnostics: Vec<Value> =
        generated.diagnostics.iter().filter(|d| d.code.starts_with("physics.")).map(|d| serde_json::to_value(d).unwrap_or(Value::Null)).collect();
    let (Some(desc), Some(report)) = (&generated.physics, &report) else {
        return Ok(json!({"available": false, "diagnostics": diagnostics}));
    };
    let margin = |joint: &str| report.strength.joints.iter().find(|j| j.name == joint).map(|j| j.fraction());
    Ok(json!({
        "available": true,
        "quality": "low",
        "total_mass_kg": desc.total_mass(),
        "segments": desc.segments.iter().map(|s| json!({"name": s.name, "mass_kg": s.mass, "volume_m3": s.volume})).collect::<Vec<_>>(),
        "joints": desc.joints.iter().map(|j| json!({
            "name": j.name,
            "parent": desc.segments[j.parent].name,
            "child": desc.segments[j.child].name,
            "tau_max_nm": j.muscle.tau_max,
            "omega_max_rad_s": j.muscle.omega_max,
            "p_max_w": j.muscle.p_max,
            "strength_fraction": margin(&j.name),
        })).collect::<Vec<_>>(),
        "strength": serde_json::to_value(&report.strength).unwrap_or(Value::Null),
        "settle": serde_json::to_value(&report.settle).unwrap_or(Value::Null),
        "diagnostics": diagnostics,
    }))
}

/// Call one runtime command and turn its response into a tool result.
fn run_runtime(state: &mut GenState, root: &Path, name: &str, params: Map<String, Value>) -> ToolResult {
    let request = CommandRequest { id: Value::Null, command: name.to_string(), params };
    let response = execute(state.runtime(root), request);
    match (response.result, response.error) {
        (Some(result), _) => Ok(result),
        (None, Some(error)) => {
            let data = serde_json::to_value(&error).unwrap_or(Value::Null);
            Err(ToolError::failed(format!("{}: {}", error.code, error.message)).with(data))
        }
        (None, None) => Err(ToolError::failed("the generator returned neither a result nor an error")),
    }
}

/// Relative file paths resolve against the session: input creatures and files under the root
/// directory, outputs under the output directory. `mem:` and `live:` handles pass through.
fn resolve_paths(mut params: Map<String, Value>, root: &Path, out_dir: &Path) -> Result<Map<String, Value>, ToolError> {
    for key in ["creature", "a", "b", "input"] {
        if let Some(text) = string_param(&params, key) {
            if !is_handle(&text) {
                params.insert(key.to_string(), path_value(&resolve(root, &text)));
            }
        }
    }
    for key in ["out", "out_dir"] {
        let Some(text) = string_param(&params, key) else { continue };
        if is_handle(&text) {
            continue;
        }
        let full = resolve(out_dir, &text);
        // `out` names a file the runtime writes; `out_dir` names a directory it fills.
        let to_create = if key == "out" { full.parent().map(Path::to_path_buf) } else { Some(full.clone()) };
        if let Some(dir) = to_create {
            std::fs::create_dir_all(&dir).map_err(|e| ToolError::failed(format!("cannot create {}: {e}", dir.display())))?;
        }
        params.insert(key.to_string(), path_value(&full));
    }
    Ok(params)
}

fn string_param(params: &Map<String, Value>, key: &str) -> Option<String> {
    match params.get(key) {
        Some(Value::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn is_handle(text: &str) -> bool {
    text.starts_with("mem:") || text.starts_with("live:")
}

fn resolve(base: &Path, text: &str) -> PathBuf {
    let p = Path::new(text);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

fn path_value(p: &Path) -> Value {
    Value::String(p.to_string_lossy().into_owned())
}

/// Parameters as the runtime takes them: absent optional fields are left out.
fn args<T: Serialize>(params: &T) -> Value {
    let mut value = serde_json::to_value(params).unwrap_or(Value::Null);
    if let Value::Object(map) = &mut value {
        map.retain(|_, v| !v.is_null());
    }
    value
}

/// Call a runtime command through the session's shared dispatch.
fn run(s: &mut Session, name: &str, params: Value) -> ToolResult {
    let root = s.root_dir.clone();
    let out = s.out_dir.clone();
    dispatch(&mut s.generator, &root, &out, name, params)
}

// ------------------------------------------------------------------ parameters

#[derive(Deserialize, Serialize, JsonSchema)]
struct SchemaParams {
    /// Narrow the catalogue to one command, by runtime name (for example `generate`).
    command: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct CommandParams {
    /// Runtime command name, dotted, for example `inspect`, `event.apply` or `species.list`. See `gen.schema`.
    name: String,
    /// The command's parameters as a JSON object, named as in `gen.schema`. Omit for none.
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct GenerateParams {
    /// Species: a built-in name (`quadruped`, `biped`, `hexapod`, `serpent`), a name found in `assets/gen/species`, or a path to a species .json file.
    species: String,
    /// Unsigned 64-bit genesis seed. Default 0.
    seed: Option<u64>,
    /// Where to store the creature: a file path (relative paths resolve under the output directory) or `mem:<name>`. Omit to keep an in-session snapshot.
    out: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct InspectParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle returned by an earlier `gen.*` call.
    creature: String,
    /// Limit the output to one section: all, summary, traits, phenotype, development, anatomy, rig, material, animation, events, provenance, physics (total and per-segment mass, per-joint muscle limits and strength margins, settle and strength diagnostics). Default all, which leaves out physics (the physics section runs a settle simulation).
    section: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct ExplainParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// Phenotype parameter id (see `gen.inspect` with section `phenotype`).
    param: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct CreatureOnlyParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct CompareParams {
    /// First creature: a .json file or a `mem:` / `live:` handle.
    a: String,
    /// Second creature: a .json file or a `mem:` / `live:` handle.
    b: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct ReplayParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// Fail with `replay.mismatch` unless everything reproduces.
    verify: Option<bool>,
    /// Also regenerate mesh and rig and compare their hashes with the recorded ones.
    geometry: Option<bool>,
    /// Where to store the replayed creature (file path under the output directory, or `mem:<name>`).
    out: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct RewindParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// Tick to rewind to. Must not be after the current tick.
    tick: u64,
    /// Where to store the rewound creature (file path under the output directory, or `mem:<name>`).
    out: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct BranchParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// Branch label. The new creature id is `<id>~<label>`.
    label: String,
    /// Branch point. Defaults to the current tick.
    at_tick: Option<u64>,
    /// Where to store the branch (file path under the output directory, or `mem:<name>`).
    out: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct AdvanceParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// Ticks to advance, 1 to 100000. Default 1.
    ticks: Option<u64>,
    /// Where to store the advanced creature (file path under the output directory, or `mem:<name>`).
    out: Option<String>,
    /// Accepted for symmetry with `gen.event_append`; unused for time advances.
    allow_reorder: Option<bool>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct EventAppendParams {
    /// Creature: a creature .json file, or a `mem:` / `live:` handle.
    creature: String,
    /// File with one event, an array of events, or NDJSON. Give this or `events`.
    input: Option<String>,
    /// Inline events: one event object or an array, in the `ontogen.event/1` shape (only `type` and `params` are required). Give this or `input`.
    events: Option<Value>,
    /// Allow events earlier than the current tick: they are inserted in order and history is replayed from genesis.
    allow_reorder: Option<bool>,
    /// Where to store the resulting creature (file path under the output directory, or `mem:<name>`).
    out: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct NoArgs {}

// ------------------------------------------------------------------ tools

pub fn specs() -> Vec<ToolSpec> {
    vec![
        tool!(
            "gen.schema",
            "gen",
            "The generator's own command catalogue: every command with its parameter schema, result description and the request envelope. Optional `command` narrows it to one command.",
            SchemaParams,
            |s, p| run(s, "schema", args(&p))
        ),
        tool!(
            "gen.command",
            "gen",
            "Run any generator command by its runtime name with a JSON parameter object. Returns the command's result, or its error code, message and details.",
            CommandParams,
            |s, p| run(s, &p.name, p.params)
        ),
        tool!(
            "gen.generate",
            "gen",
            "Generate a creature from a species and a numeric seed. Returns the creature summary and its handle.",
            GenerateParams,
            |s, p| run(s, "generate", args(&p))
        ),
        tool!(
            "gen.inspect",
            "gen",
            "Show a creature's identity, traits, phenotype, development, anatomy, rig, material, events and provenance, or one section of them.",
            InspectParams,
            |s, p| run(s, "inspect", args(&p))
        ),
        tool!(
            "gen.explain",
            "gen",
            "Explain why a phenotype parameter has its value: its inputs, ledger contributions, causing events and milestones.",
            ExplainParams,
            |s, p| run(s, "explain", args(&p))
        ),
        tool!(
            "gen.timeline",
            "gen",
            "List every developmental event with the phenotype changes and feature activations it caused.",
            CreatureOnlyParams,
            |s, p| run(s, "timeline", args(&p))
        ),
        tool!(
            "gen.compare",
            "gen",
            "Compare two creatures or two branches: phenotype changes, topology, state and shared event prefix.",
            CompareParams,
            |s, p| run(s, "compare", args(&p))
        ),
        tool!(
            "gen.replay",
            "gen",
            "Rebuild a creature from its species, seed and events alone and compare it with the recorded state.",
            ReplayParams,
            |s, p| run(s, "replay", args(&p))
        ),
        tool!(
            "gen.rewind",
            "gen",
            "Produce the creature as it was at an earlier tick.",
            RewindParams,
            |s, p| run(s, "rewind", args(&p))
        ),
        tool!(
            "gen.branch",
            "gen",
            "Start a new line of history that shares this creature's past up to a tick.",
            BranchParams,
            |s, p| run(s, "branch", args(&p))
        ),
        tool!(
            "gen.advance",
            "gen",
            "Advance a creature's simulated time by appending a time_advance event.",
            AdvanceParams,
            |s, p| run(s, "advance", args(&p))
        ),
        tool!(
            "gen.event_append",
            "gen",
            "Validate and apply developmental events to a creature (the generator's `event.apply`). Give events inline or as a file.",
            EventAppendParams,
            |s, p| run(s, "event.apply", args(&p))
        ),
        tool!(
            "gen.species_list",
            "gen",
            "List the known species: the built-in ones and `<name>.json` files in the species directory under the asset root.",
            NoArgs,
            |s, _| run(s, "species.list", json!({}))
        ),
        tool!(
            "gen.reset",
            "gen",
            "Drop the generator session: every creature held in its memory is released. The next `gen.*` call starts from an empty session.",
            NoParams,
            |s, _| {
                s.generator.reset();
                Ok(json!({"reset": true}))
            }
        ),
    ]
}
