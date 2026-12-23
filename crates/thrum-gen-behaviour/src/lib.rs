//! `thrum-gen-behaviour`: the runtimes of a creature's motion: the graph runtime [`stage`]
//! (docs/stage.md) and the legacy performer of docs/performer.md, over the shared [`core`].
//!
//! A creature mind sends `Intention` values (`thrum-gen-intent`); the [`Performer`] decides how this
//! body serves them: it checks a repertoire against the body, selects capabilities in a total
//! order, bridges missing preconditions, binds manner and targets to template parameters and
//! slots, derives run-time style from personality and condition, instantiates and compiles
//! (through a byte-bounded cache), and evaluates the slots tick by tick with transitions,
//! injected world plants, live targets and its own follower bank before a single solve. It
//! reports back only through events and the percept.
//!
//! Nothing here reads a mind's motive: personality and condition enter only through
//! [`style_from_personality`].

pub mod bake;
pub mod bind;
pub mod core;
mod events;
mod instance;
mod performer;
pub mod reaction;
pub mod repertoire;
mod run;
mod slots;
pub mod stage;
pub mod templates;
pub mod transition;
pub mod types;

pub use self::core::{cache, followers, style};
pub use bake::{bake_locomotion, bake_repertoire, BakeOptions, BlendEntry, BlendTable, ParamAxis, RepertoireBake, TransitionRow};
pub use bind::{bearing_to, bind, distance_to, quantise_param, BindContext, Bound};
pub use cache::{CacheStats, CompileCache};
pub use followers::{FollowerInput, Followers};
pub use performer::{choose_variant, Performer, SlotView};
pub use reaction::{intention_from_reaction, ReactionView};
pub use repertoire::{
    bridge_search, check_repertoire, explain, explain_selection, rank, select, select_with, specificity, BodyState, Candidate, CandidateOutcome,
};
pub use run::{fold_drop, frame_digest, root_speed, FOLD_MARGIN, LOOP_BLEND_S, PLANT_HOLD_LEN};
pub use slots::INJECTED_TOLERANCE;
pub use style::{combine_authored, performer_style, quantise_style, style_from_personality};
pub use templates::{template_hash, TemplateStore};
pub use transition::{blend_heading, quintic, transition_ticks};
pub use types::*;

pub use thrum_gen_intent::{ExitMode, Intention, IntentionTarget, Percept, PerformerEvent, Posture, Preempt, Reason, SceneFact};
pub use thrum_gen_perform::{Frame, Subject, SIM_DT};
