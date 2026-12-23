//! Tests for the `gen` tool family. A Thrum `Session` needs a GPU, so these drive the shared
//! dispatch that every `gen.*` tool delegates to, and read the tool catalogue. No GPU is needed.
use serde_json::{json, Value};
use std::path::Path;
use thrum_tools::tools_gen::{dispatch, GenState};
use thrum_tools::ToolError;

fn call(state: &mut GenState, name: &str, params: Value) -> Result<Value, ToolError> {
    dispatch(state, Path::new("."), Path::new("out"), name, params)
}

fn generate_quadruped_42(state: &mut GenState) -> String {
    let result = call(state, "generate", json!({"species": "quadruped", "seed": 42})).expect("generate quadruped seed 42");
    result["handle"].as_str().expect("generate returns a handle").to_string()
}

#[test]
fn schema_lists_generate_inspect_and_explain() {
    let mut state = GenState::default();
    let schema = call(&mut state, "schema", json!({})).expect("schema");
    let names: Vec<&str> = schema["commands"].as_array().expect("commands array").iter().filter_map(|c| c["name"].as_str()).collect();
    for wanted in ["generate", "inspect", "explain"] {
        assert!(names.contains(&wanted), "schema is missing `{wanted}`");
    }
}

#[test]
fn generate_then_inspect_reports_the_seed_and_explain_returns_contributions() {
    let mut state = GenState::default();
    let handle = generate_quadruped_42(&mut state);

    let inspect = call(&mut state, "inspect", json!({"creature": handle, "section": "summary"})).expect("inspect");
    assert_eq!(inspect["creature"]["seed"], json!(42));

    let phenotype = call(&mut state, "inspect", json!({"creature": handle, "section": "phenotype"})).expect("inspect phenotype");
    let param = phenotype["phenotype"][0]["id"].as_str().expect("a phenotype parameter id").to_string();

    let explain = call(&mut state, "explain", json!({"creature": handle, "param": param})).expect("explain");
    assert!(explain["contributions"].is_array(), "explain must return a contributions array");
}

#[test]
fn generic_command_rejects_unknown_names_and_matches_the_typed_wrapper() {
    let mut state = GenState::default();
    let handle = generate_quadruped_42(&mut state);

    let unknown = call(&mut state, "no.such.command", json!({})).expect_err("unknown command must fail");
    assert_eq!(unknown.data["code"], json!("command.unknown"));

    let params = json!({"creature": handle});
    let via_generic = call(&mut state, "inspect", params.clone()).expect("generic inspect");
    let via_typed = call(&mut state, "inspect", params).expect("typed inspect");
    assert_eq!(via_generic, via_typed);
}

#[test]
fn same_seed_gives_identical_inspect_output() {
    let mut state = GenState::default();
    let first_handle = generate_quadruped_42(&mut state);
    let first = call(&mut state, "inspect", json!({"creature": first_handle})).expect("first inspect");

    state.reset();
    let second_handle = generate_quadruped_42(&mut state);
    let second = call(&mut state, "inspect", json!({"creature": second_handle})).expect("second inspect");

    assert_eq!(first, second);
}

#[test]
fn inspect_physics_section_reports_mass_limits_and_the_checks() {
    // The physics section builds the body with the generator, which reads the species and art from
    // the repository's assets, so this root is the repository root and not the working directory.
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let mut state = GenState::default();
    let generated = dispatch(&mut state, root, Path::new("out"), "generate", json!({"species": "quadruped", "seed": 42})).expect("generate quadruped");
    let handle = generated["handle"].as_str().expect("handle").to_string();

    let result = dispatch(&mut state, root, Path::new("out"), "inspect", json!({"creature": handle, "section": "physics"})).expect("inspect physics");
    let physics = &result["physics"];
    assert_eq!(physics["available"], json!(true), "the physics section is available: {physics}");
    assert!(physics["total_mass_kg"].as_f64().unwrap_or(0.0) > 0.0, "total mass is reported");
    assert!(physics["segments"].as_array().is_some_and(|s| s.len() >= 2), "per-segment masses are reported");
    let joints = physics["joints"].as_array().expect("joints array");
    assert!(joints.iter().all(|j| j["tau_max_nm"].is_f64() && j["omega_max_rad_s"].is_f64() && j["p_max_w"].is_f64()), "every joint has its muscle limits");
    let codes: Vec<&str> = physics["diagnostics"].as_array().expect("diagnostics").iter().filter_map(|d| d["code"].as_str()).collect();
    assert!(codes.contains(&"physics.strength") && codes.contains(&"physics.settle"), "both checks are listed: {codes:?}");
}

#[test]
fn every_gen_tool_is_in_the_catalogue_with_a_parameter_schema() {
    let catalogue = thrum_tools::catalogue(Some("gen"), true);
    let tools = catalogue["tools"].as_array().expect("tools array");
    let ids: Vec<&str> = tools.iter().filter_map(|t| t["id"].as_str()).collect();
    for wanted in [
        "gen.schema",
        "gen.command",
        "gen.generate",
        "gen.inspect",
        "gen.explain",
        "gen.timeline",
        "gen.compare",
        "gen.replay",
        "gen.rewind",
        "gen.branch",
        "gen.advance",
        "gen.event_append",
        "gen.species_list",
        "gen.reset",
    ] {
        assert!(ids.contains(&wanted), "tools.list is missing `{wanted}`");
    }
    for tool in tools {
        assert!(tool["params"]["type"].is_string() || tool["params"]["properties"].is_object(), "`{}` has no parameter schema", tool["id"]);
    }
}
