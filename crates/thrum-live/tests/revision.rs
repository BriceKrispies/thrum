use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use thrum_live::{LiveError, Proposal, RevisionStore};

type Values = BTreeMap<String, f32>;

fn map(pairs: &[(&str, f32)]) -> Values {
    pairs.iter().map(|(k, v)| ((*k).to_string(), *v)).collect()
}

fn ok(_: &Values) -> Result<(), Vec<String>> {
    Ok(())
}

fn commit(store: &mut RevisionStore<Values>, value: Values) {
    let outcome = store.propose(value, "edit", "studio", vec!["x".to_string()], ok);
    assert!(matches!(outcome, Proposal::Committed(_)));
}

fn unique_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-live-rev-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).ok();
    dir
}

#[test]
fn rejected_candidate_leaves_head_unchanged() {
    let mut store = RevisionStore::new(map(&[("a", 1.0)]), "studio");
    let before = store.head().clone();

    let outcome = store.propose(map(&[("a", 5.0)]), "too big", "agent", Vec::new(), |_| Err(vec!["a must be below 2".to_string()]));
    match outcome {
        Proposal::Rejected(r) => {
            assert_eq!(r.errors, vec!["a must be below 2".to_string()]);
            assert_eq!(r.candidate, map(&[("a", 5.0)]));
        }
        _ => panic!("expected a rejection"),
    }

    assert_eq!(store.head(), &before);
    let last = store.last_rejected().expect("rejection recorded");
    assert_eq!(last.errors, vec!["a must be below 2".to_string()]);
    assert_eq!(last.candidate, map(&[("a", 5.0)]));
    assert_eq!(store.history().len(), 1);
}

#[test]
fn identical_candidate_is_unchanged_and_adds_nothing() {
    let mut store = RevisionStore::new(map(&[("a", 1.0)]), "studio");
    let outcome = store.propose(map(&[("a", 1.0)]), "same", "agent", Vec::new(), ok);
    assert!(matches!(outcome, Proposal::Unchanged(_)));
    assert_eq!(store.history().len(), 1);
    assert!(!store.can_undo());
}

#[test]
fn commits_undo_and_redo_land_on_expected_values() {
    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    commit(&mut store, map(&[("a", 1.0)]));
    commit(&mut store, map(&[("a", 2.0)]));
    commit(&mut store, map(&[("a", 3.0)]));
    assert_eq!(store.value(), &map(&[("a", 3.0)]));

    store.undo();
    store.undo();
    assert_eq!(store.value(), &map(&[("a", 1.0)]));

    store.redo();
    assert_eq!(store.value(), &map(&[("a", 2.0)]));
    assert!(store.can_undo());
    assert!(store.can_redo());
}

#[test]
fn commit_after_undo_discards_redo_tail() {
    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    commit(&mut store, map(&[("a", 1.0)]));
    commit(&mut store, map(&[("a", 2.0)]));
    store.undo();
    store.undo();
    assert!(store.can_redo());

    commit(&mut store, map(&[("a", 7.0)]));
    assert!(!store.can_redo());
    assert!(store.redo().is_none());
    let values: Vec<Values> = store.history().iter().map(|info| store.get(&info.seq.to_string()).map(|r| r.value.clone()).unwrap_or_default()).collect();
    assert_eq!(values, vec![map(&[("a", 0.0)]), map(&[("a", 7.0)])]);
}

#[test]
fn undo_stops_at_first_revision() {
    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    assert!(store.undo().is_none());
    assert!(!store.can_undo());
}

#[test]
fn equal_content_has_equal_id() {
    let mut store = RevisionStore::new(map(&[("a", 1.0)]), "studio");
    commit(&mut store, map(&[("a", 2.0)]));
    commit(&mut store, map(&[("a", 1.0)]));
    commit(&mut store, map(&[("a", 2.0)]));

    let history = store.history();
    assert_eq!(history.len(), 4);
    assert_eq!(history[0].id, history[2].id);
    assert_eq!(history[1].id, history[3].id);
    assert_ne!(history[0].id, history[1].id);
}

#[test]
fn seq_strictly_increases_across_rejections() {
    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    let _ = store.propose(map(&[("a", 9.0)]), "bad", "agent", Vec::new(), |_| Err(vec!["no".to_string()]));
    commit(&mut store, map(&[("a", 1.0)]));
    let _ = store.propose(map(&[("a", 8.0)]), "bad", "agent", Vec::new(), |_| Err(vec!["no".to_string()]));
    commit(&mut store, map(&[("a", 2.0)]));

    let seqs: Vec<u64> = store.history().iter().map(|i| i.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "history seqs {seqs:?}");
    let rejected: Vec<u64> = store.rejected().map(|r| r.seq).collect();
    assert_eq!(rejected.len(), 2);
    assert!(rejected[0] < rejected[1]);
    assert!(rejected[1] > seqs[0]);
    assert!(store.last_rejected().map(|r| r.seq) < Some(store.head().seq));
}

#[test]
fn save_then_load_restores_history_head_and_rejections() {
    let dir = unique_dir("save-load");
    let path = dir.join("revisions.json");

    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    commit(&mut store, map(&[("a", 1.0)]));
    let _ = store.propose(map(&[("a", 4.0)]), "bad", "agent", Vec::new(), |_| Err(vec!["too big".to_string()]));
    commit(&mut store, map(&[("a", 2.0)]));
    store.undo();

    store.save(&path).expect("save");
    let loaded: RevisionStore<Values> = RevisionStore::load(&path).expect("load");

    assert_eq!(loaded.history(), store.history());
    assert_eq!(loaded.head(), store.head());
    let before: Vec<_> = store.rejected().cloned().collect();
    let after: Vec<_> = loaded.rejected().cloned().collect();
    assert_eq!(before, after);
    assert!(!dir.join("revisions.json.tmp").exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn checkout_by_seq_and_by_id_prefix() {
    let mut store = RevisionStore::new(map(&[("a", 0.0)]), "studio");
    commit(&mut store, map(&[("a", 1.0)]));
    commit(&mut store, map(&[("a", 2.0)]));
    let third_id = store.history()[2].id.clone();

    let by_seq = store.checkout("1").expect("seq 1").value.clone();
    assert_eq!(by_seq, map(&[("a", 1.0)]));

    let by_prefix = store.checkout(&third_id[..8]).expect("prefix").value.clone();
    assert_eq!(by_prefix, map(&[("a", 2.0)]));
    let heads: Vec<u64> = store.history().iter().filter(|i| i.is_head).map(|i| i.seq).collect();
    assert_eq!(heads, vec![2]);
    assert!(!store.can_redo());

    match store.checkout("deadbeefdeadbeef") {
        Err(LiveError::UnknownRevision(key)) => assert_eq!(key, "deadbeefdeadbeef"),
        other => panic!("expected UnknownRevision, got {other:?}"),
    }
    assert!(store.get("999").is_none());
}
