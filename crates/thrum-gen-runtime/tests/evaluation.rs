//! The head form evaluation harness (`eval form`, docs/agent-api.md): calibration orders a head of
//! placed parts below the previous and the current head constructions, and the evaluation is deterministic. No GPU.

use serde_json::json;
use thrum_gen_runtime::evaluation::{self, fixture, EvalInput, EvalOptions, Evaluation};
use thrum_gen_runtime::{run, Session};

fn opts() -> EvalOptions {
    EvalOptions { silhouette_px: 512, ..EvalOptions::default() }
}

fn row(e: &Evaluation, key: &str) -> Option<f64> {
    e.rows.iter().find(|r| r.row.key == key).and_then(|r| r.row.value)
}

fn score(e: &Evaluation) -> f64 {
    e.json["summary"]["coherence"]["score"].as_f64().unwrap()
}

fn session() -> Session {
    let mut s = Session::new("test");
    s.species_dirs.clear();
    s
}

/// A grown quadruped of `seed` as an evaluation input.
fn creature(s: &mut Session, seed: u64) -> EvalInput {
    let c = run(s, "generate", json!({ "species": "quadruped", "seed": seed })).unwrap()["handle"].as_str().unwrap().to_string();
    let grown = run(s, "advance", json!({ "creature": c, "ticks": 1000 })).unwrap()["handle"].as_str().unwrap().to_string();
    thrum_gen_runtime::evaluation::input_of_creature(s, &grown, &format!("seed {seed}")).unwrap()
}

fn print_rows(name: &str, e: &Evaluation) {
    eprintln!("== {name}: {}", e.json["summary"]);
    for r in &e.rows {
        eprintln!("  {:<50} {:>10.4} {:?}", r.row.key, r.row.value.unwrap_or(f64::NAN), r.pass);
    }
}

#[test]
fn calibration_orders_disconnected_previous_and_current_heads() {
    let mut s = session();
    let disconnected = evaluation::evaluate(&fixture::disconnected_head(), &opts());
    let previous = evaluation::evaluate(&creature(&mut s, 1), &opts());
    let current = evaluation::evaluate(&creature(&mut s, 42), &opts());
    print_rows("previous (head.v1, seed 1)", &previous);
    print_rows("current (face.round.v2, seed 42)", &current);
    let (d, p, c) = (score(&disconnected), score(&previous), score(&current));
    eprintln!("coherence scores: disconnected {d:.3}, previous {p:.3}, current {c:.3}");
    for (name, e) in [("disconnected", &disconnected), ("previous", &previous), ("current", &current)] {
        eprintln!("{name} families: {}", e.json["summary"]["coherence"]["families"]);
    }
    // The head of placed parts is the least coherent, and only it is assembled from shells or has
    // creased junctions.
    assert!(d < p && d < c, "disconnected {d} should score below previous {p} and current {c}");
    let creased = |e: &Evaluation| e.rows.iter().filter(|r| r.row.key.ends_with(".crease_deg") && r.pass == Some(false)).count();
    for e in [&previous, &current] {
        assert_eq!(row(e, "assembly.skin_shells"), Some(1.0));
        assert_eq!(row(e, "assembly.shell_crossings"), Some(0.0));
    }
    // The previous head meets its neck along a crease (visible on its sheet); the current head has
    // no creased junction; the fixture has several.
    assert!(creased(&current) <= creased(&previous) && creased(&previous) < creased(&disconnected));
    // Where the two cage constructions differ: the current head has less undeclared sharp edge
    // and fewer self-crossings. (The coherence score alone is not asserted to order previous and
    // current: see docs/verification.md, "Head form evaluation".)
    let sharp = |e: &Evaluation| row(e, "sharpness.undeclared_length_hw").unwrap();
    assert!(sharp(&current) < sharp(&previous), "{} vs {}", sharp(&current), sharp(&previous));
    let crossings = |e: &Evaluation| row(e, "validity.skin.self_crossings").unwrap();
    assert!(crossings(&current) < crossings(&previous));
}

#[test]
fn the_evaluation_is_deterministic() {
    let input = fixture::disconnected_head();
    let a = evaluation::evaluate(&input, &opts());
    let b = evaluation::evaluate(&input, &opts());
    assert_eq!(serde_json::to_string(&a.json).unwrap(), serde_json::to_string(&b.json).unwrap());
}
