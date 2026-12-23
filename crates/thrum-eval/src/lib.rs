//! Evaluation: scripted scenarios, automated motion metrics, scores, baselines,
//! a result store and review reports.
//!
//! Scores here are proxies for measurable defects. They do not establish that motion
//! looks alive; a person still has to review the output.

pub mod baseline;
pub mod metrics;
pub mod report;
pub mod run;
pub mod scenario;
pub mod score;
pub mod store;

pub use baseline::{compare_to_baseline, Comparison, MetricChange, Tolerances};
pub use metrics::{MetricsAccumulator, MotionMetrics, DISCONTINUITY_ACCEL};
pub use report::markdown;
pub use run::{run, run_checked, setup, ActorResult, ExpectationResult, RunOutput, ScenarioResult};
pub use scenario::{by_id, library, Actor, Expectation, Scenario};
pub use score::{score, Scores};
pub use store::Store;

#[derive(Debug, thiserror::Error)]
pub enum EvalError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("simulation error: {0}")]
    Sim(String),
    #[error("unknown scenario `{0}`")]
    UnknownScenario(String),
    #[error("invalid: {0}")]
    Invalid(String),
}
