//! Headless GUI logic for the RefBench desktop app.
//!
//! Drop assignment, mix detection, and job-state transitions live here so
//! `cargo test --workspace` can run without a display server.

pub mod account;
pub mod bounce_stage;
pub mod drop;
pub mod icon;
pub mod job_state;
pub mod project_fields;
pub mod theme;
pub mod ui_copy;
pub mod update;

pub use account::{
    account_header_label, detail_for_plan, plan_from_auth_me, plan_label, reference_track_unlocked,
    REFERENCE_TRACK_LOCKED_HINT,
};

pub use bounce_stage::{infer_bounce_stage, infer_bounce_stage_from_path, BounceStage};
pub use drop::{
    default_project_title, detect_main_mix_index, expand_dropped_paths, extension_lossy_selection,
    is_gui_audio_path, scan_folder, session_lossy_notice, stem_display_name, LossySelection,
    SessionFiles, ALL_AUDIO_EXTENSIONS, GUI_AUDIO_EXTENSIONS, LOSSLESS_AUDIO_EXTENSIONS,
    LOSSY_FORMAT_WARNING, MAYBE_LOSSY_CONTAINER_NOTE,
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
    check_for_update, enclosing_app_bundle, parse_sha256sums, update_required,
    update_version_label, verify_sha256, CheckDecision, DesktopManifest, UpdateProgress,
    CURRENT_VERSION,
};

/// Default inner window size. Width is ~10% wider than the previous 760 px
/// layout so the email, plan chip, and Sign Out chip fit on one header row.
/// Height is tall enough for the signed-in form, including the extra section
/// spacing, a wrapped Main Mix path, the Reference Bundle dropdown, Analyze &
/// Sync, and the Analysis results card without resizing.
pub const DEFAULT_INNER_SIZE: [f32; 2] = [836.0, 1050.0];
/// Minimum inner window size. The form stays usable through the vertical ScrollArea.
pub const MIN_INNER_SIZE: [f32; 2] = [620.0, 620.0];

#[cfg(test)]
mod viewport_tests {
    use super::{DEFAULT_INNER_SIZE, MIN_INNER_SIZE};

    #[test]
    fn default_window_fits_1080p_and_is_taller_than_the_clipped_layout() {
        assert_eq!(DEFAULT_INNER_SIZE[0], 836.0);
        assert!(
            (DEFAULT_INNER_SIZE[0] / 760.0 - 1.10).abs() < 0.01,
            "default width should be about 10% wider than the previous 760 px layout"
        );
        assert_eq!(DEFAULT_INNER_SIZE[1], 1050.0);
        assert!(
            DEFAULT_INNER_SIZE[1] >= 1050.0,
            "default height must reveal Analyze, the Analysis results card, and bottom padding without resizing"
        );
        assert!(
            DEFAULT_INNER_SIZE[1] <= 1060.0,
            "default height must stay within a 1080p laptop display"
        );
        assert!(MIN_INNER_SIZE[1] <= DEFAULT_INNER_SIZE[1]);
        assert!(MIN_INNER_SIZE[0] <= DEFAULT_INNER_SIZE[0]);
    }
}
