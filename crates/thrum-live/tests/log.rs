use thrum_live::{ReloadLog, ReloadStatus};

fn push(log: &mut ReloadLog, status: ReloadStatus, message: &str) {
    log.push("tool:test", "creature", status, message, Vec::new(), 1.0, None, Vec::new());
}

#[test]
fn capacity_is_enforced() {
    let mut log = ReloadLog::new();
    assert!(log.is_empty());
    for i in 0..300 {
        push(&mut log, ReloadStatus::Applied, &format!("edit {i}"));
    }
    assert_eq!(log.len(), 256);
    let all = log.recent(usize::MAX);
    assert_eq!(all.len(), 256);
    assert_eq!(all[0].message, "edit 44");
    assert_eq!(all[255].message, "edit 299");
}

#[test]
fn last_error_is_most_recent_rejection() {
    let mut log = ReloadLog::new();
    assert!(log.last_error().is_none());
    push(&mut log, ReloadStatus::Rejected, "first bad");
    push(&mut log, ReloadStatus::Applied, "good");
    push(&mut log, ReloadStatus::Rejected, "second bad");
    push(&mut log, ReloadStatus::Unchanged, "same");
    let last = log.last_error().expect("a rejection");
    assert_eq!(last.message, "second bad");
    assert_eq!(last.status, ReloadStatus::Rejected);
}

#[test]
fn recent_returns_newest_n_oldest_first() {
    let mut log = ReloadLog::new();
    for i in 0..5 {
        push(&mut log, ReloadStatus::Applied, &format!("e{i}"));
    }
    let last_three: Vec<String> = log.recent(3).into_iter().map(|e| e.message).collect();
    assert_eq!(last_three, vec!["e2", "e3", "e4"]);
    assert_eq!(log.recent(0).len(), 0);
    assert_eq!(log.recent(100).len(), 5);
}

#[test]
fn push_returns_the_stored_event_with_increasing_seq() {
    let mut log = ReloadLog::new();
    let first = log.push("a.rs", "shader", ReloadStatus::Applied, "ok", Vec::new(), 2.5, Some("abc".into()), vec!["paint".into()]).seq;
    let second = log.push("b.rs", "settings", ReloadStatus::Rejected, "bad", vec!["x".into()], 0.5, None, Vec::new()).seq;
    assert!(second > first);
    let newest = log.recent(1);
    assert_eq!(newest[0].source, "b.rs");
    assert_eq!(newest[0].errors, vec!["x".to_string()]);
}
