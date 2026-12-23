use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use thrum_live::{ChangeKind, FileChange, Watcher};

const DEBOUNCE: Duration = Duration::from_millis(150);
const DEADLINE: Duration = Duration::from_secs(5);

fn unique_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("thrum-live-watch-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).ok();
    dir
}

/// Polls until a change for a file called `name` arrives, or the deadline passes.
fn wait_for(watcher: &mut Watcher, name: &str, want: Option<ChangeKind>) -> Vec<FileChange> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < DEADLINE {
        for change in watcher.poll() {
            if change.path.file_name().and_then(|n| n.to_str()) == Some(name) {
                let done = want.is_none_or(|k| k == change.kind);
                seen.push(change);
                if done {
                    return seen;
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    seen
}

/// Keeps polling for `window` and returns every change for `name` seen in that time.
fn collect_for(watcher: &mut Watcher, name: &str, window: Duration) -> Vec<FileChange> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < window {
        seen.extend(watcher.poll().into_iter().filter(|c| c.path.file_name().and_then(|n| n.to_str()) == Some(name)));
        thread::sleep(Duration::from_millis(20));
    }
    seen
}

fn watcher_for(dir: &Path) -> Watcher {
    let mut watcher = Watcher::new(DEBOUNCE).expect("watcher");
    watcher.watch(dir, false).expect("watch");
    watcher
}

#[test]
fn single_write_yields_exactly_one_change() {
    let dir = unique_dir("single");
    let mut watcher = watcher_for(&dir);
    fs::write(dir.join("creature.json"), "{}").expect("write");

    let mut changes = wait_for(&mut watcher, "creature.json", None);
    changes.extend(collect_for(&mut watcher, "creature.json", Duration::from_millis(600)));
    assert_eq!(changes.len(), 1, "changes: {changes:?}");
    assert_eq!(changes[0].kind, ChangeKind::Created);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn writes_within_debounce_window_coalesce() {
    let dir = unique_dir("burst");
    let mut watcher = watcher_for(&dir);
    let file = dir.join("shader.wgsl");
    fs::write(&file, "a").expect("write");
    thread::sleep(Duration::from_millis(40));
    fs::write(&file, "b").expect("write");
    thread::sleep(Duration::from_millis(40));
    fs::write(&file, "c").expect("write");

    let mut changes = wait_for(&mut watcher, "shader.wgsl", None);
    changes.extend(collect_for(&mut watcher, "shader.wgsl", Duration::from_millis(600)));
    assert_eq!(changes.len(), 1, "changes: {changes:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn hidden_and_temp_files_are_ignored() {
    let dir = unique_dir("ignored");
    let mut watcher = watcher_for(&dir);
    fs::write(dir.join(".hidden"), "x").expect("write");
    fs::write(dir.join("x.tmp"), "x").expect("write");
    fs::write(dir.join("notes.txt~"), "x").expect("write");

    let start = Instant::now();
    let mut changes = Vec::new();
    while start.elapsed() < Duration::from_millis(900) {
        changes.extend(watcher.poll());
        thread::sleep(Duration::from_millis(20));
    }
    assert!(changes.is_empty(), "changes: {changes:?}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deleting_a_file_reports_removed() {
    let dir = unique_dir("removed");
    let file = dir.join("settings.toml");
    fs::write(&file, "a = 1").expect("write");
    let mut watcher = watcher_for(&dir);
    fs::write(&file, "a = 2").expect("write");
    let first = wait_for(&mut watcher, "settings.toml", None);
    assert!(!first.is_empty());
    // Let the first change drain before deleting.
    let _ = collect_for(&mut watcher, "settings.toml", Duration::from_millis(400));

    fs::remove_file(&file).expect("remove");
    let removed = wait_for(&mut watcher, "settings.toml", Some(ChangeKind::Removed));
    assert!(removed.iter().any(|c| c.kind == ChangeKind::Removed), "changes: {removed:?}");

    let _ = fs::remove_dir_all(&dir);
}
