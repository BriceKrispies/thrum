//! `motion.vocabulary`: what the authoring language offers, from the libraries and tables of the
//! build, as one digest (docs/motion-api.md section 3).

use super::motion_support::{detail_params, tidy};
use super::{opt, CommandSpec, Params, Ty};
use crate::session::Session;
use serde_json::{json, Value};
use thrum_gen_core::{OntogenError, Result};
use thrum_gen_motion::{CYCLES, GESTURES};

/// Every op: name, group, whether it is a verb (its edit is computed from the state), and its
/// fields with whether each is required. Kept next to the `MotionOp` enum it describes; a test
/// checks that every name is an op the enum accepts.
pub(crate) type OpRow = (&'static str, &'static str, bool, &'static [(&'static str, bool)]);

pub(crate) const OPS: &[OpRow] = &[
    ("set_brief", "Intent", false, &[("brief", true)]),
    ("set_quality", "Intent", false, &[("quality", true), ("value", false)]),
    ("set_read_target", "Intent", false, &[("target", true)]),
    ("remove_read_target", "Intent", false, &[("target", true)]),
    ("set_shot_camera", "Intent", false, &[("camera", false)]),
    ("add_arc", "Intent", false, &[("arc", true)]),
    ("remove_arc", "Intent", false, &[("arc", true)]),
    ("set_beat", "Time", false, &[("beat", true), ("duration", false), ("label", false), ("purpose", false), ("emotion", false), ("warp", false)]),
    ("set_beat_style", "Time", false, &[("beat", true), ("key", true), ("value", false)]),
    ("set_timing", "Time", false, &[("fps", false), ("snap", false), ("looping", false)]),
    ("insert_beat", "Time", false, &[("after", false), ("beat", true)]),
    ("remove_beat", "Time", false, &[("beat", true)]),
    ("split_beat", "Time", true, &[("beat", true), ("at", true)]),
    ("insert_time", "Time", true, &[("at", true), ("seconds", true)]),
    ("retime_range", "Time", true, &[("from", true), ("to", true), ("duration", true)]),
    ("add_layer", "Layers", false, &[("layer", true), ("above", false), ("below", false)]),
    ("remove_layer", "Layers", false, &[("layer", true)]),
    (
        "set_layer",
        "Layers",
        false,
        &[("layer", true), ("label", false), ("mode", false), ("level", false), ("mask", false), ("weight", false), ("mute", false), ("style_exempt", false)],
    ),
    ("move_layer", "Layers", false, &[("layer", true), ("above", false)]),
    ("add_source", "Sources", false, &[("layer", true), ("source", true)]),
    ("remove_source", "Sources", false, &[("source", true)]),
    ("set_source_span", "Sources", false, &[("source", true), ("span", false), ("blend_in", false), ("blend_out", false)]),
    ("set_source_param", "Sources", false, &[("source", true), ("param", true), ("value", true)]),
    ("set_cycle_suppress", "Sources", false, &[("source", true), ("suppress", true)]),
    ("realise_gesture", "Sources", true, &[("source", true)]),
    ("add_pose", "Poses", false, &[("source", true), ("key", true)]),
    ("remove_pose", "Poses", false, &[("source", true), ("pose", true)]),
    ("move_pose", "Poses", false, &[("source", true), ("pose", true), ("at", true)]),
    ("set_pose_values", "Poses", false, &[("source", true), ("pose", true), ("values", true), ("remove", false)]),
    ("scale_pose", "Poses", true, &[("source", true), ("pose", true), ("channels", false), ("factor", true), ("about", false)]),
    ("set_pose_interp", "Poses", false, &[("source", true), ("pose", true), ("interp", false), ("channel_interp", false)]),
    ("set_pose_offsets", "Poses", false, &[("source", true), ("pose", true), ("offsets", true)]),
    ("set_pose_goals", "Poses", false, &[("source", true), ("pose", true), ("goals", true)]),
    ("set_pose_base", "Poses", false, &[("source", true), ("pose", true), ("base", false)]),
    ("set_pose_reference", "Poses", false, &[("source", true), ("reference", false)]),
    ("apply_pose", "Poses", true, &[("library", true), ("name", true), ("source", true), ("at", true), ("mask", false), ("weight", true), ("values", true)]),
    ("set_key", "Keys", false, &[("source", true), ("channel", true), ("key", true)]),
    ("remove_key", "Keys", false, &[("source", true), ("channel", true), ("at", true)]),
    ("shift_keys", "Keys", true, &[("source", true), ("channels", true), ("seconds", true)]),
    ("scale_keys", "Keys", true, &[("source", true), ("channels", true), ("factor", true), ("about", false)]),
    ("set_track", "Keys", false, &[("source", true), ("channel", true), ("track", false)]),
    ("key_from_eval", "Keys", true, &[("source", true), ("at", true), ("channels", true)]),
    ("add_anticipation", "Animator verbs", true, &[("source", true), ("before", true), ("depth", true), ("lead", true)]),
    ("add_overshoot", "Animator verbs", true, &[("source", true), ("after", true), ("amount", true), ("settle", true)]),
    ("add_hold", "Animator verbs", true, &[("source", true), ("pose", true), ("seconds", true), ("drift", true), ("ease", true)]),
    ("add_breakdown", "Animator verbs", true, &[("source", true), ("between", true), ("at", true), ("favour", true), ("lead", false), ("push", false)]),
    ("offset_part", "Animator verbs", true, &[("source", true), ("channels", true), ("seconds", true)]),
    ("mirror_pose", "Animator verbs", true, &[("source", true), ("pose", true), ("new_id", false), ("at", false), ("signs", false)]),
    ("copy_pose", "Animator verbs", true, &[("source", true), ("from", true), ("to", false), ("new_id", false), ("at", false)]),
    ("realise_attitude", "Animator verbs", true, &[("source", true), ("pose", true)]),
    ("add_constraint", "Constraints", false, &[("constraint", true)]),
    ("remove_constraint", "Constraints", false, &[("constraint", true)]),
    ("set_constraint", "Constraints", false, &[("constraint", true)]),
    ("add_dynamic", "Dynamics", false, &[("dynamic", true)]),
    ("remove_dynamic", "Dynamics", false, &[("dynamic", true)]),
    ("set_dynamic", "Dynamics", false, &[("dynamic", true)]),
    ("bake_dynamic", "Dynamics", true, &[("dynamic", true), ("layer", true)]),
    ("set_style", "Style", false, &[("key", true), ("value", false)]),
    ("apply_style", "Style", false, &[("style", true)]),
    ("set_limit_policy", "Policies", false, &[("policy", true)]),
    ("remove_limit_policy", "Policies", false, &[("policy", true)]),
    ("add_exception", "Policies", false, &[("exception", true)]),
    ("remove_exception", "Policies", false, &[("exception", true)]),
    ("set_path", "Locomotion", false, &[("source", true), ("path", true)]),
    ("set_speed", "Locomotion", false, &[("source", true), ("speed", true)]),
    ("set_gait_param", "Locomotion", false, &[("source", true), ("param", true), ("value", false)]),
    ("set_facing", "Locomotion", false, &[("source", true), ("facing", true), ("turn_rate", false)]),
    ("pin_footfall", "Locomotion", false, &[("source", true), ("support", true), ("index", true), ("position", false), ("time", false), ("hold_until", false)]),
    ("unpin_footfall", "Locomotion", false, &[("source", true), ("support", true), ("index", true)]),
    ("add_step", "Steps and leaps", false, &[("source", true), ("step", true)]),
    ("set_step", "Steps and leaps", false, &[("source", true), ("step", true)]),
    ("remove_step", "Steps and leaps", false, &[("source", true), ("step", true)]),
    (
        "set_leap",
        "Steps and leaps",
        false,
        &[
            ("source", true),
            ("takeoff", false),
            ("landing", false),
            ("apex", false),
            ("hang", false),
            ("push", false),
            ("land", false),
            ("tuck", false),
            ("settle", false),
        ],
    ),
    ("set_scene", "Scene", false, &[("scene", true)]),
    ("set_target", "Scene", false, &[("target", true)]),
    ("add_target_key", "Scene", false, &[("target", true), ("key", true)]),
    ("set_start", "Scene", false, &[("start", true)]),
    ("set_binding", "Binding", false, &[("binding", true)]),
    ("rollback", "History", false, &[("to", true)]),
    ("patch", "Escape hatch", false, &[("path", true), ("value", true)]),
];

const TOPICS: &[&str] = &["sources", "cycles", "gestures", "style", "constraints", "exceptions", "ops", "validators", "curves", "time"];

/// Source kinds with their fields: name, type, required.
type FieldRow = (&'static str, &'static str, bool);

const SOURCES: &[(&str, &[FieldRow])] = &[
    (
        "poses",
        &[
            ("id", "slug", true),
            ("span", "Span|null", false),
            ("blend_in", "seconds", false),
            ("blend_out", "seconds", false),
            ("reference", "pose id", false),
            ("keys", "[PoseKey]", true),
        ],
    ),
    (
        "keys",
        &[
            ("id", "slug", true),
            ("span", "Span|null", false),
            ("blend_in", "seconds", false),
            ("blend_out", "seconds", false),
            ("tracks", "{channel: Track}", true),
        ],
    ),
    (
        "cycle",
        &[
            ("id", "slug", true),
            ("span", "Span|null", false),
            ("blend_in", "seconds", false),
            ("blend_out", "seconds", false),
            ("cycle", "cycle name", true),
            ("params", "{name: ParamValue}", true),
            ("channels", "[pattern]", false),
            ("suppress", "[Span]", false),
            ("seed", "u64", false),
        ],
    ),
    (
        "gesture",
        &[
            ("id", "slug", true),
            ("at", "TimeRef", true),
            ("gesture", "gesture name", true),
            ("duration", "seconds", true),
            ("target", "TargetRef|null", false),
            ("params", "{name: number}", true),
        ],
    ),
    (
        "locomotion",
        &[
            ("id", "slug", true),
            ("span", "Span|null", false),
            ("from", "TimeRef|null", false),
            ("mode", "auto or a mode name", true),
            ("path", "Path", true),
            ("speed", "SpeedProfile", true),
            ("facing", "Facing", false),
            ("turn_rate", "deg/s", false),
            ("gait", "{name: number}", true),
            ("pins", "[FootfallPin]", true),
            ("end", "EndState", true),
        ],
    ),
    ("steps", &[("id", "slug", true), ("steps", "[Step]", true)]),
    (
        "leap",
        &[
            ("id", "slug", true),
            ("takeoff", "TimeRef", true),
            ("landing", "Landing", true),
            ("apex", "len", true),
            ("hang", "number", true),
            ("push", "{pattern: seconds}", false),
            ("land", "{pattern: seconds}", false),
            ("tuck", "0..1", true),
            ("settle", "len", false),
        ],
    ),
    (
        "legacy",
        &[
            ("id", "slug", true),
            ("span", "Span|null", false),
            ("animation", "legacy animation", true),
            ("params", "{name: number}", true),
            ("emotion", "EmotionKey|null", false),
        ],
    ),
];

/// Gestures with their parameters and defaults beyond `amount` (1.0, scales every gesture), and one line of meaning.
type GestureRow = (&'static str, &'static [(&'static str, f64)], &'static str);

const GESTURE_PARAMS: &[GestureRow] = &[
    ("look", &[("yaw", 0.0), ("pitch", 0.0)], "Head and neck turn toward a direction (degrees, left positive); with a `target`, a look_at constraint instead."),
    ("glance", &[("yaw", 30.0), ("pitch", 0.0), ("hold", 0.25)], "A quick eye-led look and back."),
    ("double_take", &[("yaw", 30.0), ("pitch", 0.0), ("delay", 0.3)], "A partial look, back, a flinch, then the full look."),
    ("blink", &[], "One blink of both eyes."),
    ("head_tilt", &[("side", 1.0)], "The head rolls to a side; the ears answer."),
    ("nod", &[("count", 2.0)], "The head nods."),
    ("shake", &[("count", 2.0)], "The head shakes."),
    ("sniff", &[("count", 3.0), ("yaw", 0.0)], "Short sniffs with the nose and head."),
    ("flinch", &[("away_deg", 180.0)], "A start away from a direction: tuck, shift, ears and lids."),
    ("crouch", &[("hold", -1.0)], "Lower the body; `hold` defaults to 0.3 of the duration (-1 here)."),
    ("hop", &[("distance", 1.0), ("direction_deg", 0.0), ("height", 0.6), ("hang", 1.0)], "A leap with anticipation and landing; travels."),
    ("ear_flick", &[("side", 0.0)], "An ear flicks."),
    ("ear_perk", &[("side", 0.0)], "Ears lift."),
    ("ears_back", &[("side", 0.0)], "Ears go back and curl."),
    ("tail_tuck", &[], "The tail tucks."),
    ("tail_raise", &[], "The tail raises."),
    ("shake_off", &[], "A whole-body shake."),
    ("head_dip", &[], "The head dips with the eyes up."),
    ("weight_settle", &[], "The body settles under its weight."),
];

/// The default of a cycle parameter; every cycle's own table is in `thrum-gen-perform`.
fn cycle_default(cycle: &str, param: &str) -> f64 {
    match (cycle, param) {
        ("breathe", "rate") => 0.3,
        ("blink", "rate") => 0.25,
        ("blink", "duration") => 0.14,
        ("weight_shift", "period") => 4.0,
        ("ear_twitch", "rate") => 0.2,
        ("tail_idle", "rate") => 0.4,
        ("tail_wag", "rate") => 2.0,
        ("eye_dart", "rate") => 0.5,
        ("pant", "rate") => 2.5,
        ("shiver", "rate") => 11.0,
        ("undulate", "rate") => 1.0,
        ("undulate", "amplitude") => 0.5,
        ("noise", "frequency") => 0.5,
        _ => 1.0,
    }
}

fn cycle_writes(cycle: &str) -> &'static str {
    match cycle {
        "breathe" => "trunk bend, body:move.y, body squash, neck lift",
        "blink" => "face:blink.*",
        "weight_shift" => "body:move.x, supports",
        "ear_twitch" => "ear controls",
        "tail_idle" | "tail_wag" => "tail controls",
        "eye_dart" => "gaze:*",
        "pant" => "jaw and chest",
        "shiver" => "body and limbs",
        "undulate" => "the slither wave",
        _ => "the channels given in `channels`",
    }
}

fn cycle_style(cycle: &str) -> Option<&'static str> {
    match cycle {
        "breathe" | "weight_shift" | "ear_twitch" | "tail_idle" | "tail_wag" | "noise" => Some("energy"),
        "blink" => Some("blink.rate"),
        "eye_dart" => Some("gaze.steady"),
        _ => None,
    }
}

const CONSTRAINTS: &[(&str, &[&str], &str)] = &[
    ("plant", &["effector", "at"], "m"),
    ("reach", &["effector", "target", "offset"], "m"),
    ("look_at", &["target", "head_share", "eyes", "lead"], "deg"),
    ("keep", &["landmark", "space"], "m"),
    ("balance", &["margin"], "m"),
    ("aim", &["control", "target", "axis"], "deg"),
    ("level", &["control", "axes"], "deg"),
];

const EXCEPTIONS: &[&str] = &["hang_time", "over_compress", "break_limit", "slide", "penetrate", "imbalance", "snap", "stretch"];

fn style_rows(detail: &str) -> Vec<Value> {
    thrum_gen_motion::style_keys()
        .iter()
        .map(|k| {
            if detail == "summary" {
                json!(k.key)
            } else {
                json!({ "key": k.key, "neutral": k.neutral, "min": k.min, "max": if k.max.is_finite() { json!(k.max) } else { Value::Null },
                    "doc": k.doc, "moves_footfalls": k.moves_footfalls })
            }
        })
        .collect()
}

/// The channels a cycle or gesture writes on this body: a one-source performance compiled against it.
fn written_channels(s: &mut Session, p: &Params, source: Value) -> Option<Vec<String>> {
    let specs = super::registry();
    let spec = specs.iter().find(|c| c.name == "motion.new")?;
    let perf = json!({ "layers": [{ "id": "l", "label": "l", "mode": "base", "level": "primary", "mask": [], "sources": [source] }] });
    let map: serde_json::Map<String, Value> =
        json!({ "id": "vocab", "beats": [{ "id": "b", "duration": 2.0 }], "performance": perf, "dry": true }).as_object()?.clone();
    let np = Params::build(spec, &map).ok()?;
    let performance = super::motion_cmds::build_performance(&np).ok()?;
    let prep = super::motion_cmds::prep_of(s, p).ok()??;
    let select = thrum_gen_perform::Select::default();
    let compiled = super::motion_support::compile_cached(s, &prep, &performance, &select).ok()?;
    let decl = thrum_gen_observe::Declarations::new(&performance, &compiled.compiled).ok()?;
    Some(decl.sources.first()?.channels.clone())
}

fn vocabulary(s: &mut Session, p: &Params) -> Result<Value> {
    let detail = p.str("detail").unwrap_or("standard");
    let contains = p.str("contains").map(str::to_lowercase);
    let keep = |name: &str| contains.as_ref().is_none_or(|c| name.to_lowercase().contains(c.as_str()));
    let topics: Vec<String> = match p.list("topics") {
        Some(t) if !t.is_empty() => {
            if let Some(bad) = t.iter().find(|n| !TOPICS.contains(&n.as_str())) {
                return Err(OntogenError::new("command.invalid_param", format!("unknown topic `{bad}`"))
                    .subject("topics")
                    .hint(format!("topics: {}", TOPICS.join(", "))));
            }
            t
        }
        _ => TOPICS.iter().map(|s| (*s).to_string()).collect(),
    };
    let summary = detail == "summary";
    let mut out = serde_json::Map::new();
    for topic in &topics {
        let value = match topic.as_str() {
            "sources" => json!(SOURCES
                .iter()
                .filter(|(k, _)| keep(k))
                .map(|(k, f)| if summary { json!(k) } else { json!({ "kind": k, "fields": f.iter().map(|(n, t, r)| json!({ "name": n, "type": t, "required": r })).collect::<Vec<_>>() }) })
                .collect::<Vec<_>>()),
            "cycles" => {
                let mut rows = Vec::new();
                for c in CYCLES.iter().filter(|c| keep(c.name)) {
                    if summary {
                        rows.push(json!(c.name));
                        continue;
                    }
                    let mut row = json!({ "name": c.name, "params": c.params.iter().map(|n| json!({ "name": n, "default": cycle_default(c.name, n) })).collect::<Vec<_>>(),
                        "takes_channels": c.takes_channels, "writes": cycle_writes(c.name), "style": cycle_style(c.name) });
                    if p.has("creature") && !c.takes_channels {
                        row["channels"] = json!(written_channels(s, p, json!({ "kind": "cycle", "id": "x", "span": null, "cycle": c.name, "params": {} })));
                    }
                    rows.push(row);
                }
                json!(rows)
            }
            "gestures" => {
                let mut rows = Vec::new();
                for g in GESTURES.iter().filter(|g| keep(g)) {
                    if summary {
                        rows.push(json!(g));
                        continue;
                    }
                    let (params, doc) = GESTURE_PARAMS.iter().find(|(n, _, _)| n == g).map_or((&[][..], ""), |(_, p, d)| (*p, *d));
                    let mut ps = vec![json!({ "name": "amount", "default": 1.0 })];
                    ps.extend(params.iter().map(|(n, d)| json!({ "name": n, "default": d })));
                    let mut row = json!({ "name": g, "params": ps });
                    if detail == "full" {
                        row["doc"] = json!(doc);
                    }
                    if p.has("creature") {
                        row["channels"] = json!(written_channels(
                            s,
                            p,
                            json!({ "kind": "gesture", "id": "x", "at": { "beat": "b", "at": 0.1 }, "gesture": g, "duration": 0.8, "params": {} })
                        ));
                    }
                    rows.push(row);
                }
                json!(rows)
            }
            "style" => json!(style_rows(detail).into_iter().filter(|r| keep(r.as_str().or_else(|| r["key"].as_str()).unwrap_or_default())).collect::<Vec<_>>()),
            "constraints" => json!(CONSTRAINTS
                .iter()
                .filter(|(k, _, _)| keep(k))
                .map(|(k, f, u)| if summary { json!(k) } else { json!({ "kind": k, "fields": f, "common": ["id", "span", "blend_in", "blend_out", "weight", "priority", "tolerance"], "tolerance_unit": u }) })
                .collect::<Vec<_>>()),
            "exceptions" => json!(EXCEPTIONS.iter().filter(|e| keep(e)).collect::<Vec<_>>()),
            "ops" => json!(OPS
                .iter()
                .filter(|o| keep(o.0))
                .map(|(name, group, verb, fields)| if summary {
                    json!(name)
                } else {
                    json!({ "op": name, "group": group, "verb": verb, "fields": fields.iter().map(|(n, r)| json!({ "name": n, "required": r })).collect::<Vec<_>>() })
                })
                .collect::<Vec<_>>()),
            "validators" => json!({ "available": false, "note": "the finding validators belong to the diagnostics commands" }),
            "curves" => json!({
                "interp": ["step", "linear", "ease{ease}", "spline{tension}", "hermite{out, in}"],
                "ease": ["linear", "smooth", "in{power}", "out{power}", "in_out{power}", "back{overshoot}", "anticipate{depth}", "bezier{x1,y1,x2,y2}", "hold{until}"],
                "tangent": ["auto", "flat", "slope{value}"],
                "extrapolate": ["hold", "cycle", "linear"],
                "pose_roles": ["key", "breakdown", "anticipation", "overshoot", "settle", "hold"],
                "layer_modes": ["base", "add", "override"],
                "levels": ["primary", "secondary", "tertiary"],
                "limit_modes": ["clamp", "allow{excess}", "free"],
                "exception_kinds": EXCEPTIONS,
                "legacy_animations": thrum_gen_motion::LEGACY_ANIMATIONS,
            }),
            _ => json!({
                "forms": ["1.25", "beat:<id>", "beat:<id>:<at>", "beat:<id>:end", "beat:<id>[:<at>|:end]+<seconds>", "beat:<id>[:<at>|:end]-<seconds>", "key:<source>/<pose id>", "key:<pose id>", "frame:<n>", "frame:<n>@<fps>", "{\"beat\": id, \"at\": 0..1, \"offset_s\": s}", "{\"frame\": n, \"fps\": f}"],
                "time_sets": ["uniform:<n>", "every:<seconds>", "every:<frames>@<fps>", "step:<seconds>", "keys", "keys:<roles>", "beats[:start|end|both]", "<time>,<time>,..."],
                "most_times": super::motion_support::MAX_TIMES,
            }),
        };
        out.insert(topic.clone(), value);
    }
    Ok(tidy(Value::Object(out)))
}

pub fn specs() -> Vec<CommandSpec> {
    let mut params = vec![
        opt("topics", Ty::List, "Topics to list: sources, cycles, gestures, style, constraints, exceptions, ops, validators, curves, time. Default all."),
        opt("contains", Ty::Str, "Keep only entries whose name contains this text."),
    ];
    params.extend(detail_params().into_iter().filter(|p| p.name == "detail"));
    params.extend(super::motion_support::creature_params(false));
    vec![CommandSpec::new(
        "motion.vocabulary",
        "What the authoring language offers: source kinds, cycles and gestures with parameters and defaults, style keys with neutral values and ranges, constraint and exception kinds, every op with its fields, curve kinds and the time grammar.",
        params,
        "Each topic asked for: `sources`, `cycles`, `gestures`, `style`, `constraints`, `exceptions`, `ops`, `validators`, `curves`, `time`.",
        vocabulary,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_op_of_the_table_is_an_op_the_enum_accepts() {
        for (name, ..) in OPS {
            // An op whose fields are all optional is valid when empty; only an unknown name is a failure.
            if let Err(e) = serde_json::from_value::<thrum_gen_motion::MotionOp>(json!({ "op": name })) {
                assert!(!e.to_string().contains("unknown variant"), "`{name}` is not an op: {e}");
            }
        }
    }
}
