//! Headless GUI logic for the RefBench desktop app.
//!
//! Drop assignment, mix detection, and job-state transitions live here so
//! `cargo test --workspace` can run without a display server.

pub mod bounce_stage;
pub mod drop;
pub mod icon;
pub mod job_state;
pub mod project_fields;
pub mod theme;
pub mod update;

pub use bounce_stage::{infer_bounce_stage, infer_bounce_stage_from_path, BounceStage};
pub use drop::{
    default_project_title, detect_main_mix_index, expand_dropped_paths, extension_lossy_selection,
    is_gui_audio_path, scan_folder, session_lossy_notice, LossySelection, SessionFiles,
    ALL_AUDIO_EXTENSIONS, GUI_AUDIO_EXTENSIONS, LOSSLESS_AUDIO_EXTENSIONS, LOSSY_FORMAT_WARNING,
    MAYBE_LOSSY_CONTAINER_NOTE,
};
pub use icon::{decode_app_icon, DecodedIcon};
pub use job_state::{
    has_analyze_destination, AnalyzeState, LoginState, NO_OUTPUT_DESTINATION_HINT,
};
pub use project_fields::{
    optional_field_value, visible_project_field, VisibleProjectField, PROJECT_TITLE_HINT,
    REVISION_LABEL_HINT,
};
pub use update::{
    check_for_update, enclosing_app_bundle, parse_sha256sums, update_required, verify_sha256,
    CheckDecision, DesktopManifest, UpdateProgress, CURRENT_VERSION,
};
