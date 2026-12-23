//! The command layer: one registry of typed, self-describing commands that
//! the CLI, the `ontogen serve` service and the studio all execute through
//! [`execute`]. There is no second implementation of any operation.

mod behaviour_cmds;
pub(crate) mod capture_cmds;
mod critique_cmds;
pub(crate) mod deform_cmds;
mod design_cmds;
mod eval_cmds;
pub(crate) mod eval_form_cmds;
mod graph_cmds;
mod graph_cover_cmds;
mod graph_doc_cmds;
mod graph_support;
pub(crate) mod handlers;
pub(crate) mod headform_cmds;
mod motion_bake_cmds;
mod motion_cmds;
mod motion_collide_cmds;
mod motion_compare_cmds;
pub(crate) mod motion_compose;
mod motion_composite_cmds;
mod motion_contact_cmds;
mod motion_critique_cmds;
mod motion_diag_cmds;
mod motion_frame_cmds;
pub(crate) mod motion_obs;
mod motion_observe_cmds;
pub(crate) mod motion_plot;
pub(crate) mod motion_render;
mod motion_revise_cmds;
mod motion_sheet_cmds;
pub(crate) mod motion_support;
pub(crate) mod motion_time;
mod motion_vocab;
mod perform_cmds;
mod perform_demo;
mod perform_draw;
mod perform_run;
mod perform_wire;
mod pose_cmds;
pub(crate) mod pose_support;
pub(crate) mod reference_cmds;
mod relate_analysis;
mod relate_author_cmds;
mod relate_cmds;
mod relate_state;
pub(crate) mod render_cmds;
mod repertoire_cmds;
mod stage_cmds;
mod sweep_cmds;

use crate::session::Session;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::panic::AssertUnwindSafe;
use std::time::Instant;
use thrum_gen_core::{OntogenError, Result, GENERATOR_VERSION};

/// Parameter type, used for coercion, validation and schema discovery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ty {
    Str,
    /// A file-system path (or `mem:` / `live:` handle where a creature is expected).
    Path,
    U64,
    F64,
    Bool,
    Enum(&'static [&'static str]),
    /// Any JSON value (object or array). On the command line: a JSON string.
    Json,
    /// List of strings. On the command line: comma-separated, or a JSON array when it starts with `[`.
    List,
    /// List of numbers. On the command line: comma-separated, or a JSON array when it starts with `[`.
    Numbers,
}

#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub ty: Ty,
    pub required: bool,
    /// Default value, as the command-line string. `Params::build` applies it to an absent parameter.
    pub default: Option<&'static str>,
    pub help: &'static str,
    /// Name of a data contract the value must follow, shown as `$ref` in the schema.
    pub schema_ref: Option<&'static str>,
}

pub const fn req(name: &'static str, ty: Ty, help: &'static str) -> ParamSpec {
    ParamSpec { name, ty, required: true, default: None, help, schema_ref: None }
}
pub const fn opt(name: &'static str, ty: Ty, help: &'static str) -> ParamSpec {
    ParamSpec { name, ty, required: false, default: None, help, schema_ref: None }
}
pub const fn def(name: &'static str, ty: Ty, default: &'static str, help: &'static str) -> ParamSpec {
    ParamSpec { name, ty, required: false, default: Some(default), help, schema_ref: None }
}

impl ParamSpec {
    /// Declare that the value follows a named data contract.
    pub fn follows(mut self, schema_ref: &'static str) -> ParamSpec {
        self.schema_ref = Some(schema_ref);
        self
    }
}

pub type Handler = fn(&mut Session, &Params) -> Result<Value>;

pub struct CommandSpec {
    /// Dotted name; the CLI spells dots as spaces (`event.apply` → `ontogen event apply`).
    pub name: &'static str,
    pub summary: &'static str,
    pub params: Vec<ParamSpec>,
    /// Description of the `result` object.
    pub returns: &'static str,
    /// True when the command needs a Vulkan adapter.
    pub needs_gpu: bool,
    /// True when identical inputs always give an identical `result` (timings excluded).
    pub deterministic: bool,
    /// True when the command's effect lives only in the session unless `out` is given.
    pub stateful: bool,
    /// Groups of parameters of which at least one must be given.
    pub one_of: &'static [&'static [&'static str]],
    pub handler: Handler,
}

impl CommandSpec {
    /// A deterministic, stateless command that needs no GPU.
    pub fn new(name: &'static str, summary: &'static str, params: Vec<ParamSpec>, returns: &'static str, handler: Handler) -> CommandSpec {
        CommandSpec { name, summary, params, returns, needs_gpu: false, deterministic: true, stateful: false, one_of: &[], handler }
    }
    pub fn gpu(mut self) -> CommandSpec {
        self.needs_gpu = true;
        self
    }
    pub fn varying(mut self) -> CommandSpec {
        self.deterministic = false;
        self
    }
    pub fn stateful(mut self) -> CommandSpec {
        self.stateful = true;
        self
    }
    pub fn needs_one_of(mut self, groups: &'static [&'static [&'static str]]) -> CommandSpec {
        self.one_of = groups;
        self
    }
}

/// Every error code prefix. Branch on the full `code`; the prefix names the subsystem.
pub const ERROR_CODE_PREFIXES: &[&str] = &[
    "species.",
    "genome.",
    "event.",
    "phenotype.",
    "anatomy.",
    "mesh.",
    "rig.",
    "skin.",
    "animation.",
    "material.",
    "glb.",
    "package.",
    "gpu.",
    "render.",
    "shader.",
    "command.",
    "creature.",
    "contract.",
    "generator.",
    "replay.",
    "import.",
    "live.",
    "view.",
    "io.",
    // Codes raised by the command layer itself that docs/contracts.md does not list yet.
    "session.",
    "request.",
    "internal.",
    "watch.",
    "demo.",
    "art.",
    "breed.",
    "eval.",
    "qc.",
    "regress.",
    "validate.",
    "khronos.",
    // The authoring layer (docs/design-ir.md): the design, its revisions and their review.
    "design.",
    "revision.",
    "revise.",
    "profile.",
    "library.",
    "synth.",
    // The motion subsystem (docs/motion-api.md).
    "articulation.",
    "pose.",
    "deform.",
    "motion.",
    "plan.",
    "locomotion.",
    "observe.",
    "binding.",
    // The performer (docs/performer.md).
    "graph.",
    "relate.",
    "perform.",
    "repertoire.",
    "intent.",
];

/// The data contracts, as (key, published path, schema text).
const DATA_SCHEMAS: &[(&str, &str, &str)] = &[
    ("species", "assets/gen/schemas/species.schema.json", include_str!("../../../../assets/gen/schemas/species.schema.json")),
    ("event", "assets/gen/schemas/event.schema.json", include_str!("../../../../assets/gen/schemas/event.schema.json")),
    ("creature", "assets/gen/schemas/creature.schema.json", include_str!("../../../../assets/gen/schemas/creature.schema.json")),
    ("package_manifest", "assets/gen/schemas/package-manifest.schema.json", include_str!("../../../../assets/gen/schemas/package-manifest.schema.json")),
];

/// The schema files written into an interchange package: (file name, text).
pub(crate) fn schema_files() -> Vec<(String, String)> {
    DATA_SCHEMAS.iter().map(|(_, path, text)| (path.rsplit('/').next().unwrap_or(path).to_string(), (*text).to_string())).collect()
}

fn data_schemas() -> Result<Value> {
    let mut out = Map::new();
    for (key, path, text) in DATA_SCHEMAS {
        out.insert((*key).to_string(), json!({ "path": path, "schema": serde_json::from_str::<Value>(text)? }));
    }
    Ok(Value::Object(out))
}

/// Every command, in a stable order.
pub fn registry() -> Vec<CommandSpec> {
    let mut all = handlers::specs();
    all.extend(render_cmds::specs());
    all.extend(capture_cmds::specs());
    all.extend(reference_cmds::specs());
    all.extend(headform_cmds::specs());
    all.extend(critique_cmds::specs());
    all.extend(design_cmds::specs());
    all.extend(sweep_cmds::specs());
    all.extend(behaviour_cmds::specs());
    all.extend(eval_cmds::specs());
    all.extend(pose_cmds::specs());
    all.extend(graph_cmds::specs());
    all.extend(graph_doc_cmds::specs());
    all.extend(graph_cover_cmds::specs());
    all.extend(relate_cmds::specs());
    all.extend(relate_author_cmds::specs());
    all.extend(stage_cmds::specs());
    all.extend(deform_cmds::specs());
    all.extend(motion_vocab::specs());
    all.extend(motion_cmds::specs());
    all.extend(motion_revise_cmds::specs());
    all.extend(motion_frame_cmds::specs());
    all.extend(motion_sheet_cmds::specs());
    all.extend(motion_observe_cmds::specs());
    all.extend(motion_contact_cmds::specs());
    all.extend(motion_diag_cmds::specs());
    all.extend(motion_collide_cmds::specs());
    all.extend(motion_critique_cmds::specs());
    all.extend(motion_compare_cmds::specs());
    all.extend(motion_composite_cmds::specs());
    all.extend(motion_bake_cmds::specs());
    all.extend(repertoire_cmds::specs());
    all.extend(perform_cmds::specs());
    all.extend(perform_demo::specs());
    all.extend(eval_form_cmds::specs());
    all.push(crate::demo::spec());
    all.push(CommandSpec::new(
        "commands",
        "List every command with its one-line summary.",
        vec![],
        "`commands`: array of {name, cli, summary, needs_gpu, deterministic, stateful}.",
        |_, _| {
            Ok(json!({ "commands": registry().iter().map(|c| json!({
                "name": c.name, "cli": cli_name(c.name), "summary": c.summary,
                "needs_gpu": c.needs_gpu, "deterministic": c.deterministic, "stateful": c.stateful,
            })).collect::<Vec<_>>() }))
        },
    ));
    all.push(CommandSpec::new(
        "schema",
        "Describe commands: parameters, types, constraints and results, as JSON Schema.",
        vec![opt("command", Ty::Str, "Command to describe; omit for all commands plus the request/response envelope.")],
        "`commands`: array of {name, cli, summary, params (JSON Schema), returns, needs_gpu, deterministic, stateful, one_of}; `envelope`: request/response schema; `data_schemas`: {name: {path, schema}} for the species, event, creature and package-manifest contracts; `error_code_prefixes`.",
        |_, p| {
            let all = registry();
            let wanted = p.str("command");
            let list: Vec<Value> = all.iter().filter(|c| wanted.is_none_or(|w| w == c.name || w == cli_name(c.name))).map(describe).collect();
            if list.is_empty() {
                return Err(unknown_command(wanted.unwrap_or_default()));
            }
            Ok(json!({ "commands": list, "envelope": envelope_schema(), "data_schemas": data_schemas()?, "error_code_prefixes": ERROR_CODE_PREFIXES }))
        },
    ));
    all
}

/// The optional `art` parameter of commands that derive geometry, textures or clips.
pub fn art_param() -> ParamSpec {
    opt("art", Ty::Str, "Art direction for this call only: `default`, a name looked up as <name>.json in the art directories (examples/art), or a path to an art .json file. Omit to use the session's art direction (see `art show`).")
}

/// Run `f` with the call's `art` parameter, when given, as the session's art direction; the
/// session's own art direction is back in force afterwards.
pub(crate) fn with_call_art<T>(session: &mut Session, p: &Params, f: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
    match p.str("art") {
        None => f(session),
        Some(name) => {
            let loaded = session.load_art(name)?;
            session.with_art(Some(loaded.art), f)
        }
    }
}

pub fn cli_name(name: &str) -> String {
    name.replace('.', " ")
}

fn unknown_command(name: &str) -> OntogenError {
    let names: Vec<&str> = registry().iter().map(|c| c.name).collect();
    OntogenError::new("command.unknown", format!("unknown command `{name}`")).subject(name).hint(format!("commands: {}", names.join(", ")))
}

fn ty_schema(ty: Ty) -> Value {
    match ty {
        Ty::Str => json!({"type": "string"}),
        Ty::Path => json!({"type": "string", "format": "path"}),
        Ty::U64 => json!({"type": "integer", "minimum": 0}),
        Ty::F64 => json!({"type": "number"}),
        Ty::Bool => json!({"type": "boolean"}),
        Ty::Enum(values) => json!({"type": "string", "enum": values}),
        Ty::Json => json!({}),
        Ty::List => json!({"type": "array", "items": {"type": "string"}}),
        Ty::Numbers => json!({"type": "array", "items": {"type": "number"}}),
    }
}

/// The parameter's default, coerced to its type.
fn default_value(p: &ParamSpec) -> Option<Value> {
    p.default.map(|d| coerce(p, &Value::String(d.to_string())).unwrap_or_else(|_| json!(d)))
}

/// JSON description of one command, including a JSON Schema for its parameters.
pub fn describe(c: &CommandSpec) -> Value {
    let mut props = Map::new();
    let mut required = Vec::new();
    for p in &c.params {
        let mut s = ty_schema(p.ty);
        if let Some(obj) = s.as_object_mut() {
            obj.insert("description".into(), json!(p.help));
            if let Some(r) = p.schema_ref {
                obj.insert("$ref".into(), json!(r));
            }
            if let Some(d) = default_value(p) {
                obj.insert("default".into(), d);
            }
        }
        props.insert(p.name.to_string(), s);
        if p.required {
            required.push(p.name);
        }
    }
    json!({
        "name": c.name,
        "cli": format!("ontogen {}", cli_name(c.name)),
        "summary": c.summary,
        "params": { "type": "object", "properties": props, "required": required, "additionalProperties": false },
        "one_of": c.one_of,
        "returns": c.returns,
        "needs_gpu": c.needs_gpu,
        "deterministic": c.deterministic,
        "stateful": c.stateful,
    })
}

fn envelope_schema() -> Value {
    json!({
        "transport": "newline-delimited JSON: one request object per line on stdin, one response object per line on stdout, in request order",
        "request": { "type": "object", "required": ["command"], "properties": {
            "id": { "description": "Any JSON value; echoed back unchanged in the response." },
            "command": { "type": "string" },
            "params": { "type": "object" } } },
        "response": { "type": "object", "required": ["id", "ok", "command", "meta"], "properties": {
            "id": {}, "ok": { "type": "boolean" }, "command": { "type": "string" },
            "result": { "description": "Present when ok is true." },
            "error": { "description": "Present when ok is false.", "type": "object", "required": ["code", "message"], "properties": {
                "code": { "type": "string", "description": "Stable dotted identifier to branch on." },
                "message": { "type": "string" }, "subjects": { "type": "array", "items": { "type": "string" } },
                "hint": { "type": "string" }, "diagnostics": { "type": "array" } } },
            "meta": { "type": "object", "properties": {
                "elapsed_ms": { "type": "number" }, "generator": { "type": "string" }, "build": { "type": "string" },
                "check_failed": { "type": "boolean", "description": "True when the command succeeded but its result reports a failed check: `valid`, `passed` or `verified` is false. The CLI exits with status 3." } } } } },
        "special_commands": {
            "shutdown": {
                "description": "Service only, not in the registry. Ends the service after answering; end of input does the same.",
                "request": { "command": "shutdown" },
                "response": "{ok: true, command: \"shutdown\", result: {handled: <number of requests answered including this one>}}"
            }
        },
        "request_errors": "A line that is not a valid request object, or is not valid UTF-8, gets an ok=false response with code `request.invalid`.",
    })
}

fn type_error(p: &ParamSpec, v: &Value, expected: &str) -> OntogenError {
    OntogenError::new("command.invalid_param", format!("parameter `{}` must be {expected}, got `{v}`", p.name)).subject(p.name).hint(p.help)
}

fn bad_json(p: &ParamSpec, what: &str, e: &serde_json::Error) -> OntogenError {
    OntogenError::new("command.invalid_param", format!("parameter `{}` looks like {what} but does not parse: {e}", p.name)).subject(p.name).hint(p.help)
}

fn looks_like_json(s: &str, open: char) -> bool {
    s.trim_start().starts_with(open)
}

/// Coerce a raw value (possibly a command-line string) to the parameter's type.
fn coerce(p: &ParamSpec, v: &Value) -> Result<Value> {
    Ok(match (p.ty, v) {
        (Ty::Str | Ty::Path, Value::String(_)) => v.clone(),
        (Ty::Str | Ty::Path, Value::Number(n)) => Value::String(n.to_string()),
        (Ty::U64, Value::Number(n)) if n.is_u64() => v.clone(),
        (Ty::U64, Value::String(s)) => json!(s.trim().parse::<u64>().map_err(|_| type_error(p, v, "a non-negative integer"))?),
        (Ty::F64, Value::Number(_)) => v.clone(),
        (Ty::F64, Value::String(s)) => {
            let f = s.trim().parse::<f64>().map_err(|_| type_error(p, v, "a number"))?;
            if !f.is_finite() {
                return Err(type_error(p, v, "a finite number"));
            }
            json!(f)
        }
        (Ty::Bool, Value::Bool(_)) => v.clone(),
        (Ty::Bool, Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => json!(true),
            "false" | "0" | "no" => json!(false),
            _ => return Err(type_error(p, v, "a boolean (true, false, yes, no, 1 or 0)")),
        },
        (Ty::Enum(values), Value::String(s)) => {
            let norm = s.replace('_', "-");
            match values.iter().find(|x| x.replace('_', "-") == norm) {
                Some(x) => json!(x),
                None => return Err(type_error(p, v, &format!("one of {}", values.join(", ")))),
            }
        }
        (Ty::Json, Value::String(s)) => {
            if looks_like_json(s, '{') || looks_like_json(s, '[') {
                serde_json::from_str::<Value>(s).map_err(|e| bad_json(p, "JSON", &e))?
            } else {
                match serde_json::from_str::<Value>(s) {
                    Ok(parsed @ (Value::Object(_) | Value::Array(_))) => parsed,
                    _ => v.clone(),
                }
            }
        }
        (Ty::Json, _) => v.clone(),
        (Ty::List, Value::Array(a)) => {
            json!(a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>())
        }
        (Ty::List | Ty::Numbers, Value::String(s)) if looks_like_json(s, '[') => {
            let parsed = serde_json::from_str::<Value>(s).map_err(|e| bad_json(p, "a JSON array", &e))?;
            if !parsed.is_array() {
                return Err(type_error(p, v, "a JSON array"));
            }
            coerce(p, &parsed)?
        }
        (Ty::List, Value::String(s)) => json!(s.split(',').map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>()),
        (Ty::Numbers, Value::Array(a)) => {
            if !a.iter().all(|x| x.as_f64().is_some_and(f64::is_finite)) {
                return Err(type_error(p, v, "a list of numbers"));
            }
            v.clone()
        }
        (Ty::Numbers, Value::String(s)) => {
            let nums: std::result::Result<Vec<f64>, _> = s.split(',').map(|x| x.trim().parse::<f64>()).collect();
            json!(nums.map_err(|_| type_error(p, v, "comma-separated numbers"))?)
        }
        (Ty::Numbers, Value::Number(_)) => json!([v]),
        (Ty::Str | Ty::Path, _) => return Err(type_error(p, v, "a string")),
        (Ty::U64, _) => return Err(type_error(p, v, "a non-negative integer")),
        (Ty::F64, _) => return Err(type_error(p, v, "a number")),
        (Ty::Bool, _) => return Err(type_error(p, v, "a boolean")),
        (Ty::Enum(values), _) => return Err(type_error(p, v, &format!("one of {}", values.join(", ")))),
        (Ty::List, _) => return Err(type_error(p, v, "a list of strings")),
        (Ty::Numbers, _) => return Err(type_error(p, v, "a list of numbers")),
    })
}

/// Validated, type-coerced parameters of one command invocation.
pub struct Params {
    map: Map<String, Value>,
}

impl Params {
    /// Check `raw` against the command's parameter specs: unknown names, missing required
    /// parameters and wrong types are structured errors. Every absent parameter that declares a
    /// default receives it, and every `one_of` group must have at least one member present.
    pub fn build(spec: &CommandSpec, raw: &Map<String, Value>) -> Result<Params> {
        let mut map = Map::new();
        for (k, v) in raw {
            let key = k.replace('-', "_");
            let p = spec.params.iter().find(|p| p.name == key).ok_or_else(|| {
                OntogenError::new("command.unknown_param", format!("command `{}` has no parameter `{k}`", spec.name))
                    .subject(k.clone())
                    .hint(format!("parameters: {}", spec.params.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")))
            })?;
            if v.is_null() {
                continue;
            }
            map.insert(key, coerce(p, v)?);
        }
        for p in &spec.params {
            if p.required && !map.contains_key(p.name) {
                return Err(OntogenError::new("command.missing_param", format!("command `{}` requires parameter `{}`", spec.name, p.name))
                    .subject(p.name)
                    .hint(p.help));
            }
        }
        for group in spec.one_of {
            if !group.iter().any(|name| map.contains_key(*name)) {
                return Err(OntogenError::new("command.missing_param", format!("command `{}` needs at least one of: {}", spec.name, group.join(", ")))
                    .subjects(group.iter().copied()));
            }
        }
        for p in &spec.params {
            if !map.contains_key(p.name) {
                if let Some(d) = default_value(p) {
                    map.insert(p.name.to_string(), d);
                }
            }
        }
        Ok(Params { map })
    }

    pub fn has(&self, name: &str) -> bool {
        self.map.contains_key(name)
    }
    pub fn str(&self, name: &str) -> Option<&str> {
        self.map.get(name).and_then(Value::as_str)
    }
    /// Required string (presence is guaranteed by `build` for required parameters).
    pub fn need(&self, name: &str) -> Result<&str> {
        self.str(name).ok_or_else(|| OntogenError::new("command.missing_param", format!("parameter `{name}` is required")).subject(name))
    }
    pub fn u64(&self, name: &str) -> Option<u64> {
        self.map.get(name).and_then(Value::as_u64)
    }
    /// An integer parameter that must lie in `lo..=hi`; `Ok(None)` when absent.
    pub fn ranged(&self, name: &str, lo: u64, hi: u64) -> Result<Option<u64>> {
        match self.u64(name) {
            Some(v) if v < lo || v > hi => {
                Err(OntogenError::new("command.invalid_param", format!("parameter `{name}` must be between {lo} and {hi}, got {v}"))
                    .subject(name)
                    .hint(format!("allowed range: {lo}..={hi}")))
            }
            other => Ok(other),
        }
    }
    pub fn f64(&self, name: &str) -> Option<f64> {
        self.map.get(name).and_then(Value::as_f64)
    }
    pub fn f32(&self, name: &str) -> Option<f32> {
        self.f64(name).map(|v| v as f32)
    }
    pub fn flag(&self, name: &str) -> bool {
        self.map.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn bool_or(&self, name: &str, default: bool) -> bool {
        self.map.get(name).and_then(Value::as_bool).unwrap_or(default)
    }
    pub fn json(&self, name: &str) -> Option<&Value> {
        self.map.get(name)
    }
    pub fn list(&self, name: &str) -> Option<Vec<String>> {
        self.map
            .get(name)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string).or_else(|| v.is_object().then(|| v.to_string()))).collect())
    }
    pub fn numbers(&self, name: &str) -> Option<Vec<f32>> {
        self.map.get(name).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect())
    }
    /// Exactly three numbers, or a structured error.
    pub fn vec3(&self, name: &str) -> Result<Option<[f32; 3]>> {
        match self.numbers(name) {
            None => Ok(None),
            Some(v) if v.len() == 3 => Ok(Some([v[0], v[1], v[2]])),
            Some(v) => Err(OntogenError::new("command.invalid_param", format!("parameter `{name}` needs exactly 3 numbers, got {}", v.len())).subject(name)),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CommandRequest {
    /// Correlation id, echoed back unchanged.
    #[serde(default)]
    pub id: Value,
    pub command: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResponseMeta {
    pub elapsed_ms: f64,
    pub generator: String,
    pub build: String,
    /// True when the command succeeded but its result reports a failed check.
    #[serde(default)]
    pub check_failed: bool,
}

fn response_meta(elapsed_ms: f64, check_failed: bool) -> ResponseMeta {
    ResponseMeta { elapsed_ms, generator: GENERATOR_VERSION.to_string(), build: crate::creature::BUILD.to_string(), check_failed }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandResponse {
    pub id: Value,
    pub ok: bool,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<OntogenError>,
    pub meta: ResponseMeta,
}

/// True when a result says the thing it checked is bad: `valid`, `passed` or `verified` is `false`.
fn reports_failed_check(result: &Value) -> bool {
    ["valid", "passed", "verified"].iter().any(|key| result.get(*key) == Some(&Value::Bool(false)))
}

fn panic_error(payload: &(dyn std::any::Any + Send)) -> OntogenError {
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a command handler panicked".to_string());
    OntogenError::new("internal.panic", message).hint("this is a defect in ontogen; the session is still usable, but the command's effects may be partial")
}

/// Run `f`, turning a panic into an `internal.panic` error so a long-lived service survives it.
fn guarded(f: impl FnOnce() -> Result<Value>) -> Result<Value> {
    std::panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|payload| Err(panic_error(payload.as_ref())))
}

/// Execute one command against a session. Never panics on bad input: every failure is a structured
/// error, and a panic inside a handler becomes an `internal.panic` error.
pub fn execute(session: &mut Session, request: CommandRequest) -> CommandResponse {
    let start = Instant::now();
    let name = request.command.replace(' ', ".");
    let outcome = guarded(|| {
        let all = registry();
        let spec = all.iter().find(|c| c.name == name).ok_or_else(|| unknown_command(&request.command))?;
        let params = Params::build(spec, &request.params)?;
        (spec.handler)(session, &params)
    });
    let elapsed_ms = (start.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    match outcome {
        Ok(result) => {
            let meta = response_meta(elapsed_ms, reports_failed_check(&result));
            CommandResponse { id: request.id, ok: true, command: name, result: Some(result), error: None, meta }
        }
        Err(error) => CommandResponse { id: request.id, ok: false, command: name, result: None, error: Some(error), meta: response_meta(elapsed_ms, false) },
    }
}

/// Run a command and return its result, for callers composing commands in-process (demo, studio).
pub fn run(session: &mut Session, command: &str, params: Value) -> Result<Value> {
    let params = match params {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        other => return Err(OntogenError::new("command.invalid_params", format!("params must be an object, got `{other}`"))),
    };
    let response = execute(session, CommandRequest { id: Value::Null, command: command.to_string(), params });
    match (response.result, response.error) {
        (Some(r), _) => Ok(r),
        (None, Some(e)) => Err(e),
        (None, None) => Err(OntogenError::new("command.no_result", "command returned neither a result nor an error")),
    }
}

fn invalid_request(id: Value, message: String) -> CommandResponse {
    CommandResponse {
        id,
        ok: false,
        command: String::new(),
        result: None,
        error: Some(
            OntogenError::new("request.invalid", message)
                .hint("send one UTF-8 JSON object per line: {\"id\": 1, \"command\": \"generate\", \"params\": {...}}; `schema` describes every command"),
        ),
        meta: response_meta(0.0, false),
    }
}

/// Serve newline-delimited JSON requests from `input`, writing one response line per request to `output`.
/// Returns the number of requests handled. A `shutdown` command ends the loop. A line that is not
/// valid UTF-8 gets a `request.invalid` response; the service keeps running.
pub fn serve<R: std::io::BufRead, W: std::io::Write>(session: &mut Session, mut input: R, mut output: W) -> std::io::Result<u64> {
    let mut handled = 0;
    let mut raw = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        let utf8_ok = std::str::from_utf8(&raw).is_ok();
        let line = String::from_utf8_lossy(&raw).into_owned();
        if line.trim().is_empty() {
            continue;
        }
        handled += 1;
        let id_of = |line: &str| serde_json::from_str::<Value>(line).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null);
        let response = if !utf8_ok {
            invalid_request(id_of(&line), "request line is not valid UTF-8".to_string())
        } else {
            match serde_json::from_str::<CommandRequest>(&line) {
                Ok(request) => {
                    if request.command == "shutdown" {
                        let r = CommandResponse {
                            id: request.id,
                            ok: true,
                            command: "shutdown".into(),
                            result: Some(json!({ "handled": handled })),
                            error: None,
                            meta: response_meta(0.0, false),
                        };
                        writeln!(output, "{}", serde_json::to_string(&r).unwrap_or_default())?;
                        output.flush()?;
                        break;
                    }
                    execute(session, request)
                }
                Err(e) => invalid_request(id_of(&line), format!("request is not a valid JSON command object: {e}")),
            }
        };
        writeln!(output, "{}", serde_json::to_string(&response).unwrap_or_default())?;
        output.flush()?;
    }
    Ok(handled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_handler_becomes_an_internal_panic_error_carrying_the_message() {
        let formatted = guarded(|| panic!("boom {}", 1)).unwrap_err();
        assert_eq!((formatted.code.as_str(), formatted.message.as_str()), ("internal.panic", "boom 1"));
        let literal = guarded(|| panic!("static message")).unwrap_err();
        assert_eq!((literal.code.as_str(), literal.message.as_str()), ("internal.panic", "static message"));
        assert_eq!(guarded(|| Ok(json!(1))).unwrap(), json!(1));
    }
}
