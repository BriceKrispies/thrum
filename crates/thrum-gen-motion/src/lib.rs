//! `thrum-gen-motion`: the motion IR as data (docs/motion-ir.md).
//!
//! Performances, templates, styles, scenes with their pure height queries, pose libraries and
//! repertoires; canonical JSON; structural validation; revisions, branches, rollback and diff.
//! There is no evaluation and no creature here: verbs that need evaluated values take an
//! [`ops::Evaluator`] supplied by the evaluating crate.

pub mod canonical;
pub mod diff;
pub mod elements;
pub mod ir;
pub mod ops;
pub mod poselib;
pub mod repertoire;
pub mod revise;
pub mod scene;
pub mod select;
pub mod start;
pub mod style;
pub mod template;
pub mod template_store;
pub mod time;
pub mod track;
mod util;
pub mod validate;

pub use canonical::{canonical_bytes, canonical_string, canonical_value, content_hash, from_json, from_value, resolved_hash};
pub use diff::{diff, key_address, ElementChange, ElementRef, MotionDiff};
pub use elements::{element_ids, nearest_ids, ElementKind};
pub use ir::*;
pub use ops::{apply_primitive, expand, expand_with_diagnostics, mirror_channel, time_refs, Evaluator, MotionOp};
pub use poselib::{validate_pose_library, NamedPose, PoseLibrary, POSE_SCHEMA};
pub use repertoire::*;
pub use revise::{
    adopt, apply, branch, check_eval_version, document_hash, load_document, parse_document, preview, resolve, resolve_active, rollback, validate_document,
    write_document, Applied, MotionLog, MotionRevision, PerformanceDocument, Preview, RevisionDraft, LOG_PREFIX, MOTION_SCHEMA,
};
pub use scene::{validate_scene, Ground, Scene, Shape, Surface, Target, TargetKey, SCENE_SCHEMA};
pub use start::{GaitClocks, StartStateDoc, SupportStartDoc, SupportStateDoc};
pub use style::{style_key, style_keys, validate_style, Style, StyleKey, StyleKeyInfo, StyleRange, STYLE_KEYS, STYLE_SCHEMA};
pub use template::{check_template, instantiate, template_beats, MotionTemplate, ParamDecl, TargetSlot, TEMPLATE_SCHEMA};
pub use template_store::{template_hash, TemplateStore};
pub use time::{Anchor, Beat, Duration, Ease, EmotionKey, ResolvedBeat, Span, TimeRef, Timeline, Timing};
pub use track::{Extrapolate, Interp, Key, Tangent, Track};
pub use util::is_slug;
pub use validate::{validate, CYCLES, GESTURES, LEGACY_ANIMATIONS};
