//! The interchange package: a directory or zip holding a creature document, its species, its
//! event log and its generated artifacts, listed in a hashed manifest.

use crate::glb_validate::validate_glb;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use thrum_gen_core::{
    canonical_bytes, content_hash, events_hash, hash_bytes, pretty_json, ContentHash, CreatureDocument, Diagnostic, EventEnvelope, OntogenError, Result,
    SpeciesDefinition,
};

pub const PACKAGE_FORMAT: &str = "ontogen.package/1";

const MANIFEST: &str = "manifest.json";
const CREATURE: &str = "creature.json";
const SPECIES: &str = "species.json";
const EVENTS: &str = "events.ndjson";
const CURRENT: &str = "current.glb";
const DESIGN: &str = "design.json";
/// Largest single file read from a package.
const MAX_FILE_BYTES: u64 = 1 << 30;

/// Everything that goes into a package.
#[derive(Clone, Debug)]
pub struct PackageContents {
    /// Creature document; `species.inline` and `events.inline` are moved out into their own files.
    pub creature: CreatureDocument,
    pub species: SpeciesDefinition,
    /// Events in log order.
    pub events: Vec<EventEnvelope>,
    pub current_glb: Vec<u8>,
    /// `(stage id, GLB bytes)`.
    pub stages: Vec<(String, Vec<u8>)>,
    /// `(name, PNG bytes)`.
    pub screenshots: Vec<(String, Vec<u8>)>,
    /// `(file name, text)`.
    pub schemas: Vec<(String, String)>,
    /// Tool that wrote the package, e.g. `thrum-gen-cli 0.1.0`.
    pub created_by: String,
    /// `design.json` (docs/design-ir.md, section 13): the resolved design, its revision log and
    /// the generation manifest, as JSON bytes. `None` writes no design file.
    pub design: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    pub path: String,
    pub role: String,
    pub kind: String,
    pub hash: ContentHash,
    pub bytes: u64,
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackageManifest {
    pub format: String,
    pub creature_id: String,
    pub contract: String,
    pub generator_version: String,
    pub species_id: String,
    pub species_revision: u32,
    pub species_hash: ContentHash,
    pub state_hash: ContentHash,
    pub event_count: u64,
    pub created_by: String,
    /// Every file except `manifest.json`, sorted by path.
    pub artifacts: Vec<ManifestEntry>,
}

/// A package read and verified from disk.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedPackage {
    pub manifest: PackageManifest,
    /// With `species.inline` and `events.inline` restored from their files.
    pub creature: CreatureDocument,
    pub species: SpeciesDefinition,
    pub events: Vec<EventEnvelope>,
    /// Every manifest-listed file by relative path (`/` separators), excluding `manifest.json`.
    pub files: BTreeMap<String, Vec<u8>>,
}

fn err(code: &str, message: impl Into<String>) -> OntogenError {
    OntogenError::new(code, message)
}

fn io_err(path: &Path, e: impl std::fmt::Display) -> OntogenError {
    err("package.io", format!("{}: {e}", path.display())).subject(path.display().to_string())
}

const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7",
    "lpt8", "lpt9",
];

/// A name usable as one path segment inside a package. `stem` is the name with the package's own
/// extension (`.glb`, `.png`) removed; it must not be empty.
fn check_name(what: &str, name: &str, stem: &str) -> Result<()> {
    let device = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_lowercase();
    let bad = name.is_empty()
        || stem.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.ends_with(' ')
        || stem.ends_with('.')
        || stem.ends_with(' ')
        || RESERVED_DEVICE_NAMES.contains(&device.as_str())
        || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'));
    if bad {
        return Err(err("package.bad_name", format!("{what} name `{name}` cannot be used as a file name"))
            .subject(name)
            .hint("use letters, digits, `-`, `_` and `.`; no trailing dot or space, no empty name, no Windows device names such as `con` or `nul`"));
    }
    Ok(())
}

/// A relative path made only of safe segments.
fn safe_path(path: &str) -> bool {
    !path.is_empty() && !path.contains('\\') && !path.contains(':') && path.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

struct Built {
    manifest: PackageManifest,
    /// Every file including `manifest.json`.
    files: BTreeMap<String, Vec<u8>>,
}

fn entry(path: &str, role: &str, kind: &str, bytes: &[u8], deps: &[&str]) -> ManifestEntry {
    ManifestEntry {
        path: path.to_string(),
        role: role.to_string(),
        kind: kind.to_string(),
        hash: hash_bytes(bytes),
        bytes: bytes.len() as u64,
        depends_on: deps.iter().map(|d| d.to_string()).collect(),
    }
}

fn build(pkg: &PackageContents) -> Result<Built> {
    let c = &pkg.creature;
    if c.events.count != pkg.events.len() as u64 || c.events.hash != events_hash(&pkg.events)? {
        return Err(err("package.inconsistent", "creature.events count/hash do not match the supplied event list")
            .subject(c.creature_id.clone())
            .hint("recompute events.hash and events.count from the events being written"));
    }
    if c.species.content_hash != content_hash(&pkg.species)? || c.species.id != pkg.species.id || c.species.revision != pkg.species.revision {
        return Err(err("package.inconsistent", "creature.species does not describe the supplied species definition")
            .subject(c.species.id.clone())
            .hint("update species.content_hash, id and revision from the species being written"));
    }

    let mut creature = c.clone();
    creature.species.inline = None;
    creature.species.uri = Some(SPECIES.to_string());
    creature.events.inline = None;
    creature.events.uri = Some(EVENTS.to_string());

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut entries: Vec<ManifestEntry> = Vec::new();
    // Paths compared case-insensitively: two names that differ only in case collide on common
    // file systems.
    let mut seen_lower: BTreeSet<String> = BTreeSet::new();
    let mut add = |path: String, role: String, kind: &str, bytes: Vec<u8>, deps: &[&str]| -> Result<()> {
        if !seen_lower.insert(path.to_lowercase()) {
            return Err(err("package.duplicate", format!("`{path}` appears twice in the package (names are compared ignoring case)")).subject(path));
        }
        entries.push(entry(&path, &role, kind, &bytes, deps));
        files.insert(path, bytes);
        Ok(())
    };

    add(CREATURE.into(), "creature".into(), "json", pretty_json(&creature)?.into_bytes(), &[SPECIES, EVENTS])?;
    add(SPECIES.into(), "species".into(), "json", pretty_json(&pkg.species)?.into_bytes(), &[])?;
    let mut ndjson = Vec::new();
    for e in &pkg.events {
        ndjson.extend_from_slice(&canonical_bytes(e)?);
        ndjson.push(b'\n');
    }
    add(EVENTS.into(), "events".into(), "ndjson", ndjson, &[])?;
    add(CURRENT.into(), "current".into(), "glb", pkg.current_glb.clone(), &[CREATURE])?;
    if let Some(design) = &pkg.design {
        add(DESIGN.into(), "design".into(), "json", design.clone(), &[CREATURE])?;
    }
    for (id, bytes) in &pkg.stages {
        let stem = id.strip_suffix(".glb").unwrap_or(id);
        check_name("stage", id, stem)?;
        add(format!("stages/{stem}.glb"), format!("stage:{stem}"), "glb", bytes.clone(), &[CREATURE])?;
    }
    for (name, bytes) in &pkg.screenshots {
        let stem = name.strip_suffix(".png").unwrap_or(name);
        check_name("screenshot", name, stem)?;
        add(format!("screenshots/{stem}.png"), format!("screenshot:{stem}"), "png", bytes.clone(), &[CREATURE])?;
    }
    for (name, text) in &pkg.schemas {
        check_name("schema", name, name)?;
        add(format!("assets/gen/schemas/{name}"), format!("schema:{name}"), "schema", text.clone().into_bytes(), &[])?;
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));

    let manifest = PackageManifest {
        format: PACKAGE_FORMAT.to_string(),
        creature_id: c.creature_id.clone(),
        contract: c.contract.clone(),
        generator_version: c.generator.version.clone(),
        species_id: pkg.species.id.clone(),
        species_revision: pkg.species.revision,
        species_hash: c.species.content_hash.clone(),
        state_hash: c.hashes.state.clone(),
        event_count: pkg.events.len() as u64,
        created_by: pkg.created_by.clone(),
        artifacts: entries,
    };
    files.insert(MANIFEST.to_string(), pretty_json(&manifest)?.into_bytes());
    Ok(Built { manifest, files })
}

fn is_package_dir(dir: &Path) -> bool {
    fs::read(dir.join(MANIFEST))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("format")?.as_str().map(|f| f.starts_with("ontogen.package/")))
        .unwrap_or(false)
}

fn temp_sibling(target: &Path) -> Result<std::path::PathBuf> {
    let name = target.file_name().ok_or_else(|| err("package.bad_target", format!("`{}` has no file name", target.display())))?;
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    Ok(parent.join(format!(".{}.ontogen-tmp", name.to_string_lossy())))
}

/// Relative paths (`/` separators) of every non-directory entry below `dir`, sorted.
fn list_files(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, prefix)) = stack.pop() {
        for entry in fs::read_dir(&d).map_err(|e| io_err(&d, e))? {
            let entry = entry.map_err(|e| io_err(&d, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let kind = entry.file_type().map_err(|e| io_err(&entry.path(), e))?;
            if kind.is_dir() {
                stack.push((entry.path(), rel));
            } else {
                out.push(rel);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Files in an existing package directory that its manifest does not list.
fn unlisted_files(dir: &Path) -> Result<Vec<String>> {
    let refuse = |message: String| err("package.target_not_empty", message).subject(dir.display().to_string()).hint("choose an empty or new directory");
    let manifest: PackageManifest = fs::read(dir.join(MANIFEST))
        .map_err(|e| io_err(dir, e))
        .and_then(|b| serde_json::from_slice(&b).map_err(|_| refuse(format!("`{}` has a manifest this version cannot read", dir.display()))))?;
    let listed: BTreeSet<&str> = manifest.artifacts.iter().map(|a| a.path.as_str()).collect();
    Ok(list_files(dir)?.into_iter().filter(|f| f != MANIFEST && !listed.contains(f.as_str())).collect())
}

/// First free `<dir>.old-<n>` next to `dir`.
fn aside_name(dir: &Path) -> Result<std::path::PathBuf> {
    let name = dir.file_name().ok_or_else(|| err("package.bad_target", format!("`{}` has no file name", dir.display())))?;
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    (1..10_000u32)
        .map(|n| parent.join(format!("{}.old-{n}", name.to_string_lossy())))
        .find(|p| !p.exists())
        .ok_or_else(|| io_err(dir, "no free name for the replaced copy"))
}

/// Write the package as a directory. The files are written to a temporary sibling first. An existing
/// package is renamed aside, the new one renamed into place, and only then is the old copy removed;
/// if anything fails the old package is put back. A directory that holds anything the manifest does
/// not list is never touched.
pub fn write_package_dir(pkg: &PackageContents, dir: &Path) -> Result<PackageManifest> {
    let built = build(pkg)?;
    let exists = dir.exists();
    if exists {
        if !dir.is_dir() {
            return Err(err("package.target_not_empty", format!("`{}` exists and is not a directory", dir.display())).subject(dir.display().to_string()));
        }
        let non_empty = fs::read_dir(dir).map_err(|e| io_err(dir, e))?.next().is_some();
        if non_empty && !is_package_dir(dir) {
            return Err(err("package.target_not_empty", format!("`{}` is not empty and is not an Ontogen package", dir.display()))
                .subject(dir.display().to_string())
                .hint("choose an empty or new directory"));
        }
        if non_empty {
            let extra = unlisted_files(dir)?;
            if !extra.is_empty() {
                return Err(err(
                    "package.target_not_empty",
                    format!("`{}` holds files the package manifest does not list: {}", dir.display(), extra.join(", ")),
                )
                .subjects(extra)
                .hint("move those files away or choose another directory"));
            }
        }
    }
    let tmp = temp_sibling(dir)?;
    if let Some(parent) = tmp.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    if tmp.exists() {
        fs::remove_dir_all(&tmp).map_err(|e| io_err(&tmp, e))?;
    }
    let written = (|| -> Result<()> {
        fs::create_dir_all(&tmp).map_err(|e| io_err(&tmp, e))?;
        for (path, bytes) in &built.files {
            let target = tmp.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
            }
            fs::write(&target, bytes).map_err(|e| io_err(&target, e))?;
        }
        Ok(())
    })();
    if let Err(e) = written {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if exists {
        let aside = match aside_name(dir) {
            Ok(a) => a,
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        if let Err(e) = fs::rename(dir, &aside) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(io_err(dir, e));
        }
        if let Err(e) = fs::rename(&tmp, dir) {
            let _ = fs::rename(&aside, dir);
            let _ = fs::remove_dir_all(&tmp);
            return Err(io_err(dir, e));
        }
        // The new package is in place; a leftover old copy is harmless.
        let _ = fs::remove_dir_all(&aside);
    } else if let Err(e) = fs::rename(&tmp, dir) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(io_err(dir, e));
    }
    Ok(built.manifest)
}

/// Write the package as a zip. Entries are in sorted path order with a fixed 1980-01-01 timestamp
/// and deflate compression, so identical inputs give identical bytes.
pub fn write_package_zip(pkg: &PackageContents, path: &Path) -> Result<PackageManifest> {
    let built = build(pkg)?;
    if path.is_dir() {
        return Err(err("package.bad_target", format!("`{}` is a directory", path.display())).subject(path.display().to_string()));
    }
    if path.exists() {
        let mut signature = [0u8; 2];
        let is_zip = fs::File::open(path).and_then(|mut f| f.read_exact(&mut signature)).is_ok() && &signature == b"PK";
        if !is_zip {
            return Err(err("package.target_not_package", format!("`{}` exists and is not a zip file; it will not be overwritten", path.display()))
                .subject(path.display().to_string())
                .hint("choose a new file name or remove the file yourself"));
        }
    }
    let zip_err = |e: zip::result::ZipError| err("package.zip", format!("zip writing failed: {e}"));
    let stamp = zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0).map_err(|_| err("package.zip", "cannot build the fixed zip timestamp"))?;
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(stamp).unix_permissions(0o644);
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in &built.files {
        writer.start_file(name.as_str(), options).map_err(zip_err)?;
        writer.write_all(bytes).map_err(|e| err("package.zip", e.to_string()))?;
    }
    let data = writer.finish().map_err(zip_err)?.into_inner();
    let tmp = temp_sibling(path)?;
    if let Some(parent) = tmp.parent() {
        fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    if let Err(e) = fs::write(&tmp, &data) {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(&tmp, e));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(path, e));
    }
    Ok(built.manifest)
}

// ------------------------------------------------------------------ reading

fn load_files(path: &Path, limit: u64) -> Result<BTreeMap<String, Vec<u8>>> {
    if path.is_dir() {
        let mut out = BTreeMap::new();
        let mut stack = vec![(path.to_path_buf(), String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            for entry in fs::read_dir(&dir).map_err(|e| io_err(&dir, e))? {
                let entry = entry.map_err(|e| io_err(&dir, e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                let kind = entry.file_type().map_err(|e| io_err(&entry.path(), e))?;
                if kind.is_dir() {
                    stack.push((entry.path(), rel));
                } else if kind.is_file() {
                    let size = entry.metadata().map_err(|e| io_err(&entry.path(), e))?.len();
                    if size > limit {
                        return Err(err("package.too_large", format!("`{rel}` is {size} bytes")).subject(rel));
                    }
                    out.insert(rel, fs::read(entry.path()).map_err(|e| io_err(&entry.path(), e))?);
                }
            }
        }
        Ok(out)
    } else if path.is_file() {
        let file = fs::File::open(path).map_err(|e| io_err(path, e))?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| err("package.zip", format!("`{}` is not a readable zip: {e}", path.display())).subject(path.display().to_string()))?;
        if archive.has_duplicate_names() {
            return Err(err("package.duplicate", format!("`{}` holds two entries with the same name", path.display())).subject(path.display().to_string()));
        }
        let mut out = BTreeMap::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| err("package.zip", format!("zip entry {i}: {e}")))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().map(|n| n.into_owned()).map_err(|e| err("package.bad_name", format!("zip entry {i} has an unreadable name: {e}")))?;
            if !safe_path(&name) {
                return Err(err("package.bad_name", format!("zip entry `{name}` is not a safe relative path")).subject(name));
            }
            if out.contains_key(&name) {
                return Err(err("package.duplicate", format!("zip entry `{name}` appears twice")).subject(name));
            }
            if entry.size() > limit {
                return Err(err("package.too_large", format!("`{name}` is {} bytes", entry.size())).subject(name));
            }
            // The header size can lie; never read more than one byte past the limit.
            let mut data = Vec::new();
            entry
                .by_ref()
                .take(limit.saturating_add(1))
                .read_to_end(&mut data)
                .map_err(|e| err("package.zip", format!("reading `{name}`: {e}")).subject(name.clone()))?;
            if data.len() as u64 > limit {
                return Err(err("package.too_large", format!("`{name}` is larger than {limit} bytes")).subject(name));
            }
            out.insert(name, data);
        }
        Ok(out)
    } else {
        Err(err("package.not_found", format!("`{}` does not exist", path.display())).subject(path.display().to_string()))
    }
}

struct Parsed {
    manifest: PackageManifest,
    creature: Option<CreatureDocument>,
    species: Option<SpeciesDefinition>,
    events: Option<Vec<EventEnvelope>>,
}

fn push_once(diags: &mut Vec<Diagnostic>, d: Diagnostic) {
    if !diags.iter().any(|x| x.code == d.code && x.subjects == d.subjects) {
        diags.push(d);
    }
}

/// Verify a package's files, collecting every finding.
fn check(files: &BTreeMap<String, Vec<u8>>) -> (Vec<Diagnostic>, Option<Parsed>) {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let Some(manifest_bytes) = files.get(MANIFEST) else {
        diags.push(Diagnostic::error("package.missing_file", "manifest.json is missing").subject(MANIFEST));
        return (diags, None);
    };
    let manifest: PackageManifest = match serde_json::from_slice(manifest_bytes) {
        Ok(m) => m,
        Err(e) => {
            diags.push(Diagnostic::error("package.manifest_invalid", format!("manifest.json does not parse: {e}")).subject(MANIFEST));
            return (diags, None);
        }
    };
    if manifest.format != PACKAGE_FORMAT {
        diags.push(
            Diagnostic::error("package.unsupported_format", format!("package format `{}` is not supported (expected `{PACKAGE_FORMAT}`)", manifest.format))
                .subject(MANIFEST),
        );
        return (diags, None);
    }

    let listed: BTreeSet<&str> = manifest.artifacts.iter().map(|a| a.path.as_str()).collect();
    for a in &manifest.artifacts {
        if !safe_path(&a.path) {
            diags.push(Diagnostic::error("package.bad_name", format!("manifest lists unsafe path `{}`", a.path)).subject(a.path.clone()));
            continue;
        }
        match files.get(&a.path) {
            None => {
                diags.push(Diagnostic::error("package.missing_file", format!("`{}` is listed in the manifest but missing", a.path)).subject(a.path.clone()))
            }
            Some(bytes) => {
                if bytes.len() as u64 != a.bytes {
                    diags.push(
                        Diagnostic::error("package.size_mismatch", format!("`{}` is {} bytes but the manifest records {}", a.path, bytes.len(), a.bytes))
                            .subject(a.path.clone()),
                    );
                }
                let actual = hash_bytes(bytes);
                if actual != a.hash {
                    diags.push(
                        Diagnostic::error("package.hash_mismatch", format!("`{}` hashes to {actual} but the manifest records {}", a.path, a.hash))
                            .subject(a.path.clone())
                            .hint("the file was modified after the package was written"),
                    );
                }
            }
        }
    }
    for path in files.keys() {
        if path != MANIFEST && !listed.contains(path.as_str()) {
            diags.push(Diagnostic::error("package.unlisted_file", format!("`{path}` is not listed in the manifest")).subject(path.clone()));
        }
    }

    let mut parsed = Parsed { manifest, creature: None, species: None, events: None };
    for required in [CREATURE, SPECIES, EVENTS, CURRENT] {
        if !files.contains_key(required) {
            push_once(&mut diags, Diagnostic::error("package.missing_file", format!("`{required}` is missing")).subject(required));
        }
    }
    if let Some(b) = files.get(CREATURE) {
        match serde_json::from_slice::<CreatureDocument>(b) {
            Ok(c) => parsed.creature = Some(c),
            Err(e) => diags.push(Diagnostic::error("package.creature_invalid", format!("creature.json does not parse: {e}")).subject(CREATURE)),
        }
    }
    if let Some(b) = files.get(SPECIES) {
        match serde_json::from_slice::<SpeciesDefinition>(b) {
            Ok(s) => parsed.species = Some(s),
            Err(e) => diags.push(Diagnostic::error("package.species_invalid", format!("species.json does not parse: {e}")).subject(SPECIES)),
        }
    }
    if let Some(b) = files.get(EVENTS) {
        let mut events = Vec::new();
        let mut ok = true;
        for (n, line) in b.split(|&c| c == b'\n').enumerate() {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match serde_json::from_slice::<EventEnvelope>(line) {
                Ok(e) => events.push(e),
                Err(e) => {
                    ok = false;
                    diags.push(
                        Diagnostic::error("package.events_invalid", format!("events.ndjson line {} does not parse: {e}", n + 1))
                            .subject(format!("{EVENTS}:{}", n + 1)),
                    );
                }
            }
        }
        if ok {
            parsed.events = Some(events);
        }
    }

    let m = &parsed.manifest;
    if let Some(events) = &parsed.events {
        if m.event_count != events.len() as u64 {
            diags.push(
                Diagnostic::error("package.events_mismatch", format!("manifest records {} events but events.ndjson holds {}", m.event_count, events.len()))
                    .subject(EVENTS),
            );
        }
        if let Some(c) = &parsed.creature {
            let computed = events_hash(events);
            if c.events.count != events.len() as u64 || computed.as_ref().map(|h| h != &c.events.hash).unwrap_or(true) {
                diags.push(
                    Diagnostic::error("package.events_mismatch", "creature.json events.hash/count do not match events.ndjson".to_string())
                        .subject(EVENTS)
                        .hint("the event log was edited after the creature document was written"),
                );
            }
        }
    }
    if let Some(s) = &parsed.species {
        let computed = content_hash(s);
        let hash_ok = |expected: &ContentHash| computed.as_ref().map(|h| h == expected).unwrap_or(false);
        let creature_ok =
            parsed.creature.as_ref().map(|c| hash_ok(&c.species.content_hash) && c.species.id == s.id && c.species.revision == s.revision).unwrap_or(true);
        if !creature_ok || !hash_ok(&m.species_hash) || m.species_id != s.id || m.species_revision != s.revision {
            diags.push(
                Diagnostic::error(
                    "package.species_mismatch",
                    "species.json does not match the species recorded by the creature document and manifest".to_string(),
                )
                .subject(SPECIES),
            );
        }
    }
    if let Some(c) = &parsed.creature {
        if m.contract != c.contract {
            diags.push(
                Diagnostic::error("package.manifest_mismatch", format!("manifest contract `{}` differs from creature.json `{}`", m.contract, c.contract))
                    .subject(MANIFEST),
            );
        }
        if m.generator_version != c.generator.version {
            diags.push(
                Diagnostic::error(
                    "package.manifest_mismatch",
                    format!("manifest generator_version `{}` differs from creature.json `{}`", m.generator_version, c.generator.version),
                )
                .subject(MANIFEST),
            );
        }
        for asset in &c.assets {
            let matches = m.artifacts.iter().any(|a| a.path == asset.uri && a.hash == asset.hash && a.role == asset.role);
            if !matches {
                push_once(
                    &mut diags,
                    Diagnostic::error(
                        "package.asset_mismatch",
                        format!("creature asset `{}` has no manifest entry with the same path, hash and role", asset.uri),
                    )
                    .subject(asset.uri.clone()),
                );
            }
        }
        if m.state_hash != c.hashes.state {
            diags.push(
                Diagnostic::error(
                    "package.state_mismatch",
                    format!("manifest state_hash {} differs from creature.json hashes.state {}", m.state_hash, c.hashes.state),
                )
                .subject(CREATURE),
            );
        }
        if m.creature_id != c.creature_id {
            diags.push(
                Diagnostic::error("package.state_mismatch", format!("manifest creature_id `{}` differs from creature.json `{}`", m.creature_id, c.creature_id))
                    .subject(CREATURE),
            );
        }
    }
    (diags, Some(parsed))
}

/// Read a package from a directory or a `.zip`, verifying the manifest, every file hash and the
/// consistency of creature, species and events. It does not re-simulate the creature.
pub fn read_package(path: &Path) -> Result<LoadedPackage> {
    read_package_with_limit(path, MAX_FILE_BYTES)
}

/// [`read_package`] with a custom per-file size limit in bytes.
#[doc(hidden)]
pub fn read_package_with_limit(path: &Path, max_file_bytes: u64) -> Result<LoadedPackage> {
    let mut files = load_files(path, max_file_bytes)?;
    let (diags, parsed) = check(&files);
    if let Some(first) = diags.iter().find(|d| d.severity == thrum_gen_core::Severity::Error) {
        let mut e = err(&first.code, first.message.clone()).subjects(first.subjects.clone());
        if let Some(h) = &first.hint {
            e = e.hint(h.clone());
        }
        return Err(e.with_diagnostics(diags));
    }
    let Some(parsed) = parsed else {
        return Err(err("package.manifest_invalid", "package could not be verified"));
    };
    let (Some(mut creature), Some(species), Some(events)) = (parsed.creature, parsed.species, parsed.events) else {
        return Err(err("package.missing_file", "creature.json, species.json or events.ndjson is missing"));
    };
    creature.species.inline = Some(species.clone());
    creature.events.inline = Some(events.clone());
    let listed: BTreeSet<&str> = parsed.manifest.artifacts.iter().map(|a| a.path.as_str()).collect();
    files.retain(|name, _| listed.contains(name.as_str()));
    Ok(LoadedPackage { manifest: parsed.manifest, creature, species, events, files })
}

/// Run every package check, collecting all findings (errors and warnings) instead of stopping at
/// the first, and validate each GLB with [`validate_glb`].
pub fn validate_package(path: &Path) -> Vec<Diagnostic> {
    let files = match load_files(path, MAX_FILE_BYTES) {
        Ok(f) => f,
        Err(e) => {
            let mut d = Diagnostic::error(&e.code, e.message.clone());
            d.subjects = e.subjects.clone();
            return vec![d];
        }
    };
    let (mut diags, _) = check(&files);
    for (name, bytes) in &files {
        if !name.ends_with(".glb") {
            continue;
        }
        let report = validate_glb(bytes);
        for d in report.errors.into_iter().chain(report.warnings) {
            let mut d = d;
            d.message = format!("{name}: {}", d.message);
            d.subjects.insert(0, name.clone());
            diags.push(d);
        }
    }
    diags
}
