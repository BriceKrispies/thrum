//! Hot reloading: file watching, change detection, validation, staged
//! regeneration and atomic replacement, with last-known-good retention.
//!
//! A *live binding* ties an in-memory creature (`live:<name>`) to the files it
//! is generated from: a species definition and optionally an event log and an
//! art direction. Reloads
//! happen per binding, not per file. A binding is dirty when any of its files
//! has on-disk content whose hash differs from the hash last *applied* to it;
//! the binding then reads the current species, events and art files
//! together, validates them, regenerates the creature into a staging copy and
//! swaps it in once. An art direction restyles geometry, textures and clips
//! (`Resource::ArtDirection`); it never touches the genome, the development
//! state or the creature's state hash. A bad edit therefore never destroys the previously working
//! creature: the reload is rejected, the files are not marked applied, and the
//! binding is retried whenever any of its files changes again. View state
//! (camera, timeline, selection) is only adjusted when the new creature can no
//! longer honour it, and every adjustment is reported.
//!
//! Saved creature files are never affected: they carry their own inlined
//! species definition and change rules only through an explicit `migrate`.

use crate::creature::{self, EventInput};
use crate::depgraph::{classify_species_change, invalidated_by, Compatibility, Resource};
use crate::session::{parse_art_bytes, parse_species_bytes, LoadedArt, Session};
use crate::synth::Synthesizer;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use thrum_gen_core::{hash_bytes, ArtDirection, ContentHash, CreatureDocument, OntogenError, Result, SpeciesDefinition};
use thrum_gen_render::{validate_wgsl, BUILTIN_SHADERS};

/// Most reload events kept in the log.
pub const MAX_LOG: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadKind {
    Species,
    Events,
    /// Only the art direction file of a binding changed.
    Art,
    /// More than one file of one binding (species, events, art) changed together.
    Both,
    Shader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadStatus {
    /// New content validated, regenerated and swapped in.
    Applied,
    /// New content was invalid; the last good state is still active.
    Rejected,
    /// A watched file cannot be read; the last good state is still active.
    Missing,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReloadedCreature {
    pub handle: String,
    pub creature_id_before: String,
    pub creature_id_after: String,
    pub state_hash_before: ContentHash,
    pub state_hash_after: ContentHash,
    pub tick: u64,
    pub topology_changed: bool,
}

/// One processed change of one live binding (or of the shader directory).
#[derive(Clone, Debug, Serialize)]
pub struct ReloadEvent {
    /// Monotonic counter of processed changes in this session.
    pub generation: u64,
    /// The changed files, joined with `;`.
    pub path: String,
    pub paths: Vec<String>,
    /// The binding this event belongs to; absent for shader reloads.
    pub handle: Option<String>,
    pub kind: ReloadKind,
    pub status: ReloadStatus,
    /// Source resources that changed.
    pub changed: Vec<Resource>,
    /// Derived resources that were (or would have been) regenerated, in order.
    pub invalidated: Vec<Resource>,
    pub compatibility: Option<Compatibility>,
    /// What the compatibility class means for existing creatures.
    pub note: Option<String>,
    pub topology_changes: Vec<String>,
    /// True when the species `revision` differs: every individual is re-rolled.
    pub revision_changed: bool,
    pub creatures: Vec<ReloadedCreature>,
    pub error: Option<OntogenError>,
    /// Changes made to the view state because the reloaded creature can no longer honour it.
    pub view_adjustments: Vec<String>,
    /// True when no view adjustment was necessary.
    pub view_preserved: bool,
}

impl ReloadEvent {
    fn new(kind: ReloadKind, status: ReloadStatus, paths: &[PathBuf]) -> ReloadEvent {
        let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        ReloadEvent {
            generation: 0,
            path: paths.join(";"),
            paths,
            handle: None,
            kind,
            status,
            changed: Vec::new(),
            invalidated: Vec::new(),
            compatibility: None,
            note: None,
            topology_changes: Vec::new(),
            revision_changed: false,
            creatures: Vec::new(),
            error: None,
            view_adjustments: Vec::new(),
            view_preserved: true,
        }
    }
}

/// Synchronisation state of one live binding, as reported by `live.poll`.
#[derive(Clone, Debug, Serialize)]
pub struct BindingStatus {
    pub handle: String,
    /// True when the creature reflects the files currently on disk.
    pub in_sync: bool,
    pub species_path: String,
    pub events_path: Option<String>,
    pub art_path: Option<String>,
    pub last_error: Option<OntogenError>,
    pub missing_files: Vec<String>,
}

/// A rejection is reported once per distinct set of (file, content hash).
type RejectionKey = Vec<(PathBuf, String)>;

struct Binding {
    handle: String,
    seed: u64,
    species_path: PathBuf,
    events_path: Option<PathBuf>,
    art_path: Option<PathBuf>,
    /// Last art direction that validated and compiled for this creature.
    art: Option<ArtDirection>,
    /// Last species definition that produced a valid creature.
    species: SpeciesDefinition,
    /// Last event list that produced a valid creature.
    events: Vec<EventInput>,
    /// Content hash of each file as last applied to this binding.
    applied: BTreeMap<PathBuf, ContentHash>,
    in_sync: bool,
    last_error: Option<OntogenError>,
    /// Files that could not be read at the last poll.
    missing: Vec<PathBuf>,
    last_rejection: Option<RejectionKey>,
}

impl Binding {
    fn files(&self) -> Vec<&Path> {
        let mut files = vec![self.species_path.as_path()];
        if let Some(p) = &self.events_path {
            files.push(p.as_path());
        }
        if let Some(p) = &self.art_path {
            files.push(p.as_path());
        }
        files
    }
}

#[derive(Default)]
struct ShaderWatch {
    files: Vec<PathBuf>,
    applied: BTreeMap<PathBuf, ContentHash>,
    last_rejection: Option<RejectionKey>,
}

#[derive(Default)]
pub struct LiveSet {
    watcher: Option<notify::RecommendedWatcher>,
    rx: Option<Receiver<()>>,
    /// Content hash last seen for each watched file.
    seen: BTreeMap<PathBuf, ContentHash>,
    bindings: Vec<Binding>,
    shaders: ShaderWatch,
    /// Events produced outside a poll that the next poll must return.
    undelivered: Vec<ReloadEvent>,
    /// The most recent reload events, at most [`MAX_LOG`].
    pub log: Vec<ReloadEvent>,
    generation: u64,
    watched_dirs: Vec<PathBuf>,
}

fn dir_of(path: &Path) -> PathBuf {
    path.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

impl LiveSet {
    /// True when the file watcher has signalled activity since the last poll.
    pub fn has_pending(&self) -> bool {
        match &self.rx {
            Some(rx) => {
                let mut any = false;
                while rx.try_recv().is_ok() {
                    any = true;
                }
                any
            }
            None => false,
        }
    }

    pub fn handles(&self) -> Vec<String> {
        self.bindings.iter().map(|b| b.handle.clone()).collect()
    }

    pub fn watched_files(&self) -> Vec<String> {
        self.seen.keys().map(|p| p.display().to_string()).collect()
    }

    /// How many reload events this session has produced (the log keeps only the latest).
    pub fn reload_count(&self) -> u64 {
        self.generation
    }

    /// Synchronisation state of every binding.
    pub fn statuses(&self) -> Vec<BindingStatus> {
        self.bindings
            .iter()
            .map(|b| BindingStatus {
                handle: b.handle.clone(),
                in_sync: b.in_sync,
                species_path: b.species_path.display().to_string(),
                events_path: b.events_path.as_ref().map(|p| p.display().to_string()),
                art_path: b.art_path.as_ref().map(|p| p.display().to_string()),
                last_error: b.last_error.clone(),
                missing_files: b.missing.iter().map(|p| p.display().to_string()).collect(),
            })
            .collect()
    }

    fn push_log(&mut self, event: ReloadEvent) {
        self.log.push(event);
        if self.log.len() > MAX_LOG {
            let excess = self.log.len() - MAX_LOG;
            self.log.drain(..excess);
        }
    }

    /// Start tracking a file. A file that is already tracked keeps its recorded hash, so that
    /// opening a second binding on it cannot hide an edit the first has not processed yet.
    fn watch_file(&mut self, path: &Path, hash: ContentHash) {
        use notify::Watcher;
        self.seen.entry(path.to_path_buf()).or_insert(hash);
        if self.watcher.is_none() {
            let (tx, rx) = channel();
            // Without a watcher `live.poll` still detects changes by content hash.
            if let Ok(w) = notify::recommended_watcher(move |_res: notify::Result<notify::Event>| {
                let _ = tx.send(());
            }) {
                self.watcher = Some(w);
                self.rx = Some(rx);
            }
        }
        let dir = dir_of(path);
        if !self.watched_dirs.contains(&dir) {
            if let Some(w) = self.watcher.as_mut() {
                // A failure to register only loses the wake-up hint, not correctness.
                let _ = w.watch(&dir, notify::RecursiveMode::NonRecursive);
            }
            self.watched_dirs.push(dir);
        }
    }

    /// Stop tracking files that no binding and no shader directory uses any more.
    fn prune(&mut self) {
        use notify::Watcher;
        let mut used: BTreeSet<PathBuf> = BTreeSet::new();
        for b in &self.bindings {
            used.extend(b.files().into_iter().map(Path::to_path_buf));
        }
        used.extend(self.shaders.files.iter().cloned());
        self.seen.retain(|p, _| used.contains(p));
        let needed: BTreeSet<PathBuf> = used.iter().map(|p| dir_of(p)).collect();
        let stale: Vec<PathBuf> = self.watched_dirs.iter().filter(|d| !needed.contains(*d)).cloned().collect();
        for dir in stale {
            if let Some(w) = self.watcher.as_mut() {
                let _ = w.unwatch(&dir);
            }
            self.watched_dirs.retain(|d| d != &dir);
        }
    }
}

/// Parse an event list from JSON (one event or an array) or NDJSON content. Empty content is an empty list.
pub fn parse_event_bytes(bytes: &[u8], origin: &str) -> Result<Vec<EventInput>> {
    let text = std::str::from_utf8(bytes).map_err(|e| OntogenError::new("event.read", format!("`{origin}` is not valid UTF-8: {e}")).subject(origin))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => creature::parse_event_inputs(value),
        Err(_) => {
            let mut out = Vec::new();
            for (n, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let value: serde_json::Value =
                    serde_json::from_str(line).map_err(|e| OntogenError::new("event.parse", format!("`{origin}` line {}: {e}", n + 1)).subject(origin))?;
                out.extend(creature::parse_event_inputs(value)?);
            }
            Ok(out)
        }
    }
}

/// Read an event list from JSON (one event or an array) or NDJSON.
pub fn read_event_inputs(path: &Path) -> Result<Vec<EventInput>> {
    let bytes = std::fs::read(path)
        .map_err(|e| OntogenError::new("event.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))?;
    parse_event_bytes(&bytes, &path.display().to_string())
}

/// The events of a watched event file. An empty file is "being written", not an empty list: say `[]`.
fn live_events(bytes: &[u8], path: &Path) -> Result<Vec<EventInput>> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Err(OntogenError::new("live.events_empty", format!("`{}` is empty", path.display()))
            .subject(path.display().to_string())
            .hint("an event file that is being written is retried on the next poll; an explicit empty list is `[]`"));
    }
    parse_event_bytes(bytes, &path.display().to_string())
}

fn build_live(species: &SpeciesDefinition, seed: u64, events: &[EventInput], created_by: &str, origin: &str) -> Result<CreatureDocument> {
    let mut doc = creature::generate(species, seed, created_by)?;
    if !events.is_empty() {
        creature::apply_events(&mut doc, events.to_vec(), true, origin)?;
    }
    Ok(doc)
}

struct Staged {
    species: SpeciesDefinition,
    events: Vec<EventInput>,
    doc: CreatureDocument,
    /// The art direction parsed from the art file, when it was staged.
    art: Option<ArtDirection>,
}

/// Validate the species, event and art content together and regenerate the creature from them.
/// `art` is the content of an art file that changed; `current_art` is the art direction already in
/// force, which the staged creature must still compile under.
fn stage(
    species: (&[u8], &Path),
    events: Option<(&[u8], &Path)>,
    art: Option<(&[u8], &Path)>,
    current_art: Option<&ArtDirection>,
    seed: u64,
    created_by: &str,
    origin: &str,
) -> Result<Staged> {
    let new_species = parse_species_bytes(species.0, &species.1.display().to_string())?;
    thrum_gen_core::diagnostics_to_result("species.invalid", "the edited species definition is invalid", thrum_gen_genetics::validate_species(&new_species))?;
    let new_events = match events {
        Some((bytes, path)) => live_events(bytes, path)?,
        None => Vec::new(),
    };
    let new_art = match art {
        Some((bytes, path)) => Some(parse_art_bytes(bytes, &path.display().to_string())?),
        None => None,
    };
    let doc = build_live(&new_species, seed, &new_events, created_by, origin)?;
    // The creature must still compile into a valid anatomy under the art direction it will be shown with.
    if let Some(a) = new_art.as_ref().or(current_art) {
        Synthesizer::anatomy_with(&doc, a)?;
    }
    Ok(Staged { species: new_species, events: new_events, doc, art: new_art })
}

fn read_watched(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| OntogenError::new("watch.read", format!("cannot read `{}`: {e}", path.display())).subject(path.display().to_string()))
}

fn valid_live_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What `live.open` binds.
pub struct LiveOpen<'a> {
    pub name: &'a str,
    pub species: &'a Path,
    pub seed: u64,
    pub events: Option<&'a Path>,
    pub shaders: Option<&'a Path>,
    /// An art direction file to watch; it becomes the session's art direction.
    pub art: Option<&'a Path>,
    /// Replace an existing binding of the same name instead of failing with `live.name_in_use`.
    pub replace: bool,
}

/// The content of one watched file as read at the start of a poll.
struct FileData {
    bytes: Vec<u8>,
    hash: ContentHash,
}

type Snapshot = BTreeMap<PathBuf, std::result::Result<FileData, String>>;

/// One shader file of a shader directory.
struct ShaderFile {
    name: &'static str,
    path: PathBuf,
    source: String,
    hash: ContentHash,
}

/// Read every built-in shader file name from `dir`, as the renderer does.
fn load_shader_dir(dir: &Path) -> Result<Vec<ShaderFile>> {
    let mut out = Vec::new();
    for (name, _) in BUILTIN_SHADERS {
        let path = dir.join(name);
        let bytes = std::fs::read(&path).map_err(|e| {
            OntogenError::new("shader.read_failed", format!("cannot read {}: {e}", path.display()))
                .subject(name)
                .hint("a shader directory must contain every built-in shader file name")
        })?;
        let source = String::from_utf8(bytes.clone())
            .map_err(|e| OntogenError::new("shader.read_failed", format!("{} is not valid UTF-8: {e}", path.display())).subject(name))?;
        out.push(ShaderFile { name, path, source, hash: hash_bytes(&bytes) });
    }
    Ok(out)
}

/// Check the WGSL of a shader directory without a GPU.
fn validate_shader_files(files: &[ShaderFile]) -> Result<()> {
    for f in files {
        validate_wgsl(f.name, &f.source)?;
    }
    Ok(())
}

fn rejection_key(files: &[(PathBuf, ContentHash)]) -> RejectionKey {
    files.iter().map(|(p, h)| (p.clone(), h.as_str().to_string())).collect()
}

impl Session {
    /// Create a live creature bound to a species file (and optionally an event file) and start
    /// watching them. Everything is validated first; the session changes only when all of it succeeded.
    pub fn live_open(&mut self, o: &LiveOpen) -> Result<String> {
        if !valid_live_name(o.name) {
            return Err(OntogenError::new("live.name", format!("`{}` is not a valid live name", o.name))
                .subject(o.name)
                .hint("a live creature name is made of letters, digits, `-` and `_`"));
        }
        let handle = format!("live:{}", o.name);
        if !o.replace && self.live.bindings.iter().any(|b| b.handle == handle) {
            return Err(OntogenError::new("live.name_in_use", format!("`{handle}` is already bound"))
                .subject(handle)
                .hint("pass `replace: true` to rebind it, or close it with `live.close`"));
        }
        let species_bytes = read_watched(o.species)?;
        let events_bytes = match o.events {
            Some(p) => Some(read_watched(p)?),
            None => None,
        };
        let art_bytes = match o.art {
            Some(p) => Some(read_watched(p)?),
            None => None,
        };
        let staged = stage(
            (&species_bytes, o.species),
            o.events.zip(events_bytes.as_deref()).map(|(p, b)| (b, p)),
            o.art.zip(art_bytes.as_deref()).map(|(p, b)| (b, p)),
            None,
            o.seed,
            &self.created_by(),
            &self.origin,
        )?;
        if let Some(dir) = o.shaders {
            self.live_shaders(dir)?;
        }
        // Nothing below can fail.
        let mut applied = BTreeMap::new();
        let species_hash = hash_bytes(&species_bytes);
        applied.insert(o.species.to_path_buf(), species_hash.clone());
        let mut events_hash = None;
        if let (Some(p), Some(bytes)) = (o.events, events_bytes.as_deref()) {
            let hash = hash_bytes(bytes);
            applied.insert(p.to_path_buf(), hash.clone());
            events_hash = Some((p, hash));
        }
        let mut art_hash = None;
        if let (Some(p), Some(bytes)) = (o.art, art_bytes.as_deref()) {
            let hash = hash_bytes(bytes);
            applied.insert(p.to_path_buf(), hash.clone());
            art_hash = Some((p, hash));
        }
        self.live.bindings.retain(|b| b.handle != handle);
        self.live.bindings.push(Binding {
            handle: handle.clone(),
            seed: o.seed,
            species_path: o.species.to_path_buf(),
            events_path: o.events.map(Path::to_path_buf),
            art_path: o.art.map(Path::to_path_buf),
            art: staged.art.clone(),
            species: staged.species,
            events: staged.events,
            applied,
            in_sync: true,
            last_error: None,
            missing: Vec::new(),
            last_rejection: None,
        });
        self.live.watch_file(o.species, species_hash);
        if let Some((p, hash)) = events_hash {
            self.live.watch_file(p, hash);
        }
        if let Some((p, hash)) = art_hash {
            self.live.watch_file(p, hash);
        }
        if let (Some(art), Some(p)) = (staged.art, o.art) {
            self.set_art(LoadedArt { art, source: p.display().to_string() });
        }
        self.live.prune();
        self.put_memory(&handle, staged.doc);
        Ok(handle)
    }

    /// Remove a live binding and its `live:` creature. Files no other binding uses are no longer watched.
    /// Returns the view adjustments the removal caused.
    pub fn live_close(&mut self, name: &str) -> Result<Vec<String>> {
        let name = name.strip_prefix("live:").unwrap_or(name);
        let handle = format!("live:{name}");
        let Some(pos) = self.live.bindings.iter().position(|b| b.handle == handle) else {
            return Err(OntogenError::new("live.unknown_binding", format!("no live binding named `{handle}`"))
                .subject(handle)
                .hint(format!("bound: {}", self.live.handles().join(", "))));
        };
        self.live.bindings.remove(pos);
        self.remove_memory(&handle);
        self.live.prune();
        let mut notes = Vec::new();
        if self.view.creature.as_deref() == Some(handle.as_str()) {
            self.view.creature = None;
            notes.push(format!("creature cleared: `{handle}` was closed"));
        }
        if self.view.compare_with.as_deref() == Some(handle.as_str()) {
            self.view.compare_with = None;
            notes.push(format!("compare_with cleared: `{handle}` was closed"));
        }
        Ok(notes)
    }

    /// Watch a directory of WGSL shaders and hot-reload render pipelines from it. The directory's
    /// WGSL is validated without a GPU first; when invalid, `shader.compile_failed` is returned and
    /// nothing changes.
    pub fn live_shaders(&mut self, dir: &Path) -> Result<Vec<String>> {
        let files = load_shader_dir(dir)?;
        validate_shader_files(&files)?;
        if let Some(r) = self.renderer_mut() {
            r.reload_shaders(dir)?;
        }
        self.shader_dir = Some(dir.to_path_buf());
        self.live.shaders = ShaderWatch {
            files: files.iter().map(|f| f.path.clone()).collect(),
            applied: files.iter().map(|f| (f.path.clone(), f.hash.clone())).collect(),
            last_rejection: None,
        };
        for f in &files {
            self.live.watch_file(&f.path, f.hash.clone());
        }
        self.live.prune();
        let mut names: Vec<String> = files.iter().map(|f| f.path.display().to_string()).collect();
        names.sort();
        Ok(names)
    }

    /// Synchronisation state of every live binding.
    pub fn live_status(&self) -> Vec<BindingStatus> {
        self.live.statuses()
    }

    /// Record that applying the shader directory failed when the renderer was created: the event is
    /// logged now and returned by the next `live_poll`.
    pub(crate) fn note_shader_rejection(&mut self, dir: &Path, error: OntogenError) {
        let mut event = ReloadEvent::new(ReloadKind::Shader, ReloadStatus::Rejected, &[dir.to_path_buf()]);
        event.changed = vec![Resource::ShaderSource];
        event.invalidated = invalidated_by(&[Resource::ShaderSource]);
        event.compatibility = Some(Compatibility::Presentation);
        event.error = Some(error);
        event.generation = self.next_generation();
        self.live.push_log(event.clone());
        self.live.undelivered.push(event);
    }

    /// Detect and process every live binding whose files changed. Returns the events produced by this call:
    /// one per binding, plus one for the shader directory when its files changed.
    pub fn live_poll(&mut self) -> Vec<ReloadEvent> {
        let _ = self.live.has_pending(); // drain wake-ups; content hashes decide what changed
        let mut out = std::mem::take(&mut self.live.undelivered);
        let delivered = out.len();

        let mut snapshot: Snapshot = BTreeMap::new();
        let paths: Vec<PathBuf> = self.live.seen.keys().cloned().collect();
        for path in paths {
            let state = match std::fs::read(&path) {
                Ok(bytes) => {
                    let hash = hash_bytes(&bytes);
                    self.live.seen.insert(path.clone(), hash.clone());
                    Ok(FileData { bytes, hash })
                }
                Err(e) => Err(e.to_string()),
            };
            snapshot.insert(path, state);
        }

        for i in 0..self.live.bindings.len() {
            if let Some(event) = self.poll_binding(i, &snapshot) {
                out.push(event);
            }
        }
        if let Some(event) = self.poll_shaders(&snapshot) {
            out.push(event);
        }
        for event in out.iter_mut().skip(delivered) {
            event.generation = self.next_generation();
            self.live.push_log(event.clone());
        }
        out
    }

    fn next_generation(&mut self) -> u64 {
        self.live.generation += 1;
        self.live.generation
    }

    fn poll_binding(&mut self, idx: usize, snapshot: &Snapshot) -> Option<ReloadEvent> {
        let (handle, seed, species_path, events_path, art_path) = {
            let b = &self.live.bindings[idx];
            (b.handle.clone(), b.seed, b.species_path.clone(), b.events_path.clone(), b.art_path.clone())
        };
        let mut missing: Vec<PathBuf> = Vec::new();
        let mut dirty: Vec<(PathBuf, ContentHash)> = Vec::new();
        {
            let b = &self.live.bindings[idx];
            for path in b.files() {
                match snapshot.get(path) {
                    Some(Ok(file)) => {
                        if b.applied.get(path) != Some(&file.hash) {
                            dirty.push((path.to_path_buf(), file.hash.clone()));
                        }
                    }
                    _ => missing.push(path.to_path_buf()),
                }
            }
        }
        let kind_of = |files: &[PathBuf]| {
            let species = files.contains(&species_path);
            let events = events_path.as_ref().is_some_and(|p| files.contains(p));
            let art = art_path.as_ref().is_some_and(|p| files.contains(p));
            match (species, events, art) {
                (false, false, true) => ReloadKind::Art,
                (true, true, _) | (true, _, true) | (_, true, true) => ReloadKind::Both,
                (false, true, false) => ReloadKind::Events,
                _ => ReloadKind::Species,
            }
        };

        if !missing.is_empty() {
            let b = &mut self.live.bindings[idx];
            let newly: Vec<PathBuf> = missing.iter().filter(|m| !b.missing.contains(m)).cloned().collect();
            b.missing = missing.clone();
            b.in_sync = false;
            if newly.is_empty() {
                return None;
            }
            let error = OntogenError::new(
                "live.file_missing",
                format!("cannot read {}", missing.iter().map(|p| format!("`{}`", p.display())).collect::<Vec<_>>().join(", ")),
            )
            .subjects(missing.iter().map(|p| p.display().to_string()))
            .hint("the last good creature stays active; the binding is retried on every poll");
            b.last_error = Some(error.clone());
            let mut event = ReloadEvent::new(kind_of(&missing), ReloadStatus::Missing, &missing);
            event.handle = Some(handle);
            event.error = Some(error);
            return Some(event);
        }
        self.live.bindings[idx].missing.clear();

        if dirty.is_empty() {
            let b = &mut self.live.bindings[idx];
            b.in_sync = true;
            b.last_error = None;
            b.last_rejection = None;
            return None;
        }

        let dirty_paths: Vec<PathBuf> = dirty.iter().map(|(p, _)| p.clone()).collect();
        let kind = kind_of(&dirty_paths);
        let events_dirty = events_path.as_ref().is_some_and(|p| dirty_paths.contains(p));
        let species_dirty = dirty_paths.contains(&species_path);
        let art_dirty = art_path.as_ref().is_some_and(|p| dirty_paths.contains(p));

        fn bytes_of<'a>(snapshot: &'a Snapshot, path: &Path) -> &'a [u8] {
            match snapshot.get(path) {
                Some(Ok(file)) => &file.bytes,
                _ => &[],
            }
        }
        let (created_by, origin) = (self.created_by(), self.origin.clone());
        let current_art = self.live.bindings[idx].art.clone();
        let staged = stage(
            (bytes_of(snapshot, &species_path), &species_path),
            events_path.as_deref().map(|p| (bytes_of(snapshot, p), p)),
            art_path.as_deref().filter(|_| art_dirty).map(|p| (bytes_of(snapshot, p), p)),
            current_art.as_ref(),
            seed,
            &created_by,
            &origin,
        );

        let staged = match staged {
            Ok(s) => s,
            Err(e) => {
                let e = e.subject(handle.clone());
                let key = rejection_key(&dirty);
                let b = &mut self.live.bindings[idx];
                b.in_sync = false;
                b.last_error = Some(e.clone());
                if b.last_rejection.as_ref() == Some(&key) {
                    return None;
                }
                b.last_rejection = Some(key);
                let mut event = ReloadEvent::new(kind, ReloadStatus::Rejected, &dirty_paths);
                event.handle = Some(handle);
                if events_dirty {
                    event.changed.push(Resource::EventLog);
                }
                if art_dirty {
                    event.changed.push(Resource::ArtDirection);
                }
                event.invalidated = invalidated_by(&event.changed);
                event.error = Some(e);
                return Some(event);
            }
        };

        let mut event = ReloadEvent::new(kind, ReloadStatus::Applied, &dirty_paths);
        event.handle = Some(handle.clone());
        let change = classify_species_change(&self.live.bindings[idx].species, &staged.species);
        let mut changed = change.changed.clone();
        if events_dirty && !changed.contains(&Resource::EventLog) {
            changed.push(Resource::EventLog);
        }
        if art_dirty && !changed.contains(&Resource::ArtDirection) {
            changed.push(Resource::ArtDirection);
        }
        event.invalidated = invalidated_by(&changed);
        event.changed = changed;
        if species_dirty {
            event.compatibility = Some(change.compatibility);
            event.note = Some(change.note);
            event.topology_changes = change.topology_changes;
            event.revision_changed = change.revision_changed;
        } else if art_dirty {
            event.compatibility = Some(Compatibility::Presentation);
            event.note = Some(
                "The art direction changed: geometry, textures and clips are rebuilt; genome, development state and the creature's state hash are unchanged."
                    .to_string(),
            );
        }
        let before = self.load_creature(&handle).ok();
        event.creatures.push(ReloadedCreature {
            handle: handle.clone(),
            creature_id_before: before.as_ref().map(|d| d.creature_id.clone()).unwrap_or_default(),
            creature_id_after: staged.doc.creature_id.clone(),
            state_hash_before: before.as_ref().map(|d| d.hashes.state.clone()).unwrap_or_default(),
            state_hash_after: staged.doc.hashes.state.clone(),
            tick: staged.doc.development.tick,
            topology_changed: before.as_ref().map(|d| d.morphology.topology_hash != staged.doc.morphology.topology_hash).unwrap_or(true),
        });

        // Swap: the binding takes the new definition, events and applied hashes together.
        {
            let b = &mut self.live.bindings[idx];
            for path in b.files().into_iter().map(Path::to_path_buf).collect::<Vec<_>>() {
                if let Some(Ok(file)) = snapshot.get(&path) {
                    b.applied.insert(path, file.hash.clone());
                }
            }
            b.species = staged.species;
            b.events = staged.events;
            if let Some(art) = staged.art.clone() {
                b.art = Some(art);
            }
            b.in_sync = true;
            b.last_error = None;
            b.last_rejection = None;
        }
        event.view_adjustments = self.reconcile_view(&handle, &staged.doc);
        event.view_preserved = event.view_adjustments.is_empty();
        if let (Some(art), Some(path)) = (staged.art, art_path.as_ref()) {
            self.set_art(LoadedArt { art, source: path.display().to_string() });
        }
        self.put_memory(&handle, staged.doc);
        Some(event)
    }

    /// Bring the view state back in line with a reloaded creature, returning what was changed.
    fn reconcile_view(&mut self, handle: &str, doc: &CreatureDocument) -> Vec<String> {
        let mut notes = Vec::new();
        if self.view.creature.as_deref() == Some(handle) {
            if let Some(tick) = self.view.timeline_tick {
                if tick > doc.development.tick {
                    self.view.timeline_tick = Some(doc.development.tick);
                    notes.push(format!("timeline_tick {tick} is beyond the creature's tick {}: clamped to {}", doc.development.tick, doc.development.tick));
                }
            }
            if let Some(selection) = self.view.selection.clone() {
                let exists = doc.morphology.nodes.iter().any(|n| n.id == selection) || doc.rig.bones.iter().any(|b| b.id == selection);
                if !exists {
                    self.view.selection = None;
                    notes.push(format!("selection `{selection}` no longer exists: cleared"));
                }
            }
        }
        if let Some(other) = self.view.compare_with.clone() {
            if other != handle && self.load_creature(&other).is_err() {
                self.view.compare_with = None;
                notes.push(format!("compare_with `{other}` no longer resolves: cleared"));
            }
        }
        notes
    }

    fn poll_shaders(&mut self, snapshot: &Snapshot) -> Option<ReloadEvent> {
        let dir = self.shader_dir.clone()?;
        if self.live.shaders.files.is_empty() {
            return None;
        }
        let mut dirty: Vec<(PathBuf, String)> = Vec::new();
        for path in &self.live.shaders.files {
            match snapshot.get(path) {
                Some(Ok(file)) => {
                    if self.live.shaders.applied.get(path) != Some(&file.hash) {
                        dirty.push((path.clone(), file.hash.as_str().to_string()));
                    }
                }
                _ => dirty.push((path.clone(), "missing".to_string())),
            }
        }
        if dirty.is_empty() {
            self.live.shaders.last_rejection = None;
            return None;
        }
        let dirty_paths: Vec<PathBuf> = dirty.iter().map(|(p, _)| p.clone()).collect();
        let mut event = ReloadEvent::new(ReloadKind::Shader, ReloadStatus::Rejected, &dirty_paths);
        event.changed = vec![Resource::ShaderSource];
        event.invalidated = invalidated_by(&[Resource::ShaderSource]);
        event.compatibility = Some(Compatibility::Presentation);
        let outcome = (|| -> Result<Vec<ShaderFile>> {
            let mut files = Vec::new();
            for (name, _) in BUILTIN_SHADERS {
                let path = dir.join(name);
                match snapshot.get(&path) {
                    Some(Ok(file)) => {
                        let source = String::from_utf8(file.bytes.clone())
                            .map_err(|e| OntogenError::new("shader.read_failed", format!("{} is not valid UTF-8: {e}", path.display())).subject(name))?;
                        files.push(ShaderFile { name, path, source, hash: file.hash.clone() });
                    }
                    _ => {
                        return Err(OntogenError::new("shader.read_failed", format!("cannot read {}", path.display()))
                            .subject(name)
                            .hint("a shader directory must contain every built-in shader file name"))
                    }
                }
            }
            validate_shader_files(&files)?;
            if let Some(r) = self.renderer_mut() {
                r.reload_shaders(&dir)?;
            }
            Ok(files)
        })();
        match outcome {
            Ok(files) => {
                self.live.shaders.applied = files.iter().map(|f| (f.path.clone(), f.hash.clone())).collect();
                self.live.shaders.last_rejection = None;
                event.status = ReloadStatus::Applied;
                Some(event)
            }
            Err(e) => {
                if self.live.shaders.last_rejection.as_ref() == Some(&dirty) {
                    return None;
                }
                self.live.shaders.last_rejection = Some(dirty);
                event.error = Some(e);
                Some(event)
            }
        }
    }
}
