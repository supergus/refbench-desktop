//! Background analyze/login job state. Transitions are unit-tested headlessly.

use refbench_core::{AnalyzeJobResult, JobProgress};

#[derive(Clone, Debug, PartialEq)]
pub enum AnalyzeState {
    Idle,
    Running { status: String, fraction: f32 },
    Succeeded(AnalyzeSummary),
    Failed(String),
    WarnMismatch(StemWarnSummary),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StemWarnSummary {
    pub likely_causes: Vec<String>,
    pub null_residual_db: Option<f64>,
    pub lag_ms: Option<f64>,
    pub gain_offset_db: Option<f64>,
    pub missing_bands: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnalyzeSummary {
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub lra_lu: Option<f64>,
    pub stem_count: usize,
    pub sync_summary: Option<String>,
    pub local_only: bool,
    pub json_path: String,
    pub text_path: String,
    pub folder: String,
    pub stem_integrity_status: Option<String>,
    pub stem_integrity_note: Option<String>,
}

impl From<AnalyzeJobResult> for AnalyzeSummary {
    fn from(result: AnalyzeJobResult) -> Self {
        let json_path = result
            .written
            .as_ref()
            .map(|written| written.json_path.display().to_string())
            .unwrap_or_default();
        let text_path = result
            .written
            .as_ref()
            .map(|written| written.text_path.display().to_string())
            .unwrap_or_default();
        let folder = result
            .written
            .as_ref()
            .and_then(|written| written.text_path.parent())
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| {
                result
                    .mix
                    .parent()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default()
            });
        Self {
            integrated_lufs: result.integrated_lufs,
            true_peak_dbtp: result.true_peak_dbtp,
            lra_lu: result.lra_lu,
            stem_count: result.stem_count,
            sync_summary: result.sync_summary,
            local_only: result.local_only,
            json_path,
            text_path,
            folder,
            stem_integrity_status: result
                .stem_integrity
                .as_ref()
                .and_then(|value| value["status"].as_str().map(str::to_string)),
            stem_integrity_note: result.stem_integrity.as_ref().map(integrity_note),
        }
    }
}

fn integrity_note(integrity: &serde_json::Value) -> String {
    integrity["likely_causes"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|value| value.as_str())
        .unwrap_or("Mix-bus processing delta detected.")
        .to_string()
}

pub fn warn_summary(integrity: &serde_json::Value) -> StemWarnSummary {
    let missing_bands = integrity["missing_bands"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    format!(
                        "{:.0} Hz {:+.1} dB {}",
                        row["band_hz"].as_f64().unwrap_or(0.0),
                        row["delta_db"].as_f64().unwrap_or(0.0),
                        row["direction"].as_str().unwrap_or("")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    StemWarnSummary {
        likely_causes: integrity["likely_causes"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        null_residual_db: integrity["null_residual_db"].as_f64(),
        lag_ms: integrity["lag_ms"].as_f64(),
        gain_offset_db: integrity["gain_offset_db"].as_f64(),
        missing_bands,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginState {
    SignedOut,
    Waiting,
    SignedIn { email: Option<String> },
    Failed(String),
}

pub fn can_start_analyze(has_mix: bool, state: &AnalyzeState) -> bool {
    has_mix
        && !matches!(
            state,
            AnalyzeState::Running { .. } | AnalyzeState::WarnMismatch(_)
        )
}

/// At least one output destination must be enabled before Analyze can run.
pub fn has_analyze_destination(save_local: bool, signed_in: bool, sync_enabled: bool) -> bool {
    save_local || (signed_in && sync_enabled)
}

pub const NO_OUTPUT_DESTINATION_HINT: &str =
    "Enable a local copy or sync to your RefBench account before analyzing.";

pub fn start_analyze() -> AnalyzeState {
    AnalyzeState::Running {
        status: JobProgress::AnalyzingMix.status_line(),
        fraction: JobProgress::AnalyzingMix.fraction(),
    }
}

pub fn apply_progress(progress: &JobProgress) -> AnalyzeState {
    AnalyzeState::Running {
        status: progress.status_line(),
        fraction: progress.fraction(),
    }
}

pub fn finish_analyze_ok(result: AnalyzeJobResult) -> AnalyzeState {
    AnalyzeState::Succeeded(result.into())
}

pub fn finish_analyze_err(err: String) -> AnalyzeState {
    AnalyzeState::Failed(err)
}

pub fn start_login() -> LoginState {
    LoginState::Waiting
}

pub fn finish_login_ok(email: Option<String>) -> LoginState {
    LoginState::SignedIn { email }
}

pub fn finish_login_err(err: String) -> LoginState {
    if err == "login cancelled" {
        LoginState::SignedOut
    } else {
        LoginState::Failed(err)
    }
}

pub fn sign_out() -> LoginState {
    LoginState::SignedOut
}

#[cfg(test)]
mod tests {
    use super::*;
    use refbench_core::job::WrittenPaths;
    use serde_json::json;
    use std::path::PathBuf;

    fn sample_result() -> AnalyzeJobResult {
        AnalyzeJobResult {
            mix: PathBuf::from("/tmp/mix.wav"),
            document: json!({}),
            written: Some(WrittenPaths {
                json_path: PathBuf::from("/tmp/mix.refbench.json"),
                text_path: PathBuf::from("/tmp/mix.refbench.txt"),
            }),
            stem_count: 2,
            integrated_lufs: Some(-14.0),
            true_peak_dbtp: Some(-1.0),
            lra_lu: Some(6.5),
            sync_summary: Some("Synced Night Bus v1 https://refbench.app/projects/".into()),
            local_only: false,
            stem_integrity: Some(json!({"status": "pass", "likely_causes": []})),
        }
    }

    #[test]
    fn analyze_job_state_transitions_cover_progress_success_and_error() {
        let idle = AnalyzeState::Idle;
        assert!(can_start_analyze(true, &idle));
        assert!(!can_start_analyze(false, &idle));
        let running = start_analyze();
        assert!(!can_start_analyze(true, &running));
        match running {
            AnalyzeState::Running { status, fraction } => {
                assert_eq!(status, "Analyzing Main Mix…");
                assert!(fraction > 0.0);
            }
            other => panic!("expected running, got {other:?}"),
        }
        let stem = apply_progress(&JobProgress::AnalyzingStem {
            index: 2,
            total: 4,
            name: "Drums.wav".into(),
        });
        match stem {
            AnalyzeState::Running { status, .. } => {
                assert_eq!(status, "Analyzing stem 2/4: Drums.wav…");
            }
            other => panic!("expected running, got {other:?}"),
        }
        let done = finish_analyze_ok(sample_result());
        match done {
            AnalyzeState::Succeeded(summary) => {
                assert_eq!(summary.stem_count, 2);
                assert_eq!(summary.integrated_lufs, Some(-14.0));
                assert!(!summary.local_only);
                assert_eq!(summary.stem_integrity_status.as_deref(), Some("pass"));
            }
            other => panic!("expected success, got {other:?}"),
        }
        assert_eq!(
            finish_analyze_err("decode failed".into()),
            AnalyzeState::Failed("decode failed".into())
        );
    }

    #[test]
    fn login_cancel_returns_to_signed_out_without_error_banner() {
        assert_eq!(start_login(), LoginState::Waiting);
        assert_eq!(
            finish_login_ok(Some("mixer@example.com".into())),
            LoginState::SignedIn {
                email: Some("mixer@example.com".into())
            }
        );
        assert_eq!(
            finish_login_err("login cancelled".into()),
            LoginState::SignedOut
        );
        assert_eq!(
            finish_login_err("timed out waiting for the OAuth browser callback".into()),
            LoginState::Failed("timed out waiting for the OAuth browser callback".into())
        );
        assert_eq!(sign_out(), LoginState::SignedOut);
    }

    #[test]
    fn warn_mismatch_summary_exposes_preflight_fields() {
        let summary = warn_summary(&json!({
            "status": "warn_mismatch",
            "likely_causes": ["Missing vocal bus"],
            "null_residual_db": -12.4,
            "lag_ms": 8.5,
            "gain_offset_db": 1.2,
            "missing_bands": [{"band_hz": 1000.0, "delta_db": -4.2, "direction": "stems_low"}]
        }));
        assert_eq!(summary.likely_causes, vec!["Missing vocal bus".to_string()]);
        assert_eq!(summary.null_residual_db, Some(-12.4));
        assert_eq!(summary.lag_ms, Some(8.5));
        assert_eq!(summary.gain_offset_db, Some(1.2));
        assert!(summary.missing_bands[0].contains("1000"));
        assert!(!can_start_analyze(
            true,
            &AnalyzeState::WarnMismatch(summary)
        ));
    }

    #[test]
    fn analyze_requires_a_local_copy_or_signed_in_sync() {
        assert!(has_analyze_destination(true, false, false));
        assert!(has_analyze_destination(false, true, true));
        assert!(!has_analyze_destination(false, true, false));
        assert!(!has_analyze_destination(false, false, true));
        assert!(!has_analyze_destination(false, false, false));
        assert_eq!(
            NO_OUTPUT_DESTINATION_HINT,
            "Enable a local copy or sync to your RefBench account before analyzing."
        );
    }
}
