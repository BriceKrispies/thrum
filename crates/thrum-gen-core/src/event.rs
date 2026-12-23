//! Developmental event envelope (`ontogen.event/1`) and canonical development state.

use crate::canonical::ContentHash;
use crate::fixed::Fx;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const EVENT_SCHEMA: &str = "ontogen.event/1";

/// One entry of a creature's ordered history.
///
/// Ordering key is `(tick, seq, id)`. JSON form:
/// `{"schema":"ontogen.event/1","id":"ev-0003","creature_id":"cr-…","tick":120,"seq":0,
///   "type":"activity","params":{"activity":"swimming","intensity":0.8,"duration":40},
///   "source":{"origin":"cli"}}`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Must equal [`EVENT_SCHEMA`].
    pub schema: String,
    /// Unique within the creature's log.
    pub id: String,
    /// Creature the event belongs to. An empty string means "the creature it is applied to".
    #[serde(default)]
    pub creature_id: String,
    /// Logical tick at which the event starts.
    pub tick: u64,
    /// Tie-breaker for events on the same tick.
    #[serde(default)]
    pub seq: u32,
    #[serde(flatten)]
    pub kind: EventKind,
    #[serde(default)]
    pub source: EventSource,
}

impl EventEnvelope {
    pub fn order_key(&self) -> (u64, u32, &str) {
        (self.tick, self.seq, self.id.as_str())
    }
    /// Snake-case type name, e.g. `time_advance`.
    pub fn type_name(&self) -> &'static str {
        self.kind.type_name()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct EventSource {
    /// Who produced the event: `cli`, `service`, `studio`, `game:<name>`, …
    #[serde(default)]
    pub origin: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "params", rename_all = "snake_case")]
pub enum EventKind {
    /// Let `ticks` of time pass (growth, decay, adaptation all integrate).
    TimeAdvance { ticks: u64 },
    /// A maturation push or setback: `amount` is added to maturation progress (bounded).
    Growth { amount: Fx },
    /// Feeding. `quality` in `0..2` (1 is neutral); held for `duration` ticks.
    Nutrition { quality: Fx, duration: u32 },
    /// Exposure to an environmental `factor` (`cold`, `heat`, `altitude`, `sun`, …).
    Environment { factor: String, intensity: Fx, duration: u32 },
    /// Physical `activity` (`swimming`, `jumping`, `running`, `climbing`, `digging`, …).
    Activity { activity: String, intensity: Fx, duration: u32 },
    /// Physical damage to an anatomical node.
    Injury {
        /// Node id, e.g. `horn.left`, `torso`, `leg.front.right`.
        target: String,
        injury: InjuryKind,
        /// `0..1`.
        severity: Fx,
        /// Stable local coordinates on the target (see [`AnchorCoord`]); defaults to mid-structure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<AnchorCoord>,
    },
    /// Healing of the injury created by event `injury_id` by `amount` (`0..1`).
    Recovery { injury_id: String, amount: Fx },
    /// Behavioural conditioning toward a `behavior` (`bold`, `alert`, `calm`, `playful`, …).
    Conditioning { behavior: String, strength: Fx },
    /// A cosmetic mark or attachment anchored to a node.
    Cosmetic {
        target: String,
        /// `marking`, `dye`, `tag`, `band`.
        cosmetic: String,
        /// `#rrggbb`.
        color: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<AnchorCoord>,
        /// Radius in metres.
        size: Fx,
    },
    /// Attempt to activate a dormant `rare` feature.
    RareActivation { feature: String },
    /// An experience with others: `handled`, `play`, `isolation`, `conflict`, `bonding`.
    /// `valence` in `-1..1` (bad to good), `intensity` in `0..1`.
    Social { kind: String, valence: Fx, intensity: Fx },
    /// Practice of a `skill` (`fetch`, `climb`, `swim`, ...); `amount` in `0..1`.
    Learning { skill: String, amount: Fx },
}

impl EventKind {
    pub fn type_name(&self) -> &'static str {
        match self {
            EventKind::TimeAdvance { .. } => "time_advance",
            EventKind::Growth { .. } => "growth",
            EventKind::Nutrition { .. } => "nutrition",
            EventKind::Environment { .. } => "environment",
            EventKind::Activity { .. } => "activity",
            EventKind::Injury { .. } => "injury",
            EventKind::Recovery { .. } => "recovery",
            EventKind::Conditioning { .. } => "conditioning",
            EventKind::Cosmetic { .. } => "cosmetic",
            EventKind::RareActivation { .. } => "rare_activation",
            EventKind::Social { .. } => "social",
            EventKind::Learning { .. } => "learning",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjuryKind {
    /// Surface wound that leaves a scar.
    Scar,
    /// Breaks the distal part off a rigid structure (horn, ear tip, tail tip).
    Truncate,
    /// Removes the structure entirely.
    Loss,
    /// Deep damage that weakens a limb (affects posture and gait).
    Fracture,
}

/// Position on an anatomical node that survives remeshing.
///
/// `t` runs `0..1` from the node's root to its tip along its segment chain;
/// `angle` is `0..1` turns around the chain axis starting at the node's `up`
/// direction; `depth` is `0` on the axis and `1` on the surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorCoord {
    pub t: Fx,
    pub angle: Fx,
    #[serde(default = "one")]
    pub depth: Fx,
}

fn one() -> Fx {
    Fx::ONE
}

impl Default for AnchorCoord {
    fn default() -> Self {
        AnchorCoord { t: Fx::HALF, angle: Fx::from_raw(1 << 14), depth: Fx::ONE }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorStatus {
    /// The anchored node exists.
    Active,
    /// The node was truncated past the anchor; it moved to the new tip.
    Migrated,
    /// The node no longer exists; the anchor is kept for history but not drawn.
    Orphaned,
}

/// A persistent feature tied to semantic anatomy rather than vertex indices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureAnchor {
    /// Stable id (the id of the event that created it).
    pub id: String,
    /// `scar`, `truncation`, `marking`, `dye`, `tag`, `band`.
    pub kind: String,
    /// Anatomical node id the anchor lives on.
    pub node: String,
    pub coord: AnchorCoord,
    /// Radius in metres.
    pub size: Fx,
    /// `0..1` visual strength (scars fade with recovery but never below their permanent floor).
    pub strength: Fx,
    /// `#rrggbb` for cosmetics; empty for scars.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    pub created_tick: u64,
    pub status: AnchorStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Injury {
    /// Id of the injury event.
    pub id: String,
    pub target: String,
    pub injury: InjuryKind,
    pub severity: Fx,
    /// `0..1` share of the non-permanent part that has healed.
    pub healed: Fx,
    pub tick: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureActivation {
    pub tick: u64,
    /// Event that caused the activation (the time-advancing event for automatic ones).
    pub event_id: String,
}

/// One bounded change to one state variable, attributed to the event that caused it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Contribution {
    pub event_id: String,
    /// State variable, e.g. `adapt.aquatic`, `growth`, `feature.horns`, `injury.horn.left`.
    pub variable: String,
    pub delta: Fx,
    /// Tick at which the event's influence on this variable ended.
    pub tick: u64,
}

/// Canonical developmental state. Everything here is deterministic fixed-point data.
///
/// The four kinds of state are kept apart:
/// * inherited — the genome (not stored here);
/// * temporary — `exposure`, `nutrition`, which decay;
/// * persistent adaptation — `adaptations`, `conditioning`, `maturation`;
/// * permanent — `injuries`, `anchors`, `features`, `removed`, `truncated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct DevelopmentState {
    pub tick: u64,
    /// Current life-stage id.
    pub stage: String,
    /// Maturation progress `0..1` (integrated growth, before the growth curve).
    pub maturation: Fx,
    /// Shaped growth `0..1` (`maturation` through the species growth curve).
    pub growth: Fx,
    /// `0..1`, rises after the species' `elder_tick`.
    pub elder: Fx,
    /// Current nutrition level (`1` is neutral).
    pub nutrition: Fx,
    /// Ticks the current nutrition level is still held before drifting back.
    pub nutrition_hold: u32,
    /// Lifetime mean nutrition, used by expressions as `adapt.nourishment` (`-1..1` around neutral).
    pub nourishment: Fx,
    /// Temporary exposure per response rule id (read in expressions as `temp.<rule id>`).
    pub exposure: BTreeMap<String, Fx>,
    /// Per response rule id, the id of the last event that added exposure to it.
    /// Adaptation driven by that exposure is attributed to this event in the ledger.
    pub exposure_source: BTreeMap<String, String>,
    /// Persistent adaptation per response target.
    pub adaptations: BTreeMap<String, Fx>,
    /// Behavioural conditioning per behaviour, `-1..1`.
    pub conditioning: BTreeMap<String, Fx>,
    /// Active features keyed by feature id.
    pub features: BTreeMap<String, FeatureActivation>,
    pub injuries: Vec<Injury>,
    pub anchors: Vec<FeatureAnchor>,
    /// Node ids removed by `loss` injuries.
    pub removed: Vec<String>,
    /// Remaining length fraction of truncated nodes, keyed by node id.
    pub truncated: BTreeMap<String, Fx>,
    /// Social experience balance per kind, `-1..1` (read in expressions as `social.<kind>`).
    #[serde(default)]
    pub social: BTreeMap<String, Fx>,
    /// Learned skills, `0..1` (read in expressions as `skill.<name>`).
    #[serde(default)]
    pub skills: BTreeMap<String, Fx>,
    /// Ids of every applied event, in application order (idempotency ledger).
    pub applied: Vec<String>,
    /// Full ordering key `(tick, seq, id)` of the last applied event. The empty id of the default
    /// value sorts before every real event id.
    pub last_order: (u64, u32, String),
    /// Causal ledger: which event moved which variable by how much.
    pub ledger: Vec<Contribution>,
}

/// Reference to (and optionally the content of) an ordered event log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct EventLogRef {
    pub count: u64,
    /// Hash of the canonical JSON array of events.
    pub hash: ContentHash,
    /// Events inlined in standalone creature files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<Vec<EventEnvelope>>,
    /// Relative path to an NDJSON log inside an interchange package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}
