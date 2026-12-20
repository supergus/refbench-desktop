//! Project Title and Revision Label copy, hint display, and empty-state values.
//!
//! Hint strings are placeholders only. They are never written into the session
//! fields and never used as sync/save fallbacks.

/// Suggested Project Title shown while the field is empty.
pub const PROJECT_TITLE_HINT: &str = "Night Bus";

/// Suggested Revision Label shown while the field is empty.
pub const REVISION_LABEL_HINT: &str = "v1, Mix 2, ...";

/// What a project field should paint: muted hint, or the user's entered text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleProjectField<'a> {
    pub text: &'a str,
    pub is_hint: bool,
}

/// Empty fields show the hint. Any typed character replaces the hint.
pub fn visible_project_field<'a>(value: &'a str, hint: &'a str) -> VisibleProjectField<'a> {
    if value.is_empty() {
        VisibleProjectField {
            text: hint,
            is_hint: true,
        }
    } else {
        VisibleProjectField {
            text: value,
            is_hint: false,
        }
    }
}

/// Trimmed field text for analyze/sync, or `None` when the user left it blank.
/// Placeholder hints are never substituted for an empty field.
pub fn optional_field_value(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drop::SessionFiles;
    use crate::theme::{MUTED, TEXT};

    #[test]
    fn revision_label_hint_includes_ellipsis_and_fields_start_empty() {
        assert_eq!(REVISION_LABEL_HINT, "v1, Mix 2, ...");
        assert_eq!(PROJECT_TITLE_HINT, "Night Bus");
        let session = SessionFiles::new();
        assert!(session.revision_label.is_empty());
        assert!(session.project_title.is_empty());
        assert_ne!(session.revision_label, REVISION_LABEL_HINT);
        assert_ne!(session.project_title, PROJECT_TITLE_HINT);
    }

    #[test]
    fn empty_fields_show_muted_hints_and_typed_text_replaces_them() {
        let empty_revision = visible_project_field("", REVISION_LABEL_HINT);
        assert_eq!(empty_revision.text, "v1, Mix 2, ...");
        assert!(empty_revision.is_hint);

        let typed_revision = visible_project_field("v2, Print", REVISION_LABEL_HINT);
        assert_eq!(typed_revision.text, "v2, Print");
        assert!(!typed_revision.is_hint);

        let empty_title = visible_project_field("", PROJECT_TITLE_HINT);
        assert_eq!(empty_title.text, PROJECT_TITLE_HINT);
        assert!(empty_title.is_hint);

        let typed_title = visible_project_field("Night Bus", PROJECT_TITLE_HINT);
        assert_eq!(typed_title.text, "Night Bus");
        assert!(!typed_title.is_hint);
    }

    #[test]
    fn blank_revision_label_and_title_are_omitted_instead_of_using_hints() {
        assert_eq!(optional_field_value(""), None);
        assert_eq!(optional_field_value("   "), None);
        assert_eq!(
            optional_field_value("v1, Mix 2, ..."),
            Some("v1, Mix 2, ...")
        );
        assert_eq!(optional_field_value("  Night Bus  "), Some("Night Bus"));

        let mut session = SessionFiles::new();
        assert_eq!(optional_field_value(&session.revision_label), None);
        assert_eq!(optional_field_value(&session.project_title), None);

        session.revision_label = "v3, Radio edit".into();
        session.project_title = "Night Bus".into();
        assert_eq!(
            optional_field_value(&session.revision_label),
            Some("v3, Radio edit")
        );
        assert_eq!(
            optional_field_value(&session.project_title),
            Some("Night Bus")
        );
    }

    #[test]
    fn dropping_audio_does_not_prefill_revision_label_from_the_hint() {
        let mut session = SessionFiles::new();
        session
            .apply_paths(&[std::path::PathBuf::from("/tmp/Night Bus Mix.wav")])
            .unwrap();
        assert_eq!(session.project_title, "Night Bus Mix");
        assert!(session.revision_label.is_empty());
        assert_eq!(
            visible_project_field(&session.revision_label, REVISION_LABEL_HINT).text,
            REVISION_LABEL_HINT
        );
        assert!(visible_project_field(&session.revision_label, REVISION_LABEL_HINT).is_hint);
        assert!(!visible_project_field(&session.project_title, PROJECT_TITLE_HINT).is_hint);
    }

    #[test]
    fn hint_color_is_muted_grey_and_entered_text_uses_normal_text_color() {
        assert_ne!(MUTED, TEXT);
        assert_eq!(MUTED, eframe::egui::Color32::from_rgb(0x9B, 0xA3, 0xB4));
        assert_eq!(TEXT, eframe::egui::Color32::from_rgb(0xF4, 0xEB, 0xDD));
        let muted = [MUTED.r(), MUTED.g(), MUTED.b()];
        let entered = [TEXT.r(), TEXT.g(), TEXT.b()];
        let muted_span = muted.iter().max().unwrap() - muted.iter().min().unwrap();
        let entered_luma = 0.2126 * f32::from(entered[0])
            + 0.7152 * f32::from(entered[1])
            + 0.0722 * f32::from(entered[2]);
        let muted_luma = 0.2126 * f32::from(muted[0])
            + 0.7152 * f32::from(muted[1])
            + 0.0722 * f32::from(muted[2]);
        assert!(
            muted_span < 40,
            "placeholder grey should stay close to neutral, span={muted_span}"
        );
        assert!(
            muted_luma + 40.0 < entered_luma,
            "placeholder should be clearly dimmer than entered text"
        );
    }
}
