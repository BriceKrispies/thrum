//! Integrity checks of saved creature documents: an untouched document passes every operation,
//! and an edited inlined species is refused.

use serde_json::{json, Value};
use thrum_gen_core::{fx, CreatureDocument};
use thrum_gen_runtime::creature::{self, EventInput};
use thrum_gen_runtime::Session;

fn species() -> thrum_gen_core::SpeciesDefinition {
    let mut s = Session::new("test");
    s.species_dirs.clear(); // built-in species only, independent of the working directory
    s.load_species("quadruped").unwrap().0
}

fn ev(json: Value) -> Vec<EventInput> {
    creature::parse_event_inputs(json).unwrap()
}

fn swim_and_wait() -> Value {
    json!([
        { "type": "activity", "params": { "activity": "swimming", "intensity": 1.0, "duration": 60 } },
        { "type": "time_advance", "params": { "ticks": 100 } },
        { "type": "activity", "params": { "activity": "swimming", "intensity": 1.0, "duration": 60 } },
        { "type": "time_advance", "params": { "ticks": 100 } }
    ])
}

fn developed() -> CreatureDocument {
    let mut doc = creature::generate(&species(), 42, "t").unwrap();
    creature::apply_events(&mut doc, ev(swim_and_wait()), false, "t").unwrap();
    doc
}

/// Apply a further event to a damaged document: it must be refused and the document left alone.
fn assert_refused(mut damaged: CreatureDocument) {
    let snapshot = damaged.clone();
    let err = creature::apply_events(&mut damaged, ev(json!({ "type": "time_advance", "params": { "ticks": 1 } })), false, "t").unwrap_err();
    assert_eq!(err.code, "creature.integrity", "{err:?}");
    assert_eq!(damaged, snapshot);
}

#[test]
fn untouched_documents_pass_every_operation() {
    let doc = developed();
    creature::verify_integrity(&doc).unwrap();
    let back = creature::rewind(&doc, 100).unwrap();
    creature::verify_integrity(&back).unwrap();
    let branch = creature::branch(&doc, Some(100), "dry").unwrap();
    creature::verify_integrity(&branch).unwrap();
    creature::verify_integrity(&creature::migrate(&doc, &species()).unwrap()).unwrap();
}

#[test]
fn editing_the_inlined_species_is_refused() {
    let mut doc = developed();
    let sp = doc.species.inline.as_mut().unwrap();
    let t = sp.traits.get_mut("body_size").unwrap();
    t.max += fx(0.1);
    assert_refused(doc);
}
