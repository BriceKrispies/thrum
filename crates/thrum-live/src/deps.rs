//! Artifact dependency graph. Sources are inputs; derived nodes name the nodes they are
//! built from. Derived nodes may only depend on nodes that already exist, so the
//! insertion order is always a valid build order and cycles cannot be expressed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Serialize;
use serde_json::{json, Value};

use crate::LiveError;

const LOG_CAPACITY: usize = 256;

/// One invalidation event. `dirty` lists the derived artifacts this event made dirty, in
/// build order. `untouched` lists the derived artifacts that are still valid, sorted.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Invalidation {
    pub seq: u64,
    pub reason: String,
    pub changed: Vec<String>,
    pub dirty: Vec<String>,
    pub untouched: Vec<String>,
}

#[derive(Clone, Debug)]
struct Node {
    deps: Vec<String>,
    is_source: bool,
    builds: u64,
    last_ms: f32,
    dirty: bool,
}

#[derive(Clone, Debug)]
pub struct DepGraph {
    /// Insertion order. Every derived node comes after its dependencies, so this is a
    /// valid build order, and it is the tie-breaker for every listing.
    order: Vec<String>,
    nodes: BTreeMap<String, Node>,
    log: VecDeque<Invalidation>,
    next_seq: u64,
}

impl Default for DepGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl DepGraph {
    pub fn new() -> Self {
        Self { order: Vec::new(), nodes: BTreeMap::new(), log: VecDeque::new(), next_seq: 1 }
    }

    /// Adds an input node with no dependencies.
    pub fn source(&mut self, name: &str) -> Result<(), LiveError> {
        self.insert(name, Vec::new(), true)
    }

    /// Adds an artifact built from `deps`, which must already exist.
    pub fn derived(&mut self, name: &str, deps: &[&str]) -> Result<(), LiveError> {
        if self.nodes.contains_key(name) {
            return Err(LiveError::DuplicateNode(name.to_string()));
        }
        let mut list: Vec<String> = Vec::with_capacity(deps.len());
        for dep in deps {
            if !self.nodes.contains_key(*dep) {
                return Err(LiveError::UnknownNode((*dep).to_string()));
            }
            if !list.iter().any(|d| d.as_str() == *dep) {
                list.push((*dep).to_string());
            }
        }
        self.insert(name, list, false)
    }

    fn insert(&mut self, name: &str, deps: Vec<String>, is_source: bool) -> Result<(), LiveError> {
        if self.nodes.contains_key(name) {
            return Err(LiveError::DuplicateNode(name.to_string()));
        }
        self.nodes.insert(name.to_string(), Node { deps, is_source, builds: 0, last_ms: 0.0, dirty: false });
        self.order.push(name.to_string());
        Ok(())
    }

    /// Marks everything that transitively depends on a changed node as dirty and records
    /// the event. A changed node is dirty only if it also depends on another changed node,
    /// so the changed set itself is not marked (the caller knows what it changed).
    pub fn invalidate(&mut self, changed: &[&str], reason: &str) -> Result<Invalidation, LiveError> {
        for name in changed {
            if !self.nodes.contains_key(*name) {
                return Err(LiveError::UnknownNode((*name).to_string()));
            }
        }
        let dirty = self.downstream(changed);
        let affected: BTreeSet<&str> = dirty.iter().map(String::as_str).collect();
        for name in &dirty {
            if let Some(node) = self.nodes.get_mut(name) {
                node.dirty = true;
            }
        }
        let mut untouched: Vec<String> = self
            .order
            .iter()
            .filter(|name| !affected.contains(name.as_str()))
            .filter(|name| self.nodes.get(*name).is_some_and(|n| !n.is_source && !n.dirty))
            .cloned()
            .collect();
        untouched.sort_unstable();

        let seq = self.next_seq;
        self.next_seq += 1;
        let record = Invalidation { seq, reason: reason.to_string(), changed: changed.iter().map(|s| (*s).to_string()).collect(), dirty, untouched };
        self.log.push_back(record.clone());
        while self.log.len() > LOG_CAPACITY {
            self.log.pop_front();
        }
        Ok(record)
    }

    pub fn is_dirty(&self, name: &str) -> bool {
        self.nodes.get(name).is_some_and(|n| n.dirty)
    }

    /// Currently dirty derived nodes, in build order.
    pub fn dirty(&self) -> Vec<String> {
        self.order.iter().filter(|name| self.nodes.get(*name).is_some_and(|n| n.dirty)).cloned().collect()
    }

    /// Records a successful build: clears the dirty flag, counts the build and stores its
    /// duration.
    pub fn mark_built(&mut self, name: &str, ms: f32) -> Result<(), LiveError> {
        let node = self.nodes.get_mut(name).ok_or_else(|| LiveError::UnknownNode(name.to_string()))?;
        if node.is_source {
            return Err(LiveError::Invalid(format!("`{name}` is a source and is never built")));
        }
        node.dirty = false;
        node.builds += 1;
        node.last_ms = ms;
        Ok(())
    }

    /// Nodes that transitively depend on `name`, in build order. Empty for unknown names.
    pub fn dependents(&self, name: &str) -> Vec<String> {
        if !self.nodes.contains_key(name) {
            return Vec::new();
        }
        self.downstream(&[name])
    }

    /// Invalidation records, oldest first.
    pub fn log(&self) -> Vec<Invalidation> {
        self.log.iter().cloned().collect()
    }

    /// Nodes in insertion order plus the derived build order.
    pub fn describe(&self) -> Value {
        let nodes: Vec<Value> = self
            .order
            .iter()
            .filter_map(|name| {
                self.nodes.get(name).map(|n| {
                    json!({
                        "name": name,
                        "kind": if n.is_source { "source" } else { "derived" },
                        "deps": n.deps,
                        "dirty": n.dirty,
                        "builds": n.builds,
                        "last_ms": n.last_ms,
                    })
                })
            })
            .collect();
        let order: Vec<&String> = self.order.iter().filter(|name| self.nodes.get(*name).is_some_and(|n| !n.is_source)).collect();
        json!({ "nodes": nodes, "order": order })
    }

    /// Nodes that depend, directly or through other such nodes, on any of `seeds`. A seed
    /// is included only if it also depends on a seed. Returned in build order.
    fn downstream(&self, seeds: &[&str]) -> Vec<String> {
        let mut reached: BTreeSet<&str> = seeds.iter().copied().collect();
        let mut out = Vec::new();
        for name in &self.order {
            let Some(node) = self.nodes.get(name) else {
                continue;
            };
            if node.deps.iter().any(|d| reached.contains(d.as_str())) {
                reached.insert(name.as_str());
                out.push(name.clone());
            }
        }
        out
    }
}

/// The standard artifact graph of one creature.
///
/// The graph is a fixed constant; it cannot fail to build. If it ever did, the error is
/// logged and an empty graph is returned.
pub fn creature_graph() -> DepGraph {
    match build_creature_graph() {
        Ok(graph) => graph,
        Err(err) => {
            tracing::error!(error = %err, "creature artifact graph is inconsistent");
            DepGraph::new()
        }
    }
}

fn build_creature_graph() -> Result<DepGraph, LiveError> {
    let mut graph = DepGraph::new();
    for source in ["def.morphology", "def.materials", "def.personality", "def.perception", "def.behavior", "def.motor"] {
        graph.source(source)?;
    }
    graph.derived("blueprint", &["def.morphology"])?;
    graph.derived("surface", &["blueprint"])?;
    graph.derived("skeleton", &["blueprint"])?;
    graph.derived("skin_weights", &["surface", "blueprint"])?;
    graph.derived("paint", &["surface", "def.materials"])?;
    graph.derived("look", &["blueprint", "def.materials"])?;
    graph.derived("gpu_mesh", &["skin_weights", "paint"])?;
    graph.derived("motor_rig", &["skeleton", "def.motor"])?;
    graph.derived("policy", &["def.behavior"])?;
    graph.derived("mind_config", &["def.personality", "def.perception"])?;
    Ok(graph)
}
