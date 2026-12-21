//! Signed-in header labels and plan-chip copy matching the RefBench website.

use refbench_dsp::Detail;
use serde_json::Value;

/// Website `planLabel()` mapping used by the account bar chips.
pub fn plan_label(plan: Option<&str>) -> &'static str {
    match plan
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("core") => "Core",
        Some("pro") => "Pro",
        Some("commercial") => "Commercial / OEM",
        _ => "Free",
    }
}

/// Individual track benchmarks require Core, Pro, or Commercial.
pub fn reference_track_unlocked(plan: Option<&str>) -> bool {
    matches!(
        plan.map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("core" | "pro" | "commercial")
    )
}

pub const REFERENCE_TRACK_LOCKED_HINT: &str = "Core or Pro Plan required";

/// Local DSP detail for a signed-in plan. Free, signed-out, and unknown plans stay Compact.
pub fn detail_for_plan(plan: Option<&str>) -> Detail {
    if reference_track_unlocked(plan) {
        Detail::Fine
    } else {
        Detail::Compact
    }
}

pub fn plan_from_auth_me(value: &Value) -> Option<String> {
    for key in ["plan", "tier"] {
        if let Some(plan) = value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return Some(plan.to_string());
        }
    }
    None
}

/// Header identity text. Signed-in OAuth sessions show the email only.
pub fn account_header_label(
    email: Option<&str>,
    oauth_signed_in: bool,
    api_key_signed_in: bool,
) -> String {
    if let Some(email) = email.map(str::trim).filter(|value| !value.is_empty()) {
        return email.to_string();
    }
    if api_key_signed_in {
        return "API key".to_string();
    }
    if oauth_signed_in {
        return "Signed in".to_string();
    }
    "Not signed in".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_label_matches_website_account_bar() {
        assert_eq!(plan_label(Some("free")), "Free");
        assert_eq!(plan_label(Some("CORE")), "Core");
        assert_eq!(plan_label(Some("pro")), "Pro");
        assert_eq!(plan_label(Some("commercial")), "Commercial / OEM");
        assert_eq!(plan_label(None), "Free");
        assert_eq!(plan_label(Some("")), "Free");
    }

    #[test]
    fn plan_from_auth_me_reads_plan_then_tier() {
        assert_eq!(
            plan_from_auth_me(&json!({"email": "a@b.c", "plan": "pro"})).as_deref(),
            Some("pro")
        );
        assert_eq!(
            plan_from_auth_me(&json!({"tier": "core"})).as_deref(),
            Some("core")
        );
        assert_eq!(plan_from_auth_me(&json!({"email": "a@b.c"})), None);
    }

    #[test]
    fn header_shows_email_without_signed_in_prefix() {
        assert_eq!(
            account_header_label(Some("throwaway@chriscouch.net"), true, false),
            "throwaway@chriscouch.net"
        );
        assert!(
            !account_header_label(Some("mixer@example.com"), true, false).contains("Signed in as")
        );
        assert_eq!(account_header_label(None, false, true), "API key");
        assert_eq!(account_header_label(None, false, false), "Not signed in");
    }

    #[test]
    fn reference_track_is_locked_on_free_and_unlocked_on_paid_plans() {
        assert!(!reference_track_unlocked(Some("free")));
        assert!(!reference_track_unlocked(Some("FREE")));
        assert!(!reference_track_unlocked(None));
        assert!(!reference_track_unlocked(Some("")));
        assert!(reference_track_unlocked(Some("core")));
        assert!(reference_track_unlocked(Some("pro")));
        assert!(reference_track_unlocked(Some("commercial")));
        assert!(reference_track_unlocked(Some("CORE")));
        assert_eq!(REFERENCE_TRACK_LOCKED_HINT, "Core or Pro Plan required");
    }

    #[test]
    fn detail_for_plan_maps_paid_plans_to_fine() {
        assert_eq!(detail_for_plan(Some("free")), Detail::Compact);
        assert_eq!(detail_for_plan(None), Detail::Compact);
        assert_eq!(detail_for_plan(Some("")), Detail::Compact);
        assert_eq!(detail_for_plan(Some("unknown")), Detail::Compact);
        assert_eq!(detail_for_plan(Some("core")), Detail::Fine);
        assert_eq!(detail_for_plan(Some("pro")), Detail::Fine);
        assert_eq!(detail_for_plan(Some("commercial")), Detail::Fine);
        assert_eq!(detail_for_plan(Some("CORE")), Detail::Fine);
        assert_eq!(detail_for_plan(Some("Pro")), Detail::Fine);
        assert_eq!(detail_for_plan(Some("COMMERCIAL")), Detail::Fine);
    }
}
