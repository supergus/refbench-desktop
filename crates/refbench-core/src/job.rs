//! Local mix + bus-stem analysis and optional vector-only sync.

use std::path::{Path, PathBuf};

use refbench_dsp::{
    analyze_file_with_mask, analyze_file_with_options, analyze_stem_integrity, decode_buffer,
    kept_frame_mask_file, AnalyzeOptions, Detail,
};
use serde_json::Value;

use crate::config;
use crate::report::{self, Written};
use crate::sync::{self, stem_entry, stem_name, ReferenceTarget};

#[derive(Clone, Debug)]
pub struct AnalyzeJobRequest {
    pub mix: PathBuf,
    pub stems: Vec<PathBuf>,
    pub project_title: Option<String>,
    pub label: Option<String>,
    pub sync: bool,
    /// When false, `warn_mismatch` pauses and returns [`AnalyzeJobOutcome::WarnMismatch`].
    pub allow_warn_mismatch: bool,
    /// Optional GUI reference bundle or track. CLI jobs leave this unset.
    pub reference_target: ReferenceTarget,
    /// When false, skip writing `.refbench.json` / `.refbench.txt` next to the audio.
    pub save_local: bool,
    /// Bounce stage sent on sync: `mix` or `master`. CLI jobs may leave this unset.
    pub stage: Option<String>,
    /// DSP detail for the Main Mix and any Bus Stems. GUI jobs set this from the signed-in plan.
    pub detail: Detail,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobProgress {
    AnalyzingMix,
    CheckingStems,
    AnalyzingStem {
        index: usize,
        total: usize,
        name: String,
    },
    Syncing,
}

impl JobProgress {
    pub fn status_line(&self) -> String {
        match self {
            JobProgress::AnalyzingMix => "Analyzing Main Mix…".to_string(),
            JobProgress::CheckingStems => "Checking stem integrity…".to_string(),
            JobProgress::AnalyzingStem { index, total, name } => {
                format!("Analyzing stem {index}/{total}: {name}…")
            }
            JobProgress::Syncing => "Syncing to RefBench…".to_string(),
        }
    }

    pub fn fraction(&self) -> f32 {
        match self {
            JobProgress::AnalyzingMix => 0.08,
            JobProgress::CheckingStems => 0.12,
            JobProgress::AnalyzingStem { index, total, .. } => {
                let total = (*total).max(1) as f32;
                0.15 + 0.7 * (*index as f32 / total)
            }
            JobProgress::Syncing => 0.92,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnalyzeJobResult {
    pub mix: PathBuf,
    pub document: Value,
    pub written: Option<WrittenPaths>,
    pub stem_count: usize,
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub lra_lu: Option<f64>,
    pub sync_summary: Option<String>,
    pub local_only: bool,
    pub stem_integrity: Option<Value>,
}

#[derive(Clone, Debug)]
pub struct WrittenPaths {
    pub json_path: PathBuf,
    pub text_path: PathBuf,
}

impl From<Written> for WrittenPaths {
    fn from(written: Written) -> Self {
        Self {
            json_path: written.json_path,
            text_path: written.text_path,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PendingAnalyze {
    pub request: AnalyzeJobRequest,
    pub document: Value,
    pub stem_payloads: Vec<Value>,
    pub stem_integrity: Value,
}

#[derive(Clone, Debug)]
pub enum AnalyzeJobOutcome {
    Complete(AnalyzeJobResult),
    WarnMismatch {
        integrity: Value,
        pending: PendingAnalyze,
    },
}

pub fn measure_stem_integrity(mix: &Path, stems: &[PathBuf]) -> Result<Value, String> {
    let mix_buf = decode_buffer(mix).map_err(|err| err.to_string())?;
    let mut decoded = Vec::with_capacity(stems.len());
    for path in stems {
        let name = stem_name(path);
        let buffer = decode_buffer(path).map_err(|err| err.to_string())?;
        decoded.push((name, buffer));
    }
    Ok(analyze_stem_integrity(&mix_buf, &decoded).to_json())
}

pub fn integrity_status(integrity: &Value) -> &str {
    integrity["status"].as_str().unwrap_or("")
}

pub fn format_integrity_error(integrity: &Value) -> String {
    let mut lines = vec!["Stem pre-flight blocked this run because the mix and stems do not match in format, sample rate, or duration.".to_string()];
    if let Some(causes) = integrity["likely_causes"].as_array() {
        for cause in causes {
            if let Some(text) = cause.as_str() {
                lines.push(text.to_string());
            }
        }
    }
    if let Some(flags) = integrity["stem_flags"].as_array() {
        for flag in flags {
            let name = flag["name"].as_str().unwrap_or("stem");
            let reason = flag["reason"].as_str().unwrap_or("");
            lines.push(format!("{name}: {reason}"));
        }
    }
    lines.join(" ")
}

pub fn run_analyze_job(
    request: &AnalyzeJobRequest,
    mut on_progress: impl FnMut(JobProgress),
) -> Result<AnalyzeJobOutcome, String> {
    if request.mix.as_os_str().is_empty() {
        return Err("choose a Main Mix before analyzing".into());
    }
    on_progress(JobProgress::AnalyzingMix);
    let aac_check = config::load().aac_check;
    let mut document = analyze_file_with_options(
        &request.mix,
        request.detail,
        None,
        None,
        AnalyzeOptions { aac_check },
    )
    .map_err(|err| err.to_string())?;

    let mut stem_integrity = None;
    if !request.stems.is_empty() {
        on_progress(JobProgress::CheckingStems);
        let integrity = measure_stem_integrity(&request.mix, &request.stems)?;
        match integrity_status(&integrity) {
            "error_format" => return Err(format_integrity_error(&integrity)),
            "warn_mismatch" if !request.allow_warn_mismatch => {
                let pending =
                    measure_pending(request, document, integrity.clone(), &mut on_progress)?;
                return Ok(AnalyzeJobOutcome::WarnMismatch { integrity, pending });
            }
            _ => {}
        }
        document["stem_integrity"] = integrity.clone();
        stem_integrity = Some(integrity);
    }

    let stem_payloads = measure_stem_payloads(request, &document, &mut on_progress)?;
    let pending = PendingAnalyze {
        request: request.clone(),
        document,
        stem_payloads,
        stem_integrity: stem_integrity.unwrap_or(Value::Null),
    };
    Ok(AnalyzeJobOutcome::Complete(finish_pending_job(
        pending,
        request.sync,
        &mut on_progress,
    )?))
}

pub fn finish_pending_job(
    mut pending: PendingAnalyze,
    sync: bool,
    mut on_progress: impl FnMut(JobProgress),
) -> Result<AnalyzeJobResult, String> {
    if !pending.stem_integrity.is_null() {
        pending.document["stem_integrity"] = pending.stem_integrity.clone();
    }
    let mut report_document = pending.document.clone();
    if let Some(target) = pending.request.reference_target.report_json() {
        report_document["reference_target"] = target;
    }
    let written = if pending.request.save_local {
        let written = report::write_reports(&pending.request.mix, &report_document, None)?;
        for (path, payload) in pending
            .request
            .stems
            .iter()
            .zip(pending.stem_payloads.iter())
        {
            if let Some(vector) = payload.get("vector") {
                report::write_reports(path, vector, None)?;
            }
        }
        Some(written)
    } else {
        None
    };

    let signed_in = config::signed_in(&config::load());
    let mut sync_summary = None;
    let mut local_only = true;
    if sync {
        if !signed_in {
            return Err("sign in to sync analysis to your RefBench account".into());
        }
        on_progress(JobProgress::Syncing);
        let title = pending
            .request
            .project_title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let label = pending
            .request
            .label
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let integrity = if pending.stem_integrity.is_null() {
            None
        } else {
            Some(&pending.stem_integrity)
        };
        match sync::upload_measured(
            &pending.request.mix,
            &pending.document,
            title,
            label,
            &pending.stem_payloads,
            integrity,
            &pending.request.reference_target,
            pending.request.stage.as_deref(),
        ) {
            Ok(summary) => {
                sync_summary = Some(summary);
                local_only = false;
            }
            Err(err) => {
                return Err(match &written {
                    Some(written) => format!(
                        "sync failed ({err}). Local {} and {} were kept.",
                        written.json_path.display(),
                        written.text_path.display()
                    ),
                    None => format!("sync failed ({err})."),
                });
            }
        }
    }

    Ok(AnalyzeJobResult {
        mix: pending.request.mix.clone(),
        integrated_lufs: pending.document["loudness"]["integrated_lufs"].as_f64(),
        true_peak_dbtp: pending.document["loudness"]["true_peak_dbtp"].as_f64(),
        lra_lu: pending.document["loudness"]["lra_lu"].as_f64(),
        document: pending.document,
        written: written.map(Into::into),
        stem_count: pending.request.stems.len(),
        sync_summary,
        local_only,
        stem_integrity: if pending.stem_integrity.is_null() {
            None
        } else {
            Some(pending.stem_integrity)
        },
    })
}

fn measure_pending(
    request: &AnalyzeJobRequest,
    document: Value,
    integrity: Value,
    on_progress: &mut impl FnMut(JobProgress),
) -> Result<PendingAnalyze, String> {
    let stem_payloads = measure_stem_payloads(request, &document, on_progress)?;
    Ok(PendingAnalyze {
        request: request.clone(),
        document,
        stem_payloads,
        stem_integrity: integrity,
    })
}

fn measure_stem_payloads(
    request: &AnalyzeJobRequest,
    document: &Value,
    on_progress: &mut impl FnMut(JobProgress),
) -> Result<Vec<Value>, String> {
    if request.stems.is_empty() {
        return Ok(Vec::new());
    }
    let gain = document["normalization"]["applied_gain_db"]
        .as_f64()
        .ok_or_else(|| {
            "bounce has no applied_gain_db, so stems cannot share its scale".to_string()
        })?;
    let mask = kept_frame_mask_file(&request.mix, Some(gain)).map_err(|err| err.to_string())?;
    let mut stem_payloads = Vec::new();
    let total = request.stems.len();
    for (offset, path) in request.stems.iter().enumerate() {
        let name = file_label(path);
        on_progress(JobProgress::AnalyzingStem {
            index: offset + 1,
            total,
            name,
        });
        let vector = analyze_file_with_mask(path, request.detail, Some(gain), Some(&mask))
            .map_err(|err| err.to_string())?;
        stem_payloads.push(stem_entry(path, &vector));
    }
    Ok(stem_payloads)
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("stem")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn progress_status_lines_match_gui_copy() {
        assert_eq!(
            JobProgress::AnalyzingMix.status_line(),
            "Analyzing Main Mix…"
        );
        assert_eq!(
            JobProgress::AnalyzingStem {
                index: 2,
                total: 4,
                name: "Drums.wav".into()
            }
            .status_line(),
            "Analyzing stem 2/4: Drums.wav…"
        );
        assert_eq!(JobProgress::Syncing.status_line(), "Syncing to RefBench…");
        assert!(JobProgress::AnalyzingMix.fraction() < JobProgress::Syncing.fraction());
    }

    #[test]
    fn format_error_includes_stem_flag_details() {
        let text = format_integrity_error(&json!({
            "status": "error_format",
            "likely_causes": ["Duration mismatch."],
            "stem_flags": [{"name": "Bass", "reason": "sample_rate_mismatch: stem 44100 Hz vs mix 48000 Hz"}]
        }));
        assert!(text.contains("sample rate"));
        assert!(text.contains("Bass"));
        assert!(text.contains("44100"));
    }

    fn write_tone_wav(path: &Path) {
        let sample_rate = 48_000u32;
        let frames = 48_000u32;
        let mut data = Vec::with_capacity((frames * 4) as usize);
        for i in 0..frames {
            let sample = ((i as f32 / sample_rate as f32) * 440.0 * std::f32::consts::TAU).sin();
            let pcm = (sample * 0.2 * i16::MAX as f32) as i16;
            data.extend_from_slice(&pcm.to_le_bytes());
            data.extend_from_slice(&pcm.to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        std::fs::write(path, wav).unwrap();
    }

    fn temp_mix_path(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "refbench-job-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("mix.wav")
    }

    #[test]
    fn save_local_false_skips_json_beside_the_mix() {
        let mix = temp_mix_path("skip-local");
        write_tone_wav(&mix);
        let request = AnalyzeJobRequest {
            mix: mix.clone(),
            stems: Vec::new(),
            project_title: Some("Night Bus".into()),
            label: Some("v1".into()),
            sync: false,
            allow_warn_mismatch: false,
            reference_target: ReferenceTarget::none(),
            save_local: false,
            stage: None,
            detail: Detail::Compact,
        };
        let outcome = run_analyze_job(&request, |_| {}).expect("analyze");
        match outcome {
            AnalyzeJobOutcome::Complete(done) => {
                assert!(done.written.is_none());
                assert!(done.integrated_lufs.is_some());
            }
            other => panic!("expected complete, got {other:?}"),
        }
        assert!(!mix.with_extension("refbench.json").exists());
        assert!(!mix.with_file_name("mix.refbench.json").exists());
        let _ = std::fs::remove_dir_all(mix.parent().unwrap());
    }

    #[test]
    fn save_local_true_writes_json_beside_the_mix() {
        let mix = temp_mix_path("write-local");
        write_tone_wav(&mix);
        let request = AnalyzeJobRequest {
            mix: mix.clone(),
            stems: Vec::new(),
            project_title: Some("Night Bus".into()),
            label: Some("v1".into()),
            sync: false,
            allow_warn_mismatch: false,
            reference_target: ReferenceTarget::none(),
            save_local: true,
            stage: None,
            detail: Detail::Compact,
        };
        let outcome = run_analyze_job(&request, |_| {}).expect("analyze");
        match outcome {
            AnalyzeJobOutcome::Complete(done) => {
                let written = done.written.expect("local reports");
                assert!(written.json_path.exists());
                assert!(written.text_path.exists());
            }
            other => panic!("expected complete, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(mix.parent().unwrap());
    }

    fn analyze_request(mix: PathBuf, stems: Vec<PathBuf>, detail: Detail) -> AnalyzeJobRequest {
        AnalyzeJobRequest {
            mix,
            stems,
            project_title: Some("Night Bus".into()),
            label: Some("v1".into()),
            sync: false,
            allow_warn_mismatch: true,
            reference_target: ReferenceTarget::none(),
            save_local: true,
            stage: None,
            detail,
        }
    }

    fn assert_document_detail(document: &Value, detail: Detail) {
        assert_eq!(document["detail"].as_str(), Some(detail.as_str()));
        match detail {
            Detail::Compact => {
                assert!(
                    document.get("fine").is_none(),
                    "compact documents omit the fine block"
                );
            }
            Detail::Fine => {
                assert!(
                    document["fine"]["twelfth_octave_db"]
                        .as_array()
                        .is_some_and(|bands| !bands.is_empty()),
                    "fine documents include twelfth-octave bands"
                );
            }
        }
        let encoded = document.to_string();
        assert!(!encoded.contains("\"pcm\""));
        assert!(!encoded.contains("phase_spectrum"));
    }

    #[test]
    fn run_analyze_job_honors_compact_and_fine_on_mix_and_stems() {
        for detail in [Detail::Compact, Detail::Fine] {
            let mix = temp_mix_path(&format!("detail-{}", detail.as_str()));
            write_tone_wav(&mix);
            let stem = mix.with_file_name("drums.wav");
            write_tone_wav(&stem);
            let request = analyze_request(mix.clone(), vec![stem.clone()], detail);
            let outcome = run_analyze_job(&request, |_| {}).expect("analyze");
            match outcome {
                AnalyzeJobOutcome::Complete(done) => {
                    assert_document_detail(&done.document, detail);
                    let written = done.written.expect("local reports");
                    let mix_json: Value =
                        serde_json::from_str(&std::fs::read_to_string(&written.json_path).unwrap())
                            .unwrap();
                    assert_document_detail(&mix_json, detail);
                    let mix_text = std::fs::read_to_string(&written.text_path).unwrap();
                    assert!(mix_text.contains(&format!("detail: {}\n", detail.as_str())));
                    let stem_json_path = stem.with_file_name("drums.refbench.json");
                    let stem_json: Value =
                        serde_json::from_str(&std::fs::read_to_string(&stem_json_path).unwrap())
                            .unwrap();
                    assert_document_detail(&stem_json, detail);
                    let encoded = serde_json::to_vec(&done.document).unwrap();
                    assert!(
                        encoded.len() < 256 * 1024,
                        "{} mix vector was {} bytes",
                        detail.as_str(),
                        encoded.len()
                    );
                    assert!(!String::from_utf8_lossy(&encoded).contains(mix.to_str().unwrap()));
                }
                other => panic!("expected complete for {}, got {other:?}", detail.as_str()),
            }
            let _ = std::fs::remove_dir_all(mix.parent().unwrap());
        }
    }
}
