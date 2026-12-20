//! Shared RefBench desktop core.
//!
//! Config, OAuth 2.1 PKCE, local report writing, mix/stem DSP, and
//! `/v1/measurements/sync` live here so the CLI and GUI share one path.
//! Audio stays in memory. Only compact statistical feature vectors are uploaded.

pub mod api;
pub mod config;
pub mod job;
pub mod oauth;
pub mod open;
pub mod report;
pub mod sync;

pub use api::{list_collections, search_tracks, CollectionChoice, TrackChoice};
pub use job::{
    finish_pending_job, run_analyze_job, AnalyzeJobOutcome, AnalyzeJobRequest, AnalyzeJobResult,
    JobProgress, PendingAnalyze,
};
pub use sync::ReferenceTarget;
