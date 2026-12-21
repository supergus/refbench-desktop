//! Desktop GUI labels and chip metrics shared with unit tests.

/// Main Mix picker. The previous copy was `Choose Main Mix…`.
pub const CHOOSE_MIX_LABEL: &str = "Choose Mix…";
/// Folder picker that can assign both the mix and bus stems.
pub const CHOOSE_FOLDER_LABEL: &str = "Choose Folder w/ Mix & Stems…";
/// Promote a bus stem to the Main Mix slot.
pub const MAKE_MIX_LABEL: &str = "Make Mix";
/// Remove a bus stem from the session.
pub const REMOVE_STEM_LABEL: &str = "Remove";
pub const ANALYZE_SYNC_LABEL: &str = "Analyze & Sync";
pub const ANALYZE_LOCAL_LABEL: &str = "Analyze Locally";
pub const SIGN_OUT_LABEL: &str = "Sign Out";
pub const REFERENCE_AGENT_LABEL: &str = "Let my agent pick";
pub const REFERENCE_BUNDLE_LABEL: &str = "Reference Bundle";
pub const REFERENCE_TRACK_LABEL: &str = "Reference Track";

pub const SECTION_MAIN_MIX: &str = "MAIN MIX";
pub const SECTION_BUS_STEMS: &str = "BUS STEMS";
pub const SECTION_BOUNCE_STAGE: &str = "BOUNCE STAGE";
pub const SECTION_REFERENCE_TARGET: &str = "REFERENCE TARGET (OPTIONAL)";

/// Remaining width for a Bus Stems filename after the trailing action buttons.
pub fn stem_filename_width(row_width: f32, buttons_width: f32, spacing: f32) -> f32 {
    (row_width - buttons_width - spacing).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::plan_label;
    use crate::bounce_stage::BounceStage;
    use crate::theme::{PLAN_CHIP_MIN_WIDTH, PLAN_CHIP_PAD_X, PLAN_CHIP_PAD_Y};

    #[test]
    fn desktop_button_labels_match_the_v1_0_5_copy() {
        assert_eq!(CHOOSE_MIX_LABEL, "Choose Mix…");
        assert_eq!(CHOOSE_FOLDER_LABEL, "Choose Folder w/ Mix & Stems…");
        assert_eq!(MAKE_MIX_LABEL, "Make Mix");
        assert_eq!(REMOVE_STEM_LABEL, "Remove");
        assert_eq!(ANALYZE_SYNC_LABEL, "Analyze & Sync");
        assert_eq!(ANALYZE_LOCAL_LABEL, "Analyze Locally");
        assert_eq!(SIGN_OUT_LABEL, "Sign Out");
        assert_ne!(CHOOSE_MIX_LABEL, "Choose Main Mix…");
        assert_ne!(CHOOSE_FOLDER_LABEL, "Choose Folder…");
        assert_ne!(MAKE_MIX_LABEL, "Make Main");
    }

    #[test]
    fn toggle_and_section_labels_stay_stable() {
        assert_eq!(BounceStage::Mix.label(), "Mix / Pre-Master");
        assert_eq!(BounceStage::Master.label(), "Master");
        assert_eq!(REFERENCE_AGENT_LABEL, "Let my agent pick");
        assert_eq!(REFERENCE_BUNDLE_LABEL, "Reference Bundle");
        assert_eq!(REFERENCE_TRACK_LABEL, "Reference Track");
        assert_eq!(SECTION_MAIN_MIX, "MAIN MIX");
        assert_eq!(SECTION_BUS_STEMS, "BUS STEMS");
        assert_eq!(SECTION_BOUNCE_STAGE, "BOUNCE STAGE");
        assert_eq!(SECTION_REFERENCE_TARGET, "REFERENCE TARGET (OPTIONAL)");
    }

    #[test]
    fn plan_chip_labels_and_pill_metrics() {
        assert_eq!(plan_label(Some("free")), "Free");
        assert_eq!(plan_label(Some("core")), "Core");
        assert_eq!(plan_label(Some("pro")), "Pro");
        assert_eq!(plan_label(Some("commercial")), "Commercial / OEM");
        for label in ["Free", "Core", "Pro"] {
            assert!(
                label.len() <= 4,
                "{label} is a short plan chip label that needs extra horizontal padding"
            );
        }
        let estimated_height = 12.0 + PLAN_CHIP_PAD_Y * 2.0;
        let estimated_width = PLAN_CHIP_MIN_WIDTH + PLAN_CHIP_PAD_X * 2.0;
        assert!(estimated_width > estimated_height);
        assert!(PLAN_CHIP_MIN_WIDTH >= 52.0);
        assert!(PLAN_CHIP_PAD_X >= 14.0);
    }

    #[test]
    fn stem_filename_width_reserves_space_for_make_mix_and_remove() {
        let remaining = stem_filename_width(560.0, 160.0, 8.0);
        assert_eq!(remaining, 392.0);
        assert!(remaining < 560.0);
        assert_eq!(stem_filename_width(100.0, 160.0, 8.0), 0.0);
    }
}
