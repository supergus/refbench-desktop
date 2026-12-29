//! Deterministic bus-stem integrity pre-flight.
//!
//! PCM stays in memory for this call. The report is a compact set of
//! statistics: lag, gain, null residual, band deltas, and stem flags.
//! Phase spectra and STFT frames are not returned.

use std::path::Path;

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;
use serde::{Deserialize, Serialize};

use crate::audio::{decode_file, Decoded};
use crate::bands::THIRD_OCTAVE_HZ;
use crate::error::DspError;
use crate::loudness;
use crate::util::{db20, max_abs, mean_square, pearson};

const MUTED_LUFS: f64 = -70.0;
const DUPLICATE_CORR: f64 = 0.999;
const DURATION_TOL_S: f64 = 0.010;
const MAX_LAG_S: f64 = 0.200;
const PASS_NULL_DB: f64 = -40.0;
const MIX_BUS_CORR: f64 = 0.90;
const BAND_DELTA_DB: f64 = 2.0;
const WINDOW_S: f64 = 3.0;
const MAX_MISSING_BANDS: usize = 12;
const LAG_SEARCH_S: f64 = 8.0;
const GAIN_CORR_FLOOR: f64 = 0.85;
const BAND_MATCH_DB: f64 = 2.5;
const HIGH_BAND_HZ: f64 = 120.0;
const WINDOW_SILENCE_REL: f64 = 0.08;
const EMPTY_BAND_RATIO: f64 = 1.0e-3;
const SIDE_EXCESS_DB: f64 = 1.5;
const SURPLUS_BLOCK_DB: f64 = 3.0;

/// In-memory stereo PCM used by the stem integrity check.
#[derive(Clone, Debug)]
pub struct AudioBuffer {
    pub sample_rate: u32,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
}

impl AudioBuffer {
    pub fn from_decoded(decoded: Decoded) -> Self {
        Self {
            sample_rate: decoded.sample_rate,
            left: decoded.left,
            right: decoded.right,
        }
    }

    pub fn frames(&self) -> usize {
        self.left.len().min(self.right.len())
    }

    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }
}

pub fn decode_buffer(path: &Path) -> Result<AudioBuffer, DspError> {
    Ok(AudioBuffer::from_decoded(decode_file(path)?))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MissingBand {
    pub band_hz: f64,
    pub delta_db: f64,
    pub direction: String,
    pub window_start_s: f64,
    pub window_end_s: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StemFlag {
    pub name: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StemIntegrityReport {
    pub status: String,
    pub source: String,
    pub lag_samples: i64,
    pub lag_ms: f64,
    pub gain_offset_db: f64,
    pub null_residual_db: f64,
    pub plr_delta_db: f64,
    pub residual_side_ratio: f64,
    pub missing_bands: Vec<MissingBand>,
    pub likely_causes: Vec<String>,
    pub stem_flags: Vec<StemFlag>,
    /// Median magnitude-squared coherence from 30 Hz to 10 kHz. Optional on older reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coherence: Option<f64>,
    /// Median occupied-band energy delta after the chosen gain match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_energy_delta_db: Option<f64>,
    /// Phase-tolerant residual from occupied-band magnitudes, in dB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_residual_db: Option<f64>,
}

impl StemIntegrityReport {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Compare a mix bounce against its bus stems. All PCM is dropped on return.
pub fn analyze_stem_integrity(
    mix: &AudioBuffer,
    stems: &[(String, AudioBuffer)],
) -> StemIntegrityReport {
    let mut report = empty_report();
    if stems.is_empty() {
        report.status = "error_format".into();
        report.likely_causes.push("No bus stems were provided for the integrity check.".into());
        return report;
    }

    let mut format_error = false;
    for (name, stem) in stems {
        if stem.sample_rate != mix.sample_rate {
            format_error = true;
            report.stem_flags.push(StemFlag {
                name: name.clone(),
                reason: format!(
                    "sample_rate_mismatch: stem {} Hz vs mix {} Hz",
                    stem.sample_rate, mix.sample_rate
                ),
            });
        }
        let delta = (stem.duration_s() - mix.duration_s()).abs();
        if delta > DURATION_TOL_S {
            format_error = true;
            report.stem_flags.push(StemFlag {
                name: name.clone(),
                reason: format!(
                    "duration_mismatch: stem {:.1} ms vs mix {:.1} ms",
                    stem.duration_s() * 1000.0,
                    mix.duration_s() * 1000.0
                ),
            });
        }
        if is_muted(stem) {
            report.stem_flags.push(StemFlag {
                name: name.clone(),
                reason: "muted: integrated loudness below -70 LUFS".into(),
            });
            report.likely_causes.push(format!(
                "{name} looks muted or silent (below -70 LUFS). Unmute or omit that stem."
            ));
        }
    }

    flag_duplicates(stems, &mut report);
    flag_parent_sums(stems, &mut report);

    if format_error {
        report.status = "error_format".into();
        report.likely_causes.insert(
            0,
            "Sample-rate or duration mismatch (> 10 ms) prevents a sample-accurate stem sum."
                .into(),
        );
        return report;
    }

    let rate = mix.sample_rate;
    let sum = sum_stems(stems, mix.frames());
    let max_lag = ((MAX_LAG_S * rate as f64).round() as i64).max(1);
    let search_n = mix
        .frames()
        .min(sum.frames())
        .min(((LAG_SEARCH_S * rate as f64) as usize).max(max_lag as usize * 4));
    let mix_mono = mono_prefix(mix, search_n);
    let sum_mono = mono_prefix(&sum, search_n);
    let mut choice = choose_lag(&mix_mono, &sum_mono, rate, max_lag);
    if choice.peak < 0.50 {
        if let Some(stem_choice) = per_stem_lag(mix, stems, rate, max_lag) {
            if stem_choice.peak > choice.peak {
                choice = stem_choice;
            }
        }
    }
    // Mix-bus low cuts rotate the low end and can pull broadband lag off zero.
    // Prefer the high-band lag when that positive correlation peak is stronger.
    let mix_hp = highpass_prefix(&mix.left, &mix.right, rate, HIGH_BAND_HZ, search_n);
    let sum_hp = highpass_prefix(&sum.left, &sum.right, rate, HIGH_BAND_HZ, search_n);
    let high_choice = choose_lag(&mix_hp, &sum_hp, rate, max_lag);
    if high_choice.peak > choice.peak {
        choice = high_choice;
    }
    let mut lag = choice.lag;
    let peak = choice.peak;
    let inverted_align = choice.inverted;
    if lag != 0 {
        let (z_ml, z_mr, z_sl, z_sr) = align_stereo(mix, &sum, 0);
        let (a_ml, a_mr, a_sl, a_sr) = align_stereo(mix, &sum, lag);
        let corr0 = highband_corr(&z_ml, &z_mr, &z_sl, &z_sr, rate);
        let corr_lag = highband_corr(&a_ml, &a_mr, &a_sl, &a_sr, rate);
        let far = lag.abs() > ((0.020 * rate as f64) as i64);
        if corr0 > 0.85 && (corr0 + 0.08 >= corr_lag || (far && corr0 + 0.12 >= corr_lag)) {
            lag = 0;
        }
    }
    let _ = peak;
    report.lag_samples = lag;
    report.lag_ms = 1000.0 * lag as f64 / rate as f64;

    let (mix_l, mix_r, sum_l, sum_r) = align_stereo(mix, &sum, lag);
    if mix_l.len() < 32 {
        report.status = "error_format".into();
        report
            .likely_causes
            .push("Aligned overlap is too short for a residual comparison.".into());
        return report;
    }

    let corr_raw = stereo_corr(&mix_l, &mix_r, &sum_l, &sum_r);
    let ls_gain = optimal_gain(&mix_l, &mix_r, &sum_l, &sum_r);
    let mix_rms_raw = stereo_rms(&mix_l, &mix_r);
    let sum_rms_raw = stereo_rms(&sum_l, &sum_r);
    let rms_gain = if sum_rms_raw > 1e-12 {
        mix_rms_raw / sum_rms_raw
    } else {
        1.0
    };
    // Least-squares gain collapses toward 0 when phase rotation or a low
    // cut drops correlation. RMS gain stays on the level difference.
    let gain = choose_gain(ls_gain, rms_gain, corr_raw);
    report.gain_offset_db = if gain > 1e-12 {
        20.0 * gain.log10()
    } else {
        0.0
    };
    report.coherence = Some(finite_or_zero(magnitude_squared_coherence_stereo(
        &mix_l, &mix_r, &sum_l, &sum_r, rate,
    )));

    let mut res_l = Vec::with_capacity(mix_l.len());
    let mut res_r = Vec::with_capacity(mix_r.len());
    let mut scaled_l = Vec::with_capacity(sum_l.len());
    let mut scaled_r = Vec::with_capacity(sum_r.len());
    for i in 0..mix_l.len() {
        let sl = gain * sum_l[i];
        let sr = gain * sum_r[i];
        scaled_l.push(sl);
        scaled_r.push(sr);
        res_l.push(mix_l[i] - sl);
        res_r.push(mix_r[i] - sr);
    }

    let mix_rms = stereo_rms(&mix_l, &mix_r);
    let res_rms = stereo_rms(&res_l, &res_r);
    report.null_residual_db = if mix_rms > 1e-12 {
        20.0 * (res_rms / mix_rms).max(1e-20).log10()
    } else {
        0.0
    };
    let corr = stereo_corr(&mix_l, &mix_r, &scaled_l, &scaled_r);
    let mix_plr = plr_db(&mix_l, &mix_r, rate);
    let sum_plr = plr_db(&scaled_l, &scaled_r, rate);
    report.plr_delta_db = finite_or_zero(sum_plr - mix_plr);
    let mix_crest = crest_db(&mix_l, &mix_r);
    let sum_crest = crest_db(&scaled_l, &scaled_r);
    let crest_delta = finite_or_zero(sum_crest - mix_crest);
    report.residual_side_ratio = side_ratio(&res_l, &res_r);

    let raw_anomalies = localize_bands(
        &mix_l,
        &mix_r,
        &scaled_l,
        &scaled_r,
        &res_l,
        &res_r,
        rate,
    );
    let anomalies = drop_edge_rolloff(&raw_anomalies);
    report.missing_bands = compact_anomalies(&anomalies);
    let band_match = occupied_band_match(&mix_l, &mix_r, &scaled_l, &scaled_r, rate);
    report.band_energy_delta_db = Some(band_match.median_delta_db);
    report.band_residual_db = Some(band_match.residual_db);
    let lag_at_limit = report.lag_samples.abs() >= max_lag;
    let large_offset = offset_beyond_search(&mix_mono, &sum_mono, rate, max_lag, peak);
    let polarity = if report.null_residual_db < PASS_NULL_DB || large_offset {
        None
    } else if inverted_align {
        Some(
            "Flipping the stem-sum polarity deepens the null. The mix or the stem set is inverted."
                .into(),
        )
    } else {
        polarity_cause(mix, stems, &sum, lag, gain, report.null_residual_db)
    };
    let high_corr = highband_corr(&mix_l, &mix_r, &scaled_l, &scaled_r, rate);
    let low_corr = lowband_corr(&mix_l, &mix_r, &scaled_l, &scaled_r, rate);
    let mix_side = side_energy(&mix_l, &mix_r);
    let sum_side = side_energy(&scaled_l, &scaled_r);
    let missing_side = mix_side > sum_side * 10f64.powf(SIDE_EXCESS_DB / 10.0);
    // A doubled or parent+child stem leaves surplus without a matching
    // shortfall. Limiting can move a few dB between bands in both directions.
    let extra_surplus = band_match.body_surplus_db > SURPLUS_BLOCK_DB
        && band_match.body_shortfall_db > -BAND_DELTA_DB;

    let mix_peak = max_abs(&mix_l).max(max_abs(&mix_r));
    let sum_peak = max_abs(&scaled_l).max(max_abs(&scaled_r));
    let limiter_like = sum_peak > mix_peak * 1.05 && mix_peak > 0.0;
    let residual_on_peaks = residual_tracks_loud_frames(&mix_l, &mix_r, &res_l, &res_r, rate);
    let quiet_match = quiet_sections_match(&mix_l, &mix_r, &res_l, &res_r, rate);
    let smooth_tilt = smooth_spectral_tilt(&anomalies);
    let localized_holes = anomalies.iter().any(|row| row.delta_db.abs() > BAND_DELTA_DB);
    let has_gate_flags = report
        .stem_flags
        .iter()
        .any(|flag| {
            flag.reason.starts_with("muted")
                || flag.reason.starts_with("duplicate")
                || flag.reason.starts_with("parent")
        });

    if report.null_residual_db < PASS_NULL_DB && !has_gate_flags {
        report.status = "pass".into();
        if report.lag_samples != 0 {
            report.likely_causes.push(format!(
                "Stem sum was auto-aligned by {} samples ({:.2} ms) before the null.",
                report.lag_samples, report.lag_ms
            ));
        }
        if report.gain_offset_db.abs() > 0.1 {
            report.likely_causes.push(format!(
                "Broadband stem gain is {:+.2} dB versus the mix; residual was computed after that correction.",
                report.gain_offset_db
            ));
        }
        return report;
    }

    let classic_mix_bus = corr > MIX_BUS_CORR
        && (quiet_match || residual_on_peaks)
        && (report.plr_delta_db > 1.0
            || crest_delta > 1.0
            || limiter_like
            || residual_on_peaks
            || smooth_tilt)
        && report.residual_side_ratio < 0.45
        && !localized_shortfall_dominates(&anomalies)
        && (band_match.body_matched || band_match.median_delta_db.abs() < 3.0);
    let msc = report.coherence.unwrap_or(0.0);
    let phase_tolerant_mix_bus = (band_match.body_matched || msc >= 0.75)
        && msc >= 0.70
        && !persistent_shortfall(&anomalies)
        && !localized_shortfall_dominates(&anomalies);
    let mix_bus = (classic_mix_bus || phase_tolerant_mix_bus)
        && !lag_at_limit
        && !large_offset
        && !extra_surplus
        && polarity.is_none()
        && corr > 0.0
        && !persistent_shortfall(&anomalies);

    if mix_bus && !has_gate_flags {
        report.status = "mix_bus_delta".into();
        report.likely_causes.push(
            "Mix-bus processing (limiter, clipper, bus compressor, or mix-bus EQ/phase) is the likely residual: occupied-band energy still matches after gain, and leftover waveform error comes from mix-bus processing rather than a missing stem."
                .into(),
        );
        return report;
    }

    if let Some(cause) = polarity {
        report.likely_causes.push(cause);
    }
    describe_causes(
        &mut report,
        &anomalies,
        missing_side,
        lag_at_limit,
        large_offset,
        high_corr.min(low_corr),
    );
    report.status = "warn_mismatch".into();
    if report.likely_causes.is_empty() {
        report.likely_causes.push(
            "Stem sum does not null against the mix. Check for a missing bus, an extra unmuted track, or a mis-routed return."
                .into(),
        );
    }
    let _ = localized_holes;
    report
}

fn empty_report() -> StemIntegrityReport {
    StemIntegrityReport {
        status: "pass".into(),
        source: "local_pcm".into(),
        lag_samples: 0,
        lag_ms: 0.0,
        gain_offset_db: 0.0,
        null_residual_db: 0.0,
        plr_delta_db: 0.0,
        residual_side_ratio: 0.0,
        missing_bands: Vec::new(),
        likely_causes: Vec::new(),
        stem_flags: Vec::new(),
        coherence: None,
        band_energy_delta_db: None,
        band_residual_db: None,
    }
}

fn is_muted(stem: &AudioBuffer) -> bool {
    if stem.frames() == 0 {
        return true;
    }
    let loud = loudness::measure(&stem.left, &stem.right, stem.sample_rate);
    if loud.integrated_lufs.is_finite() {
        return loud.integrated_lufs < MUTED_LUFS;
    }
    let rms = stereo_rms(&stem.left, &stem.right);
    db20(rms) < MUTED_LUFS
}

fn flag_parent_sums(stems: &[(String, AudioBuffer)], report: &mut StemIntegrityReport) {
    if stems.len() < 3 {
        return;
    }
    let stats = stem_covariances(stems);
    if stats.n < 32 {
        return;
    }
    for i in 0..stems.len() {
        let others: Vec<usize> = (0..stems.len()).filter(|&j| j != i).collect();
        if let Some((corr, members)) = best_parent_subset(i, &others, &stats) {
            if corr > 0.98 {
                let names = members
                    .iter()
                    .map(|&j| stems[j].0.as_str())
                    .collect::<Vec<_>>()
                    .join(" + ");
                report.stem_flags.push(StemFlag {
                    name: stems[i].0.clone(),
                    reason: format!("parent: correlation {corr:.4} with {names}"),
                });
                report.likely_causes.push(format!(
                    "{} matches {names} (correlation {corr:.4}). A parent bus and its child stems may both be included.",
                    stems[i].0
                ));
                return;
            }
        }
    }
}

struct StemCov {
    n: usize,
    cov: Vec<Vec<f64>>,
}

fn stem_covariances(stems: &[(String, AudioBuffer)]) -> StemCov {
    let n = stems
        .iter()
        .map(|(_, stem)| stem.frames())
        .min()
        .unwrap_or(0);
    let count = stems.len();
    let mut mean = vec![0.0; count];
    if n == 0 {
        return StemCov {
            n,
            cov: vec![vec![0.0; count]; count],
        };
    }
    for (index, (_, stem)) in stems.iter().enumerate() {
        let mut sum = 0.0;
        for i in 0..n {
            sum += 0.5 * (stem.left[i] + stem.right[i]);
        }
        mean[index] = sum / n as f64;
    }
    let mut cov = vec![vec![0.0; count]; count];
    for i in 0..n {
        let mut centered = vec![0.0; count];
        for (index, (_, stem)) in stems.iter().enumerate() {
            centered[index] = 0.5 * (stem.left[i] + stem.right[i]) - mean[index];
        }
        for a in 0..count {
            for b in a..count {
                cov[a][b] += centered[a] * centered[b];
            }
        }
    }
    for a in 0..count {
        for b in a..count {
            cov[b][a] = cov[a][b];
        }
    }
    StemCov { n, cov }
}

fn best_parent_subset(parent: usize, others: &[usize], stats: &StemCov) -> Option<(f64, Vec<usize>)> {
    let m = others.len();
    if m < 2 {
        return None;
    }
    let mut best: Option<(f64, Vec<usize>)> = None;
    let consider = |members: Vec<usize>, best: &mut Option<(f64, Vec<usize>)>| {
        if members.len() < 2 {
            return;
        }
        let corr = subset_corr_from_cov(parent, &members, stats);
        if best.as_ref().map(|(c, _)| corr > *c).unwrap_or(true) {
            *best = Some((corr, members));
        }
    };
    if stems_exhaustive(m) {
        // others <= 11 keeps the exhaustive search bounded: at most 2^11 subsets.
        let limit = 1usize << m;
        for mask in 1..limit {
            let members: Vec<usize> = (0..m)
                .filter(|bit| mask & (1usize << bit) != 0)
                .map(|bit| others[bit])
                .collect();
            consider(members, &mut best);
        }
    } else {
        for a in 0..m {
            for b in (a + 1)..m {
                consider(vec![others[a], others[b]], &mut best);
                for c in (b + 1)..m {
                    consider(vec![others[a], others[b], others[c]], &mut best);
                }
            }
        }
        consider(others.to_vec(), &mut best);
        if let Some((_, seed)) = best.clone() {
            let mut members = seed;
            loop {
                let mut improved = None;
                for &candidate in others {
                    if members.contains(&candidate) {
                        continue;
                    }
                    let mut trial = members.clone();
                    trial.push(candidate);
                    let corr = subset_corr_from_cov(parent, &trial, stats);
                    if corr > subset_corr_from_cov(parent, &members, stats) + 1.0e-6 {
                        let better = improved
                            .as_ref()
                            .map(|(best_corr, _)| corr > *best_corr)
                            .unwrap_or(true);
                        if better {
                            improved = Some((corr, trial));
                        }
                    }
                }
                match improved {
                    Some((_, trial)) => members = trial,
                    None => break,
                }
            }
            consider(members, &mut best);
        }
    }
    best
}

fn stems_exhaustive(other_count: usize) -> bool {
    other_count <= 11
}

fn subset_corr_from_cov(parent: usize, members: &[usize], stats: &StemCov) -> f64 {
    let var_parent = stats.cov[parent][parent];
    if var_parent <= 1e-20 {
        return 0.0;
    }
    let mut cov_parent_sum = 0.0;
    let mut var_sum = 0.0;
    for &j in members {
        cov_parent_sum += stats.cov[parent][j];
        for &k in members {
            var_sum += stats.cov[j][k];
        }
    }
    if var_sum <= 1e-20 {
        return 0.0;
    }
    let corr = cov_parent_sum / (var_parent.sqrt() * var_sum.sqrt());
    if corr.is_finite() {
        corr.abs()
    } else {
        0.0
    }
}

fn flag_duplicates(stems: &[(String, AudioBuffer)], report: &mut StemIntegrityReport) {
    for i in 0..stems.len() {
        for j in (i + 1)..stems.len() {
            let corr = pair_corr(&stems[i].1, &stems[j].1);
            if corr > DUPLICATE_CORR {
                let reason = format!(
                    "duplicate: pairwise correlation {corr:.4} with {}",
                    stems[j].0
                );
                report.stem_flags.push(StemFlag {
                    name: stems[i].0.clone(),
                    reason: reason.clone(),
                });
                report.stem_flags.push(StemFlag {
                    name: stems[j].0.clone(),
                    reason: format!(
                        "duplicate: pairwise correlation {corr:.4} with {}",
                        stems[i].0
                    ),
                });
                report.likely_causes.push(format!(
                    "{} and {} are nearly identical (correlation {corr:.4}). A bus and its parent, or a double-exported stem, may both be included.",
                    stems[i].0, stems[j].0
                ));
            }
        }
    }
}

fn pair_corr(a: &AudioBuffer, b: &AudioBuffer) -> f64 {
    let n = a.frames().min(b.frames());
    if n < 8 {
        return 0.0;
    }
    let mut am = Vec::with_capacity(n);
    let mut bm = Vec::with_capacity(n);
    for i in 0..n {
        am.push(0.5 * (a.left[i] + a.right[i]));
        bm.push(0.5 * (b.left[i] + b.right[i]));
    }
    let c = pearson(&am, &bm);
    if c.is_finite() {
        c.abs()
    } else {
        0.0
    }
}

fn sum_stems(stems: &[(String, AudioBuffer)], mix_frames: usize) -> AudioBuffer {
    let frames = stems
        .iter()
        .map(|(_, stem)| stem.frames())
        .min()
        .unwrap_or(0)
        .min(mix_frames);
    let rate = stems
        .first()
        .map(|(_, stem)| stem.sample_rate)
        .unwrap_or(48_000);
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    for (_, stem) in stems {
        for i in 0..frames {
            left[i] += stem.left[i];
            right[i] += stem.right[i];
        }
    }
    AudioBuffer {
        sample_rate: rate,
        left,
        right,
    }
}

#[allow(dead_code)]
fn mono(buf: &AudioBuffer) -> Vec<f64> {
    let n = buf.frames();
    (0..n)
        .map(|i| 0.5 * (buf.left[i] + buf.right[i]))
        .collect()
}

fn fft_lag(mix: &[f64], sum: &[f64], rate: u32, max_lag: i64) -> (i64, f64) {
    let n = mix.len().min(sum.len());
    if n < 16 {
        return (0, 0.0);
    }
    let search = n.min(((LAG_SEARCH_S * rate as f64) as usize).max(max_lag as usize * 4));
    let a = &mix[..search.min(mix.len())];
    let b = &sum[..search.min(sum.len())];
    let nfft = (a.len() + b.len()).next_power_of_two().max(32);
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(nfft);
    let ifft = planner.plan_fft_inverse(nfft);
    let mut fa = vec![Complex::new(0.0, 0.0); nfft];
    let mut fb = vec![Complex::new(0.0, 0.0); nfft];
    for (i, &s) in a.iter().enumerate() {
        fa[i] = Complex::new(s, 0.0);
    }
    for (i, &s) in b.iter().enumerate() {
        fb[i] = Complex::new(s, 0.0);
    }
    fft.process(&mut fa);
    fft.process(&mut fb);
    for i in 0..nfft {
        fa[i] *= fb[i].conj();
    }
    ifft.process(&mut fa);
    let scale = 1.0 / nfft as f64;
    let energy_a = a.iter().map(|s| s * s).sum::<f64>().sqrt();
    let energy_b = b.iter().map(|s| s * s).sum::<f64>().sqrt();
    let denom = (energy_a * energy_b).max(1e-20);

    let mut best_lag = 0i64;
    let mut best = f64::NEG_INFINITY;
    let mut neg_lag = 0i64;
    let mut neg = 1.0;
    for lag in -max_lag..=max_lag {
        // Peak index for correlating mix[n] * sum[n - k] is k.
        // Stems delayed by D samples peak at k = -D, so lag_samples = -k.
        let k = -lag;
        let idx = if k >= 0 {
            k as usize
        } else {
            nfft - ((-k) as usize)
        };
        if idx >= nfft {
            continue;
        }
        let value = fa[idx].re * scale / denom;
        if value > best {
            best = value;
            best_lag = lag;
        }
        if value < neg {
            neg = value;
            neg_lag = lag;
        }
    }
    NEG_LAG.with(|slot| slot.set((neg_lag, neg)));
    (best_lag, best)
}

thread_local! {
    static NEG_LAG: std::cell::Cell<(i64, f64)> = const { std::cell::Cell::new((0, 0.0)) };
}

struct LagChoice {
    lag: i64,
    peak: f64,
    inverted: bool,
}

fn choose_lag(mix: &[f64], sum: &[f64], rate: u32, max_lag: i64) -> LagChoice {
    let (pos_lag, pos_peak) = fft_lag(mix, sum, rate, max_lag);
    let (neg_lag, neg_peak) = NEG_LAG.with(|slot| slot.get());
    // A mix-bus phase rotation can make a nearby negative peak larger than the
    // positive peak. Use that negative peak only when the positive peak is weak.
    if pos_peak < 0.45 && neg_peak < -0.60 && neg_peak.abs() > pos_peak + 0.15 {
        LagChoice {
            lag: neg_lag,
            peak: neg_peak.abs(),
            inverted: true,
        }
    } else {
        LagChoice {
            lag: pos_lag,
            peak: pos_peak,
            inverted: false,
        }
    }
}

fn offset_beyond_search(mix: &[f64], sum: &[f64], rate: u32, max_lag: i64, in_window_peak: f64) -> bool {
    let wide = ((0.8 * rate as f64) as i64).max(max_lag + 1);
    let (lag, peak) = fft_lag(mix, sum, rate, wide);
    let _ = lag;
    peak > in_window_peak + 0.12 && peak > 0.40 && lag.abs() > max_lag
}

fn mono_prefix(buf: &AudioBuffer, n: usize) -> Vec<f64> {
    let n = n.min(buf.frames());
    (0..n).map(|i| 0.5 * (buf.left[i] + buf.right[i])).collect()
}

fn highpass_prefix(left: &[f64], right: &[f64], rate: u32, hz: f64, n: usize) -> Vec<f64> {
    let n = n.min(left.len()).min(right.len());
    highpass_mono(&left[..n], &right[..n], rate, hz)
}

fn per_stem_lag(
    mix: &AudioBuffer,
    stems: &[(String, AudioBuffer)],
    rate: u32,
    max_lag: i64,
) -> Option<LagChoice> {
    let search_n = mix.frames().min(((LAG_SEARCH_S * rate as f64) as usize).max(max_lag as usize * 4));
    let mix_mono = mono_prefix(mix, search_n);
    let mut best: Option<LagChoice> = None;
    for (_, stem) in stems {
        let stem_mono = mono_prefix(stem, search_n);
        let choice = choose_lag(&mix_mono, &stem_mono, rate, max_lag);
        if best.as_ref().map(|prev| choice.peak > prev.peak).unwrap_or(true) {
            best = Some(choice);
        }
    }
    best
}

fn align_stereo(
    mix: &AudioBuffer,
    sum: &AudioBuffer,
    lag: i64,
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let mix_n = mix.frames();
    let sum_n = sum.frames();
    let (mix_off, sum_off) = if lag >= 0 {
        (0usize, lag as usize)
    } else {
        ((-lag) as usize, 0usize)
    };
    if mix_off >= mix_n || sum_off >= sum_n {
        return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    }
    let n = (mix_n - mix_off).min(sum_n - sum_off);
    (
        mix.left[mix_off..mix_off + n].to_vec(),
        mix.right[mix_off..mix_off + n].to_vec(),
        sum.left[sum_off..sum_off + n].to_vec(),
        sum.right[sum_off..sum_off + n].to_vec(),
    )
}

fn choose_gain(ls_gain: f64, rms_gain: f64, corr: f64) -> f64 {
    let rms = if rms_gain.is_finite() && rms_gain > 1e-12 {
        rms_gain
    } else {
        1.0
    };
    if ls_gain > 1e-12 && corr >= GAIN_CORR_FLOOR {
        let delta = (20.0 * (ls_gain / rms).log10()).abs();
        if delta <= 1.5 {
            return ls_gain;
        }
    }
    rms
}

fn side_energy(left: &[f64], right: &[f64]) -> f64 {
    let n = left.len().min(right.len());
    let mut side_e = 0.0;
    for i in 0..n {
        let side = 0.5 * (left[i] - right[i]);
        side_e += side * side;
    }
    side_e
}

fn highpass_mono(left: &[f64], right: &[f64], rate: u32, hz: f64) -> Vec<f64> {
    let n = left.len().min(right.len());
    let rc = 1.0 / (2.0 * std::f64::consts::PI * hz.max(1.0));
    let dt = 1.0 / rate.max(1) as f64;
    let alpha = rc / (rc + dt);
    let mut out = Vec::with_capacity(n);
    let mut prev_x = 0.0;
    let mut prev_y = 0.0;
    for i in 0..n {
        let x = 0.5 * (left[i] + right[i]);
        let y = alpha * (prev_y + x - prev_x);
        out.push(y);
        prev_x = x;
        prev_y = y;
    }
    out
}

fn lowpass_mono(left: &[f64], right: &[f64], rate: u32, hz: f64) -> Vec<f64> {
    let n = left.len().min(right.len());
    let rc = 1.0 / (2.0 * std::f64::consts::PI * hz.max(1.0));
    let dt = 1.0 / rate.max(1) as f64;
    let alpha = dt / (rc + dt);
    let mut out = Vec::with_capacity(n);
    let mut acc = 0.0;
    for i in 0..n {
        let x = 0.5 * (left[i] + right[i]);
        acc += alpha * (x - acc);
        out.push(acc);
    }
    out
}

fn lowband_corr(mix_l: &[f64], mix_r: &[f64], sum_l: &[f64], sum_r: &[f64], rate: u32) -> f64 {
    let a = lowpass_mono(mix_l, mix_r, rate, HIGH_BAND_HZ);
    let b = lowpass_mono(sum_l, sum_r, rate, HIGH_BAND_HZ);
    let c = pearson(&a, &b);
    if c.is_finite() {
        c
    } else {
        0.0
    }
}

fn highband_corr(mix_l: &[f64], mix_r: &[f64], sum_l: &[f64], sum_r: &[f64], rate: u32) -> f64 {
    let a = highpass_mono(mix_l, mix_r, rate, HIGH_BAND_HZ);
    let b = highpass_mono(sum_l, sum_r, rate, HIGH_BAND_HZ);
    let c = pearson(&a, &b);
    if c.is_finite() {
        c
    } else {
        0.0
    }
}

struct BandMatch {
    body_matched: bool,
    median_delta_db: f64,
    body_surplus_db: f64,
    body_shortfall_db: f64,
    residual_db: f64,
}

fn occupied_band_match(
    mix_l: &[f64],
    mix_r: &[f64],
    sum_l: &[f64],
    sum_r: &[f64],
    rate: u32,
) -> BandMatch {
    let mix_m = window_mono(mix_l, mix_r, 0, mix_l.len());
    let sum_m = window_mono(sum_l, sum_r, 0, sum_l.len());
    let mix_e = third_octave_energy(&mix_m, rate);
    let sum_e = third_octave_energy(&sum_m, rate);
    let peak = mix_e.iter().copied().fold(0.0, f64::max).max(1e-20);
    let mut deltas = Vec::new();
    let mut body_surplus: f64 = 0.0;
    let mut body_shortfall: f64 = 0.0;
    let mut body_count = 0usize;
    let mut mix_power = 0.0;
    let mut residual_power = 0.0;
    for i in 0..mix_e.len() {
        if mix_e[i] < peak * EMPTY_BAND_RATIO {
            continue;
        }
        let delta = 10.0 * (sum_e[i].max(1e-20) / mix_e[i].max(1e-20)).log10();
        deltas.push(delta);
        let hz = THIRD_OCTAVE_HZ[i];
        let edge = hz <= 40.0 || hz >= 12_500.0;
        if !edge {
            body_count += 1;
            if delta > body_surplus {
                body_surplus = delta;
            }
            if delta < body_shortfall {
                body_shortfall = delta;
            }
            let mix_mag = mix_e[i].max(0.0).sqrt();
            let sum_mag = sum_e[i].max(0.0).sqrt();
            mix_power += mix_e[i];
            residual_power += (mix_mag - sum_mag) * (mix_mag - sum_mag);
        }
    }
    if deltas.is_empty() {
        return BandMatch {
            body_matched: false,
            median_delta_db: 0.0,
            body_surplus_db: 0.0,
            body_shortfall_db: 0.0,
            residual_db: 0.0,
        };
    }
    deltas.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = deltas[deltas.len() / 2];
    let residual_db = if mix_power > 1e-20 {
        10.0 * (residual_power / mix_power).max(1e-20).log10()
    } else {
        0.0
    };
    BandMatch {
        body_matched: body_count > 0
            && body_surplus <= BAND_MATCH_DB
            && body_shortfall >= -BAND_MATCH_DB,
        median_delta_db: median,
        body_surplus_db: body_surplus,
        body_shortfall_db: body_shortfall,
        residual_db,
    }
}

fn optimal_gain(mix_l: &[f64], mix_r: &[f64], sum_l: &[f64], sum_r: &[f64]) -> f64 {
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..mix_l.len() {
        num += mix_l[i] * sum_l[i] + mix_r[i] * sum_r[i];
        den += sum_l[i] * sum_l[i] + sum_r[i] * sum_r[i];
    }
    if den <= 1e-20 {
        1.0
    } else {
        num / den
    }
}

fn stereo_rms(left: &[f64], right: &[f64]) -> f64 {
    let n = left.len().min(right.len());
    if n == 0 {
        return 0.0;
    }
    let mut acc = 0.0;
    for i in 0..n {
        acc += left[i] * left[i] + right[i] * right[i];
    }
    (acc / (2 * n) as f64).sqrt()
}

fn stereo_corr(al: &[f64], ar: &[f64], bl: &[f64], br: &[f64]) -> f64 {
    let n = al.len().min(ar.len()).min(bl.len()).min(br.len());
    if n < 8 {
        return 0.0;
    }
    let mut a = Vec::with_capacity(n);
    let mut b = Vec::with_capacity(n);
    for i in 0..n {
        a.push(0.5 * (al[i] + ar[i]));
        b.push(0.5 * (bl[i] + br[i]));
    }
    let c = pearson(&a, &b);
    if c.is_finite() {
        c
    } else {
        0.0
    }
}

fn plr_db(left: &[f64], right: &[f64], rate: u32) -> f64 {
    let loud = loudness::measure(left, right, rate);
    let peak = db20(max_abs(left).max(max_abs(right)));
    if loud.integrated_lufs.is_finite() && peak.is_finite() {
        peak - loud.integrated_lufs
    } else {
        f64::NAN
    }
}

fn crest_db(left: &[f64], right: &[f64]) -> f64 {
    let peak = max_abs(left).max(max_abs(right));
    let rms = stereo_rms(left, right);
    if rms > 1e-20 {
        db20(peak / rms)
    } else {
        f64::NAN
    }
}

fn side_ratio(left: &[f64], right: &[f64]) -> f64 {
    let n = left.len().min(right.len());
    if n == 0 {
        return 0.0;
    }
    let mut mid_e = 0.0;
    let mut side_e = 0.0;
    for i in 0..n {
        let mid = 0.5 * (left[i] + right[i]);
        let side = 0.5 * (left[i] - right[i]);
        mid_e += mid * mid;
        side_e += side * side;
    }
    let total = mid_e + side_e;
    if total <= 1e-20 {
        0.0
    } else {
        side_e / total
    }
}

#[derive(Clone, Debug)]
struct BandAnomaly {
    band_hz: f64,
    delta_db: f64,
    direction: String,
    window_start_s: f64,
    window_end_s: f64,
}

fn localize_bands(
    mix_l: &[f64],
    mix_r: &[f64],
    sum_l: &[f64],
    sum_r: &[f64],
    _res_l: &[f64],
    _res_r: &[f64],
    rate: u32,
) -> Vec<BandAnomaly> {
    let n = mix_l.len();
    let win = ((WINDOW_S * rate as f64) as usize).max(rate as usize / 2);
    let hop = (win / 2).max(1);
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut window_levels = Vec::new();
    while start < n {
        let end = (start + win).min(n);
        if end - start < rate as usize / 4 {
            break;
        }
        window_levels.push(stereo_rms(&mix_l[start..end], &mix_r[start..end]));
        if end == n {
            break;
        }
        start += hop;
    }
    let mut ranked_levels = window_levels.clone();
    ranked_levels.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_level = ranked_levels
        .get(ranked_levels.len() / 2)
        .copied()
        .unwrap_or(0.0);
    let silence_floor = (median_level * WINDOW_SILENCE_REL).max(1.0e-4);
    let duration_s = n as f64 / rate as f64;
    let body_cut_s = duration_s * 0.75;
    let mut body_levels: Vec<f64> = Vec::new();
    let mut scan = 0usize;
    let mut scan_index = 0usize;
    while scan < n {
        let end = (scan + win).min(n);
        if end - scan < rate as usize / 4 {
            break;
        }
        if (scan as f64 / rate as f64) < body_cut_s {
            body_levels.push(window_levels.get(scan_index).copied().unwrap_or(0.0));
        }
        scan_index += 1;
        if end == n {
            break;
        }
        scan += hop;
    }
    body_levels.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let body_median = body_levels
        .get(body_levels.len() / 2)
        .copied()
        .unwrap_or(median_level);
    let fade_floor = (body_median * 0.90).max(silence_floor);
    let ending_level = window_levels.last().copied().unwrap_or(0.0);
    let fade_from = if ending_level < body_median * 0.75 {
        window_levels
            .iter()
            .rposition(|level| *level >= fade_floor)
            .map(|index| index + 1)
            .unwrap_or(0)
    } else {
        window_levels.len()
    };
    start = 0;
    let mut window_index = 0usize;
    while start < n {
        let end = (start + win).min(n);
        if end - start < rate as usize / 4 {
            break;
        }
        let level = window_levels.get(window_index).copied().unwrap_or(0.0);
        let t0 = start as f64 / rate as f64;
        window_index += 1;
        let fading = window_index > fade_from && level < fade_floor;
        if level < silence_floor || fading {
            if end == n {
                break;
            }
            start += hop;
            continue;
        }
        let mix_m = window_mono(mix_l, mix_r, start, end);
        let sum_m = window_mono(sum_l, sum_r, start, end);
        let mix_e = third_octave_energy(&mix_m, rate);
        let sum_e = third_octave_energy(&sum_m, rate);
        let peak = mix_e.iter().copied().fold(0.0, f64::max).max(1e-20);
        let t1 = end as f64 / rate as f64;
        for (i, &hz) in THIRD_OCTAVE_HZ.iter().enumerate() {
            if mix_e[i] < peak * EMPTY_BAND_RATIO {
                continue;
            }
            let em = mix_e[i].max(1e-20);
            let es = sum_e[i].max(1e-20);
            // Mix-bus clipping can leave hash in bands the stems never occupied.
            if es < peak * EMPTY_BAND_RATIO && em < peak * 1.0e-2 {
                continue;
            }
            let delta = 10.0 * (es / em).log10();
            if delta.abs() > BAND_DELTA_DB {
                let direction = if es + 1e-20 < em {
                    "shortfall"
                } else {
                    "surplus"
                };
                out.push(BandAnomaly {
                    band_hz: hz,
                    delta_db: delta,
                    direction: direction.into(),
                    window_start_s: t0,
                    window_end_s: t1,
                });
            }
        }
        if end == n {
            break;
        }
        start += hop;
    }
    out
}

fn window_mono(left: &[f64], right: &[f64], start: usize, end: usize) -> Vec<f64> {
    (start..end)
        .map(|i| 0.5 * (left[i] + right[i]))
        .collect()
}

fn third_octave_energy(x: &[f64], rate: u32) -> Vec<f64> {
    let mut energy = vec![0.0; THIRD_OCTAVE_HZ.len()];
    if x.len() < 32 {
        return energy;
    }
    let nfft = x.len().next_power_of_two().min(32_768).max(256);
    let hop = nfft / 2;
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(nfft);
    let mut acc = vec![0.0; nfft / 2 + 1];
    let mut frames = 0usize;
    let mut pos = 0usize;
    let mut buf = vec![Complex::new(0.0, 0.0); nfft];
    while pos + nfft <= x.len() || (frames == 0 && !x.is_empty()) {
        for i in 0..nfft {
            let s = if pos + i < x.len() { x[pos + i] } else { 0.0 };
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / nfft as f64).cos();
            buf[i] = Complex::new(s * w, 0.0);
        }
        fft.process(&mut buf);
        for k in 0..acc.len() {
            acc[k] += buf[k].norm_sqr();
        }
        frames += 1;
        if pos + nfft >= x.len() {
            break;
        }
        pos += hop;
    }
    if frames == 0 {
        return energy;
    }
    let df = rate as f64 / nfft as f64;
    for (i, &fc) in THIRD_OCTAVE_HZ.iter().enumerate() {
        let lo = fc * 2f64.powf(-1.0 / 6.0);
        let hi = (fc * 2f64.powf(1.0 / 6.0)).min(rate as f64 / 2.0);
        let mut e = 0.0;
        for k in 0..acc.len() {
            let f = k as f64 * df;
            if f >= lo && f < hi {
                e += acc[k] / frames as f64;
            }
        }
        energy[i] = e;
    }
    energy
}

fn compact_anomalies(rows: &[BandAnomaly]) -> Vec<MissingBand> {
    let mut ranked = rows.to_vec();
    ranked.sort_by(|a, b| {
        b.delta_db
            .abs()
            .partial_cmp(&a.delta_db.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out = Vec::new();
    for row in ranked {
        if out.len() >= MAX_MISSING_BANDS {
            break;
        }
        if out.iter().any(|kept: &MissingBand| {
            (kept.band_hz - row.band_hz).abs() < 0.1
                && kept.direction == row.direction
                && (kept.window_start_s - row.window_start_s).abs() < 0.1
        }) {
            continue;
        }
        out.push(MissingBand {
            band_hz: row.band_hz,
            delta_db: row.delta_db,
            direction: row.direction,
            window_start_s: row.window_start_s,
            window_end_s: row.window_end_s,
        });
    }
    out
}

fn residual_tracks_loud_frames(
    mix_l: &[f64],
    mix_r: &[f64],
    res_l: &[f64],
    res_r: &[f64],
    rate: u32,
) -> bool {
    let hop = ((0.050 * rate as f64) as usize).max(32);
    let n = mix_l.len();
    let mut mix_e = Vec::new();
    let mut res_e = Vec::new();
    let mut i = 0;
    while i + hop <= n {
        mix_e.push(mean_square(&mix_l[i..i + hop]) + mean_square(&mix_r[i..i + hop]));
        res_e.push(mean_square(&res_l[i..i + hop]) + mean_square(&res_r[i..i + hop]));
        i += hop;
    }
    if mix_e.len() < 4 {
        return false;
    }
    let c = pearson(&mix_e, &res_e);
    c.is_finite() && c > 0.45
}

fn quiet_sections_match(
    mix_l: &[f64],
    mix_r: &[f64],
    res_l: &[f64],
    res_r: &[f64],
    rate: u32,
) -> bool {
    let hop = ((0.050 * rate as f64) as usize).max(32);
    let n = mix_l.len();
    let mut frames = Vec::new();
    let mut i = 0;
    while i + hop <= n {
        let e = mean_square(&mix_l[i..i + hop]) + mean_square(&mix_r[i..i + hop]);
        frames.push((e, i));
        i += hop;
    }
    if frames.len() < 4 {
        return true;
    }
    let mut energies: Vec<f64> = frames.iter().map(|(e, _)| *e).collect();
    energies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let thresh = energies[energies.len() / 3];
    let mut mix_acc = 0.0;
    let mut res_acc = 0.0;
    let mut count = 0usize;
    for (e, start) in frames {
        if e <= thresh {
            mix_acc += e;
            res_acc += mean_square(&res_l[start..start + hop]) + mean_square(&res_r[start..start + hop]);
            count += 1;
        }
    }
    if count == 0 || mix_acc <= 1e-20 {
        return true;
    }
    (res_acc / mix_acc).sqrt() < 0.15
}

fn smooth_spectral_tilt(rows: &[BandAnomaly]) -> bool {
    if rows.len() < 6 {
        return false;
    }
    let mut by_band: Vec<(f64, f64)> = THIRD_OCTAVE_HZ
        .iter()
        .map(|&hz| {
            let mut sum = 0.0;
            let mut n = 0.0;
            for row in rows {
                if (row.band_hz - hz).abs() < 0.1 {
                    sum += row.delta_db;
                    n += 1.0;
                }
            }
            (hz, if n > 0.0 { sum / n } else { 0.0 })
        })
        .collect();
    by_band.retain(|(_, d)| d.abs() > 0.2);
    if by_band.len() < 6 {
        return false;
    }
    let mut sign_changes = 0;
    for pair in by_band.windows(2) {
        if pair[0].1.signum() != pair[1].1.signum() && pair[0].1.abs() > 0.5 && pair[1].1.abs() > 0.5
        {
            sign_changes += 1;
        }
    }
    sign_changes <= 2
}

fn localized_shortfall_dominates(rows: &[BandAnomaly]) -> bool {
    // A missing dry bus leaves a deep, narrow hole. Mix-bus limiting spreads
    // leftover energy across many bands, so a handful of huge shortfalls is
    // treated as a stem mismatch rather than a limiter delta.
    let deep: Vec<_> = rows
        .iter()
        .filter(|row| row.direction == "shortfall" && row.delta_db < -12.0)
        .collect();
    if deep.len() < 2 {
        return false;
    }
    let low = deep.iter().any(|row| (40.0..=100.0).contains(&row.band_hz));
    let presence = deep
        .iter()
        .any(|row| (1000.0..=4000.0).contains(&row.band_hz));
    (low || presence) && deep.len() <= 8
}

fn magnitude_squared_coherence_stereo(
    mix_l: &[f64],
    mix_r: &[f64],
    sum_l: &[f64],
    sum_r: &[f64],
    rate: u32,
) -> f64 {
    let n = mix_l.len().min(sum_l.len()).min(mix_r.len()).min(sum_r.len());
    let nfft = 4096usize;
    if n < nfft {
        return 0.0;
    }
    let hop = nfft / 2;
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(nfft);
    let bins = nfft / 2 + 1;
    let mut pxx = vec![0.0; bins];
    let mut pyy = vec![0.0; bins];
    let mut pxy = vec![Complex::new(0.0, 0.0); bins];
    let mut mix_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut sum_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut pos = 0usize;
    let mut frames = 0usize;
    while pos + nfft <= n {
        for i in 0..nfft {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / nfft as f64).cos();
            let mix_m = 0.5 * (mix_l[pos + i] + mix_r[pos + i]);
            let sum_m = 0.5 * (sum_l[pos + i] + sum_r[pos + i]);
            mix_buf[i] = Complex::new(mix_m * w, 0.0);
            sum_buf[i] = Complex::new(sum_m * w, 0.0);
        }
        fft.process(&mut mix_buf);
        fft.process(&mut sum_buf);
        for k in 0..bins {
            pxx[k] += mix_buf[k].norm_sqr();
            pyy[k] += sum_buf[k].norm_sqr();
            pxy[k] += mix_buf[k] * sum_buf[k].conj();
        }
        frames += 1;
        pos += hop;
    }
    coherence_median(&pxx, &pyy, &pxy, rate, frames)
}

fn coherence_median(
    pxx: &[f64],
    pyy: &[f64],
    pxy: &[Complex<f64>],
    rate: u32,
    frames: usize,
) -> f64 {
    if frames < 2 {
        return 0.0;
    }
    let nfft = (pxx.len() - 1) * 2;
    let df = rate as f64 / nfft as f64;
    let peak_x = pxx.iter().copied().fold(0.0, f64::max).max(1e-30);
    let peak_y = pyy.iter().copied().fold(0.0, f64::max).max(1e-30);
    let mut values = Vec::new();
    for k in 0..pxx.len() {
        let freq = k as f64 * df;
        if !(30.0..=10_000.0).contains(&freq) {
            continue;
        }
        if pxx[k] < peak_x * 1.0e-4 || pyy[k] < peak_y * 1.0e-4 {
            continue;
        }
        let denom = pxx[k] * pyy[k];
        if denom <= 1e-30 {
            continue;
        }
        values.push((pxy[k].norm_sqr() / denom).clamp(0.0, 1.0));
    }
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

fn drop_edge_rolloff(rows: &[BandAnomaly]) -> Vec<BandAnomaly> {
    let median_delta = |hz: f64| -> Option<f64> {
        let mut vals: Vec<f64> = rows
            .iter()
            .filter(|row| (row.band_hz - hz).abs() < 0.1)
            .map(|row| row.delta_db)
            .collect();
        if vals.is_empty() {
            return None;
        }
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(vals[vals.len() / 2])
    };
    let body_ok = !persistent_shortfall(rows);
    let low_cut = [25.0, 31.5, 40.0].iter().any(|&hz| {
        median_delta(hz).map(|delta| delta > 3.0).unwrap_or(false)
    }) && body_ok;
    let high_cut = [12_500.0, 16_000.0, 20_000.0].iter().any(|&hz| {
        median_delta(hz)
            .map(|delta| delta.abs() > 3.0)
            .unwrap_or(false)
    }) && body_ok;
    rows.iter()
        .filter(|row| {
            let low_edge = row.band_hz <= 40.0 && row.direction == "surplus";
            let high_edge = row.band_hz >= 12_500.0;
            !((low_cut && low_edge) || (high_cut && high_edge))
        })
        .cloned()
        .collect()
}

fn persistent_shortfall(rows: &[BandAnomaly]) -> bool {
    range_shortfall(rows, 40.0, 160.0)
        || range_shortfall(rows, 200.0, 800.0)
        || range_shortfall(rows, 1000.0, 10_000.0)
}

fn range_shortfall(rows: &[BandAnomaly], lo: f64, hi: f64) -> bool {
    let hits: Vec<&BandAnomaly> = rows
        .iter()
        .filter(|row| {
            row.direction == "shortfall"
                && row.delta_db < -6.0
                && (lo..=hi).contains(&row.band_hz)
        })
        .collect();
    if hits.len() < 2 {
        return false;
    }
    let mut windows: Vec<i64> = hits
        .iter()
        .map(|row| (row.window_start_s * 2.0).round() as i64)
        .collect();
    windows.sort_unstable();
    windows.dedup();
    windows.len() >= 2
}

fn polarity_cause(
    mix: &AudioBuffer,
    stems: &[(String, AudioBuffer)],
    sum: &AudioBuffer,
    lag: i64,
    gain: f64,
    base_null_db: f64,
) -> Option<String> {
    let (mix_l, mix_r, sum_l, sum_r) = align_stereo(mix, sum, lag);
    let flipped_null = null_after_gain(&mix_l, &mix_r, &sum_l, &sum_r, -gain);
    let signed = stereo_corr(&mix_l, &mix_r, &sum_l, &sum_r);
    if flipped_null + 1.0 < base_null_db || signed < -0.5 {
        return Some(
            "Flipping the stem-sum polarity deepens the null. The mix or the stem set is inverted."
                .into(),
        );
    }
    let duplicated: Vec<&str> = report_duplicate_names(stems);
    let mut best: Option<(String, f64)> = None;
    for (name, stem) in stems {
        if duplicated.iter().any(|dup| *dup == name) {
            continue;
        }
        if let Some(score) = stem_polarity_score(mix, sum, stem, lag) {
            if score < -0.45 {
                let better = best.as_ref().map(|(_, current)| score < *current).unwrap_or(true);
                if better {
                    best = Some((name.clone(), score));
                }
            }
        }
    }
    best.map(|(name, _)| {
        format!("Flipping {name} deepens the null. Check that stem's polarity before boosting EQ.")
    })
}

/// Median cosine of stem-to-mix phase after mix-bus rotation is removed.
/// Negative means the stem is inverted relative to the rest of the sum.
fn stem_polarity_score(
    mix: &AudioBuffer,
    sum: &AudioBuffer,
    stem: &AudioBuffer,
    lag: i64,
) -> Option<f64> {
    let nfft = 4096usize;
    let hop = nfft / 2;
    let mix_n = mix.frames();
    let sum_n = sum.frames().min(stem.frames());
    let (mix_off, sum_off) = if lag >= 0 {
        (0usize, lag as usize)
    } else {
        ((-lag) as usize, 0usize)
    };
    if mix_off + nfft > mix_n || sum_off + nfft > sum_n {
        return None;
    }
    let n = (mix_n - mix_off).min(sum_n - sum_off);
    let bins = nfft / 2 + 1;
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(nfft);
    let mut mix_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut stem_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut rest_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut sum_buf = vec![Complex::new(0.0, 0.0); nfft];
    let mut p_mix_stem = vec![Complex::new(0.0, 0.0); bins];
    let mut p_mix_rest = vec![Complex::new(0.0, 0.0); bins];
    let mut p_mix_sum = vec![Complex::new(0.0, 0.0); bins];
    let mut p_stem = vec![0.0; bins];
    let mut p_rest = vec![0.0; bins];
    let mut p_sum = vec![0.0; bins];
    let mut p_mix = vec![0.0; bins];
    let mut pos = 0usize;
    let mut frames = 0usize;
    while pos + nfft <= n {
        for i in 0..nfft {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / nfft as f64).cos();
            let mi = mix_off + pos + i;
            let si = sum_off + pos + i;
            let mix_m = 0.5 * (mix.left[mi] + mix.right[mi]);
            let stem_m = 0.5 * (stem.left[si] + stem.right[si]);
            let sum_m = 0.5 * (sum.left[si] + sum.right[si]);
            mix_buf[i] = Complex::new(mix_m * w, 0.0);
            stem_buf[i] = Complex::new(stem_m * w, 0.0);
            rest_buf[i] = Complex::new((sum_m - stem_m) * w, 0.0);
            sum_buf[i] = Complex::new(sum_m * w, 0.0);
        }
        fft.process(&mut mix_buf);
        fft.process(&mut stem_buf);
        fft.process(&mut rest_buf);
        fft.process(&mut sum_buf);
        for k in 0..bins {
            p_mix[k] += mix_buf[k].norm_sqr();
            p_stem[k] += stem_buf[k].norm_sqr();
            p_rest[k] += rest_buf[k].norm_sqr();
            p_sum[k] += sum_buf[k].norm_sqr();
            p_mix_stem[k] += mix_buf[k] * stem_buf[k].conj();
            p_mix_rest[k] += mix_buf[k] * rest_buf[k].conj();
            p_mix_sum[k] += mix_buf[k] * sum_buf[k].conj();
        }
        frames += 1;
        pos += hop;
    }
    if frames < 2 {
        return None;
    }
    let rate = mix.sample_rate;
    let df = rate as f64 / nfft as f64;
    let mut leave_one_out = Vec::new();
    let mut dominated = Vec::new();
    for &fc in THIRD_OCTAVE_HZ.iter() {
        if !(40.0..=8_000.0).contains(&fc) {
            continue;
        }
        let lo = fc * 2f64.powf(-1.0 / 6.0);
        let hi = fc * 2f64.powf(1.0 / 6.0);
        let mut stem_e = 0.0;
        let mut rest_e = 0.0;
        let mut sum_e = 0.0;
        let mut mix_stem = Complex::new(0.0, 0.0);
        let mut mix_rest = Complex::new(0.0, 0.0);
        for k in 0..bins {
            let freq = k as f64 * df;
            if freq < lo || freq >= hi {
                continue;
            }
            stem_e += p_stem[k];
            rest_e += p_rest[k];
            sum_e += p_sum[k];
            mix_stem += p_mix_stem[k];
            mix_rest += p_mix_rest[k];
        }
        let stem_peak = p_stem
            .iter()
            .enumerate()
            .filter(|(k, _)| *k as f64 * df >= 30.0)
            .map(|(_, value)| *value)
            .fold(0.0, f64::max)
            .max(1e-30);
        if stem_e < stem_peak * 1.0e-3 {
            continue;
        }
        if rest_e > 0.20 * stem_e && mix_rest.norm() > 0.0 && mix_stem.norm() > 0.0 {
            leave_one_out.push((mix_stem.arg() - mix_rest.arg()).cos());
        } else if stem_e > 0.55 * sum_e.max(1e-30) {
            dominated.push((mix_stem, stem_e));
        }
    }
    if leave_one_out.len() >= 2 {
        leave_one_out.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        return Some(leave_one_out[leave_one_out.len() / 2]);
    }
    if dominated.len() < 2 {
        return None;
    }
    let phase = minimum_phase_from_cross(&p_mix_sum, &p_sum, &p_mix);
    let mut votes = Vec::new();
    for (cross, _) in dominated {
        // Compare the band cross-spectrum with the minimum-phase bus estimate
        // at the band's strongest bin by using the cross-spectrum phase directly
        // against the mean minimum phase of bins in range. A single band vote
        // uses the cross-spectrum phase minus the nearest-bin estimate below.
        let _ = phase[0];
        votes.push(cross.arg().cos());
    }
    // Dominating-stem fallback: remove the minimum-phase rotation estimated
    // from the mix/sum transfer, then see whether the stem phase is opposite.
    votes.clear();
    for &fc in THIRD_OCTAVE_HZ.iter() {
        if !(40.0..=8_000.0).contains(&fc) {
            continue;
        }
        let lo = fc * 2f64.powf(-1.0 / 6.0);
        let hi = (fc * 2f64.powf(1.0 / 6.0)).min(rate as f64 / 2.0);
        let k0 = ((lo / df).ceil() as usize).min(bins - 1);
        let k1 = ((hi / df).floor() as usize).min(bins - 1);
        if k1 < k0 {
            continue;
        }
        let mut stem_e = 0.0;
        let mut sum_e = 0.0;
        let mut cross = Complex::new(0.0, 0.0);
        let mut bus = 0.0;
        let mut nb = 0.0;
        for k in k0..=k1 {
            stem_e += p_stem[k];
            sum_e += p_sum[k];
            cross += p_mix_stem[k];
            bus += phase[k];
            nb += 1.0;
        }
        if stem_e > 0.55 * sum_e.max(1e-30) && cross.norm() > 0.0 && nb > 0.0 {
            votes.push((cross.arg() - bus / nb).cos());
        }
    }
    if votes.len() < 2 {
        return None;
    }
    votes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(votes[votes.len() / 2])
}

fn minimum_phase_from_cross(pxy: &[Complex<f64>], pyy: &[f64], _pxx: &[f64]) -> Vec<f64> {
    let bins = pxy.len();
    let nfft = (bins - 1) * 2;
    let mut log_mag = vec![Complex::new(0.0, 0.0); nfft];
    for k in 0..bins {
        let mag = if pyy[k] > 1e-30 {
            (pxy[k].norm() / pyy[k]).max(1e-12)
        } else {
            1e-12
        };
        log_mag[k] = Complex::new(mag.ln(), 0.0);
        if k > 0 && k + 1 < bins {
            log_mag[nfft - k] = log_mag[k];
        }
    }
    let mut planner = FftPlanner::<f64>::new();
    let ifft = planner.plan_fft_inverse(nfft);
    let fft = planner.plan_fft_forward(nfft);
    ifft.process(&mut log_mag);
    let scale = 1.0 / nfft as f64;
    for value in &mut log_mag {
        *value *= scale;
    }
    // Causal cepstrum: minimum-phase reconstruction.
    for k in 1..nfft / 2 {
        log_mag[k] *= 2.0;
    }
    for k in (nfft / 2 + 1)..nfft {
        log_mag[k] = Complex::new(0.0, 0.0);
    }
    fft.process(&mut log_mag);
    (0..bins).map(|k| log_mag[k].im).collect()
}

fn report_duplicate_names(stems: &[(String, AudioBuffer)]) -> Vec<&str> {
    let mut names = Vec::new();
    for i in 0..stems.len() {
        for j in (i + 1)..stems.len() {
            if pair_corr(&stems[i].1, &stems[j].1) > DUPLICATE_CORR {
                names.push(stems[i].0.as_str());
                names.push(stems[j].0.as_str());
            }
        }
    }
    names
}

fn null_after_gain(mix_l: &[f64], mix_r: &[f64], sum_l: &[f64], sum_r: &[f64], gain: f64) -> f64 {
    let mut res_l = Vec::with_capacity(mix_l.len());
    let mut res_r = Vec::with_capacity(mix_r.len());
    for i in 0..mix_l.len() {
        res_l.push(mix_l[i] - gain * sum_l[i]);
        res_r.push(mix_r[i] - gain * sum_r[i]);
    }
    let mix_rms = stereo_rms(mix_l, mix_r);
    let res_rms = stereo_rms(&res_l, &res_r);
    if mix_rms > 1e-12 {
        20.0 * (res_rms / mix_rms).max(1e-20).log10()
    } else {
        0.0
    }
}

fn describe_causes(
    report: &mut StemIntegrityReport,
    anomalies: &[BandAnomaly],
    missing_side: bool,
    lag_at_limit: bool,
    large_offset: bool,
    high_corr: f64,
) {
    let overlap = report.stem_flags.iter().any(|flag| {
        flag.reason.starts_with("duplicate") || flag.reason.starts_with("parent")
    });
    let short_low = !overlap && range_shortfall(anomalies, 40.0, 160.0);
    let short_mid = !overlap && range_shortfall(anomalies, 200.0, 800.0);
    let short_presence = !overlap && range_shortfall(anomalies, 1000.0, 4000.0);
    let short_air = !overlap && range_shortfall(anomalies, 5000.0, 10_000.0);
    let polarity_noted = report
        .likely_causes
        .iter()
        .any(|cause| cause.contains("polarity") || cause.contains("Flipping"));
    let surplus = !polarity_noted && anomalies.iter().any(|row| {
        row.direction == "surplus"
            && row.delta_db > 4.0
            && row.band_hz > 40.0
            && row.band_hz < 12_500.0
    })         && !short_low
        && !short_mid
        && !short_presence
        && !short_air
        && !overlap;
    if lag_at_limit {
        report.likely_causes.push(
            "Alignment reached the ±200 ms search limit and the stem sum still does not match the mix. Check for a larger export offset or per-stem delay."
                .into(),
        );
    } else if large_offset {
        report.likely_causes.push(
            "A stronger alignment peak lies outside the ±200 ms search window. The reported lag is only the best match inside that window. Check for a larger export offset or per-stem delay."
                .into(),
        );
    }
    if high_corr < -0.5 && !lag_at_limit && !large_offset {
        report.likely_causes.push(
            "High-band correlation is inverted. Check stem polarity before boosting EQ.".into(),
        );
    }
    if report.residual_side_ratio >= 0.45 && missing_side {
        report.likely_causes.push(
            "Residual is Side-heavy. A missing FX, reverb, or delay return is likely.".into(),
        );
    } else if report.residual_side_ratio >= 0.45 && !missing_side {
        report.likely_causes.push(
            "Residual is Side-heavy, but the mix does not carry extra Side energy versus the stem sum. A mix-bus mono maker or uncorrelated stereo noise is more likely than a missing FX return."
                .into(),
        );
    }
    if short_low {
        report.likely_causes.push(
            "Shortfall around 40–100 Hz. A dry bass or kick bus may be missing from the stem set."
                .into(),
        );
    }
    if short_mid {
        report.likely_causes.push(
            "Shortfall around 200–800 Hz. A guitar, keys, or other mid bus may be missing from the stem set."
                .into(),
        );
    }
    if short_presence {
        report.likely_causes.push(
            "Shortfall around 1–4 kHz. A dry vocal, lead, or keys bus may be missing from the stem set."
                .into(),
        );
    } else if short_air {
        report.likely_causes.push(
            "Shortfall around 5–10 kHz. A dry vocal, lead, or cymbal bus may be missing from the stem set."
                .into(),
        );
    }
    if surplus {
        report.likely_causes.push(
            "Stem sum exceeds the mix in localized bands. A double-counted or unmuted extra track is likely."
                .into(),
        );
    }
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const N: usize = 48_000 * 4;

    fn tone(hz: f64, amp: f64, n: usize) -> Vec<f64> {
        (0..n)
            .map(|i| amp * (2.0 * std::f64::consts::PI * hz * i as f64 / RATE as f64).sin())
            .collect()
    }

    fn stereo(left: Vec<f64>, right: Vec<f64>) -> AudioBuffer {
        AudioBuffer {
            sample_rate: RATE,
            left,
            right,
        }
    }

    fn dual(mono: Vec<f64>) -> AudioBuffer {
        stereo(mono.clone(), mono)
    }

    fn add(a: &AudioBuffer, b: &AudioBuffer) -> AudioBuffer {
        let n = a.frames().min(b.frames());
        stereo(
            (0..n).map(|i| a.left[i] + b.left[i]).collect(),
            (0..n).map(|i| a.right[i] + b.right[i]).collect(),
        )
    }

    fn scale(buf: &AudioBuffer, g: f64) -> AudioBuffer {
        stereo(
            buf.left.iter().map(|s| s * g).collect(),
            buf.right.iter().map(|s| s * g).collect(),
        )
    }

    fn names(stems: Vec<(&str, AudioBuffer)>) -> Vec<(String, AudioBuffer)> {
        stems
            .into_iter()
            .map(|(name, buf)| (name.to_string(), buf))
            .collect()
    }

    #[test]
    fn exact_sum_passes_with_deep_null() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(2000.0, 0.15, N));
        let mix = add(&bass, &vocal);
        let report = analyze_stem_integrity(&mix, &names(vec![("Bass", bass), ("Vocals", vocal)]));
        assert_eq!(report.status, "pass", "{report:?}");
        assert!(
            report.null_residual_db < -40.0,
            "null {}",
            report.null_residual_db
        );
        assert_eq!(report.source, "local_pcm");
        assert_eq!(report.lag_samples, 0);
    }

    #[test]
    fn delayed_stems_report_1024_and_pass_after_align() {
        let bass = dual(tone(80.0, 0.2, N));
        let vocal = dual(tone(1500.0, 0.15, N));
        let mix = add(&bass, &vocal);
        let delay = 1024usize;
        let shift = |buf: &AudioBuffer| {
            let mut left = vec![0.0; N];
            let mut right = vec![0.0; N];
            left[delay..].copy_from_slice(&buf.left[..N - delay]);
            right[delay..].copy_from_slice(&buf.right[..N - delay]);
            stereo(left, right)
        };
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", shift(&bass)), ("Vocals", shift(&vocal))]),
        );
        assert_eq!(report.lag_samples, 1024, "{report:?}");
        assert!((report.lag_ms - 1000.0 * 1024.0 / 48_000.0).abs() < 1e-9);
        assert_eq!(report.status, "pass", "{report:?}");
        assert!(report.null_residual_db < -40.0, "{}", report.null_residual_db);
    }

    #[test]
    fn gain_offset_minus_3db_reports_plus_3_and_passes() {
        let bass = dual(tone(70.0, 0.2, N));
        let vocal = dual(tone(1800.0, 0.12, N));
        let mix = add(&bass, &vocal);
        let g = 10f64.powf(-3.0 / 20.0);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", scale(&bass, g)), ("Vocals", scale(&vocal, g))]),
        );
        assert!(
            (report.gain_offset_db - 3.0).abs() < 0.15,
            "gain {}",
            report.gain_offset_db
        );
        assert_eq!(report.status, "pass", "{report:?}");
        assert!(report.null_residual_db < -40.0);
    }

    #[test]
    fn brickwall_limited_mix_is_mix_bus_delta() {
        let mut bed = tone(220.0, 0.04, N);
        let mut hits = vec![0.0; N];
        let period = RATE as usize / 2;
        for start in (0..N).step_by(period) {
            for i in 0..480 {
                if start + i < N {
                    let env = 1.0 - i as f64 / 480.0;
                    hits[start + i] += 0.85 * env * (2.0 * std::f64::consts::PI * 90.0 * i as f64 / RATE as f64).sin();
                }
            }
        }
        for i in 0..N {
            bed[i] += hits[i];
        }
        let unlimited = dual(bed);
        let ceiling = 0.50;
        let limited = stereo(
            unlimited
                .left
                .iter()
                .map(|s| s.clamp(-ceiling, ceiling))
                .collect(),
            unlimited
                .right
                .iter()
                .map(|s| s.clamp(-ceiling, ceiling))
                .collect(),
        );
        let report = analyze_stem_integrity(&limited, &names(vec![("Bus", unlimited)]));
        assert_eq!(report.status, "mix_bus_delta", "{report:?}");
        assert_ne!(report.status, "warn_mismatch");
    }

    #[test]
    fn missing_bass_warns_with_low_band_shortfall() {
        let bass = dual(tone(60.0, 0.25, N));
        let vocal = dual(tone(2000.0, 0.12, N));
        let mix = add(&bass, &vocal);
        let report = analyze_stem_integrity(&mix, &names(vec![("Vocals", vocal)]));
        assert_eq!(report.status, "warn_mismatch", "{report:?}");
        assert!(
            report.missing_bands.iter().any(|band| {
                band.direction == "shortfall" && (40.0..=100.0).contains(&band.band_hz)
            }),
            "{:?}",
            report.missing_bands
        );
        assert!(
            report
                .likely_causes
                .iter()
                .any(|cause| cause.to_lowercase().contains("bass")
                    || cause.to_lowercase().contains("kick")
                    || cause.contains("40")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn missing_wide_reverb_raises_side_ratio() {
        let dry = dual(tone(440.0, 0.2, N));
        let mut left = vec![0.0; N];
        let mut right = vec![0.0; N];
        for i in 0..N {
            let t = i as f64 / RATE as f64;
            left[i] = 0.12 * (2.0 * std::f64::consts::PI * 700.0 * t).sin()
                * (0.5 + 0.5 * (2.0 * std::f64::consts::PI * 0.7 * t).sin());
            right[i] = 0.12 * (2.0 * std::f64::consts::PI * 930.0 * t).cos()
                * (0.5 + 0.5 * (2.0 * std::f64::consts::PI * 1.1 * t).sin());
        }
        let verb = stereo(left, right);
        let mix = add(&dry, &verb);
        let report = analyze_stem_integrity(&mix, &names(vec![("Dry", dry)]));
        assert_eq!(report.status, "warn_mismatch", "{report:?}");
        assert!(
            report.residual_side_ratio > 0.35,
            "side ratio {}",
            report.residual_side_ratio
        );
        assert!(
            report
                .likely_causes
                .iter()
                .any(|cause| cause.to_lowercase().contains("reverb")
                    || cause.to_lowercase().contains("fx")
                    || cause.to_lowercase().contains("side")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn duplicate_stems_are_flagged() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(2000.0, 0.15, N));
        let mix = add(&bass, &vocal);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![
                ("Bass", bass.clone()),
                ("Bass Copy", bass),
                ("Vocals", vocal),
            ]),
        );
        assert!(
            report
                .stem_flags
                .iter()
                .any(|flag| flag.reason.contains("duplicate")),
            "{:?}",
            report.stem_flags
        );
        assert_ne!(report.status, "pass");
    }

    #[test]
    fn muted_stem_is_flagged() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(2000.0, 0.15, N));
        let mix = add(&bass, &vocal);
        let muted = dual(vec![0.0; N]);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", bass), ("Vocals", vocal), ("Muted FX", muted)]),
        );
        assert!(
            report
                .stem_flags
                .iter()
                .any(|flag| flag.name == "Muted FX" && flag.reason.contains("muted")),
            "{:?}",
            report.stem_flags
        );
        assert_ne!(report.status, "pass");
    }

    #[test]
    fn sample_rate_or_duration_mismatch_is_error_format() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(2000.0, 0.15, N));
        let mix = add(&bass, &vocal);
        let mut wrong_rate = vocal.clone();
        wrong_rate.sample_rate = 44_100;
        let rate_report =
            analyze_stem_integrity(&mix, &names(vec![("Bass", bass.clone()), ("Vocals", wrong_rate)]));
        assert_eq!(rate_report.status, "error_format", "{rate_report:?}");

        let short = dual(tone(2000.0, 0.15, N - 2_000));
        let dur_report =
            analyze_stem_integrity(&mix, &names(vec![("Bass", bass), ("Vocals", short)]));
        assert_eq!(dur_report.status, "error_format", "{dur_report:?}");
    }

    fn highpass_12db(buf: &AudioBuffer, hz: f64) -> AudioBuffer {
        let rc = 1.0 / (2.0 * std::f64::consts::PI * hz);
        let dt = 1.0 / buf.sample_rate as f64;
        let alpha = rc / (rc + dt);
        let filter = |x: &[f64]| {
            let mut y = vec![0.0; x.len()];
            let mut prev_x = 0.0;
            let mut prev_y = 0.0;
            for i in 0..x.len() {
                let out = alpha * (prev_y + x[i] - prev_x);
                y[i] = out;
                prev_x = x[i];
                prev_y = out;
            }
            // Second pole for 12 dB/oct.
            let mut z = vec![0.0; x.len()];
            prev_x = 0.0;
            prev_y = 0.0;
            for i in 0..y.len() {
                let out = alpha * (prev_y + y[i] - prev_x);
                z[i] = out;
                prev_x = y[i];
                prev_y = out;
            }
            z
        };
        stereo(filter(&buf.left), filter(&buf.right))
    }

    fn fade_tail(buf: &AudioBuffer, fade_s: f64) -> AudioBuffer {
        let fade = ((fade_s * buf.sample_rate as f64) as usize).min(buf.frames());
        let start = buf.frames() - fade;
        let mut left = buf.left.clone();
        let mut right = buf.right.clone();
        for i in 0..fade {
            let g = 1.0 - (i as f64 / fade as f64);
            left[start + i] *= g;
            right[start + i] *= g;
        }
        stereo(left, right)
    }

    fn low_noise(seed: u64, amp: f64, n: usize) -> AudioBuffer {
        let raw = noise(seed, amp, n);
        highpass_free_lowpass(&raw)
    }

    fn highpass_free_lowpass(buf: &AudioBuffer) -> AudioBuffer {
        let rc = 1.0 / (2.0 * std::f64::consts::PI * 90.0);
        let dt = 1.0 / buf.sample_rate as f64;
        let alpha = dt / (rc + dt);
        let filter = |x: &[f64]| {
            let mut y = vec![0.0; x.len()];
            let mut prev = 0.0;
            for i in 0..x.len() {
                prev += alpha * (x[i] - prev);
                y[i] = prev;
            }
            y
        };
        stereo(filter(&buf.left), filter(&buf.right))
    }

    fn noise(seed: u64, amp: f64, n: usize) -> AudioBuffer {
        let mut state = seed | 1;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let u = ((state >> 33) as f64) / ((1u64 << 31) as f64) - 1.0;
            amp * u
        };
        stereo((0..n).map(|_| next()).collect(), (0..n).map(|_| next()).collect())
    }

    #[test]
    fn mix_bus_low_cut_limiter_and_fade_is_not_a_missing_stem() {
        let n = RATE as usize * 8;
        let bass = dual(tone(60.0, 0.22, n));
        let vocal = dual(tone(1800.0, 0.12, n));
        let keys = stereo(tone(440.0, 0.08, n), tone(554.0, 0.07, n));
        let mut drum_mono = tone(90.0, 0.08, n);
        let period = RATE as usize / 2;
        for start in (0..n).step_by(period) {
            for i in 0..480 {
                if start + i < n {
                    let env = 1.0 - i as f64 / 480.0;
                    drum_mono[start + i] += 0.55 * env * (2.0 * std::f64::consts::PI * 70.0 * i as f64 / RATE as f64).sin();
                }
            }
        }
        let drums = dual(drum_mono);
        let sum = add(&add(&bass, &vocal), &add(&keys, &drums));
        let driven = scale(&sum, 10f64.powf(4.9 / 20.0));
        let cut = highpass_12db(&driven, 26.4);
        let limited = stereo(
            cut.left.iter().map(|s| s.clamp(-0.45, 0.45)).collect(),
            cut.right.iter().map(|s| s.clamp(-0.45, 0.45)).collect(),
        );
        let mix = fade_tail(&limited, 1.5);
        let stems = names(vec![
            ("Bass", fade_tail(&bass, 1.5)),
            ("Vox", fade_tail(&vocal, 1.5)),
            ("Keys", fade_tail(&keys, 1.5)),
            ("Drums", fade_tail(&drums, 1.5)),
        ]);
        let report = analyze_stem_integrity(&mix, &stems);
        assert_ne!(report.status, "pass", "{report:?}");
        assert_eq!(report.status, "mix_bus_delta", "{report:?}");
        assert_eq!(report.status, "mix_bus_delta", "{report:?}");
        assert!(
            report.gain_offset_db > 1.5,
            "gain collapsed: {}",
            report.gain_offset_db
        );
        assert!(
            report
                .missing_bands
                .iter()
                .all(|band| band.window_start_s < 6.5),
            "fade-out crowded missing_bands: {:?}",
            report.missing_bands
        );
        assert!(
            !report
                .likely_causes
                .iter()
                .any(|cause| cause.contains("may be missing") || cause.contains("double-counted")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn delay_beyond_search_is_not_mix_bus_delta() {
        let n = RATE as usize * 6;
        let mix = noise(3, 0.1, n);
        let delay = (0.25 * RATE as f64) as usize;
        let mut left = vec![0.0; n];
        let mut right = vec![0.0; n];
        left[delay..].copy_from_slice(&mix.left[..n - delay]);
        right[delay..].copy_from_slice(&mix.right[..n - delay]);
        let report = analyze_stem_integrity(&mix, &names(vec![("Bus", stereo(left, right))]));
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
        assert_ne!(report.status, "pass", "{report:?}");
        assert!(
            report.likely_causes.iter().any(|cause| {
                cause.contains("outside the ±200 ms") || cause.contains("search limit")
            }),
            "{:?}",
            report.likely_causes
        );
        if report.lag_samples.abs() < ((0.200 * RATE as f64) as i64) {
            assert!(
                !report
                    .likely_causes
                    .iter()
                    .any(|cause| cause.contains("reached the ±200 ms search limit")),
                "{:?}",
                report.likely_causes
            );
        }
        assert!(
            !report
                .likely_causes
                .iter()
                .any(|cause| cause.to_lowercase().contains("polarity") || cause.contains("Flipping")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn parent_plus_child_is_not_mix_bus_delta() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(2000.0, 0.12, N));
        let drums = dual(tone(90.0, 0.16, N));
        let kick = dual(tone(90.0, 0.16, N));
        let mix = add(&add(&bass, &vocal), &drums);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![
                ("Bass", bass),
                ("Vox", vocal),
                ("Drums", drums),
                ("Kick", kick),
            ]),
        );
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
        assert_ne!(report.status, "pass", "{report:?}");
    }

    #[test]
    fn parent_sum_of_two_children_is_flagged() {
        let bass = noise(3, 0.08, N);
        let vocal = noise(5, 0.07, N);
        let keys = noise(7, 0.06, N);
        let parent = add(&bass, &vocal);
        let mix = add(&parent, &keys);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![
                ("Parent", parent),
                ("Bass", bass),
                ("Vox", vocal),
                ("Keys", keys),
            ]),
        );
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
        assert_ne!(report.status, "pass", "{report:?}");
        assert!(
            report
                .stem_flags
                .iter()
                .any(|flag| flag.reason.starts_with("parent"))
                || report
                    .likely_causes
                    .iter()
                    .any(|cause| cause.to_lowercase().contains("parent")),
            "{report:?}"
        );
        assert!(
            !report.likely_causes.iter().any(|cause| cause.contains("may be missing")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn parent_sum_of_three_children_is_flagged() {
        let bass = noise(3, 0.08, N);
        let vocal = noise(5, 0.07, N);
        let keys = noise(7, 0.06, N);
        let guitar = noise(9, 0.05, N);
        let parent = add(&add(&bass, &vocal), &keys);
        let mix = add(&parent, &guitar);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![
                ("Parent", parent),
                ("Bass", bass),
                ("Vox", vocal),
                ("Keys", keys),
                ("Guitar", guitar),
            ]),
        );
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
        assert_ne!(report.status, "pass", "{report:?}");
        assert!(
            report
                .stem_flags
                .iter()
                .any(|flag| flag.name == "Parent" && flag.reason.starts_with("parent")),
            "{report:?}"
        );
        assert!(
            !report
                .likely_causes
                .iter()
                .any(|cause| cause.contains("may be missing")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn twelve_stems_parent_search_finishes_quickly() {
        let n = RATE as usize;
        let mut stems = Vec::new();
        let mut mix = noise(1, 0.0, n);
        for index in 0..11 {
            let stem = noise(10 + index as u64, 0.04, n);
            mix = add(&mix, &stem);
            stems.push((format!("Stem{index}"), stem));
        }
        let parent = add(
            &stems[0].1,
            &add(&stems[1].1, &stems[2].1),
        );
        stems.push(("Parent".into(), parent));
        let started = std::time::Instant::now();
        let report = analyze_stem_integrity(&mix, &stems);
        let elapsed = started.elapsed();
        assert!(
            elapsed.as_secs_f64() < 8.0,
            "12-stem parent search took {elapsed:?}"
        );
        assert!(
            report
                .stem_flags
                .iter()
                .any(|flag| flag.name == "Parent" && flag.reason.starts_with("parent")),
            "{report:?}"
        );
    }

    #[test]
    fn forty_stems_parent_search_does_not_panic() {
        let n = RATE as usize / 2;
        let mut stems = Vec::new();
        let mut mix = noise(2, 0.0, n);
        for index in 0..40 {
            let stem = noise(100 + index as u64, 0.02, n);
            mix = add(&mix, &stem);
            stems.push((format!("Stem{index}"), stem));
        }
        let report = analyze_stem_integrity(&mix, &stems);
        assert_ne!(report.status, "error_format", "{report:?}");
    }

    #[test]
    fn missing_mid_stem_warns_between_160_hz_and_1_khz() {
        let bass = dual(tone(60.0, 0.16, N));
        let mid = dual(tone(420.0, 0.14, N));
        let vocal = dual(tone(2200.0, 0.10, N));
        let mix = add(&add(&bass, &mid), &vocal);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", bass), ("Vox", vocal)]),
        );
        assert_eq!(report.status, "warn_mismatch", "{report:?}");
        assert!(
            report.likely_causes.iter().any(|cause| cause.contains("200")
                || cause.contains("800")
                || cause.to_lowercase().contains("mid")
                || cause.to_lowercase().contains("guitar")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn uncorrelated_noise_is_not_labeled_missing_fx() {
        let bass = dual(tone(60.0, 0.2, N));
        let vocal = dual(tone(1800.0, 0.12, N));
        let mix = add(&add(&bass, &vocal), &noise(9, 0.03, N));
        let keys = add(&vocal, &noise(11, 0.03, N));
        let report = analyze_stem_integrity(&mix, &names(vec![("Bass", bass), ("Keys", keys)]));
        assert!(
            !report
                .likely_causes
                .iter()
                .any(|cause| cause.contains("A missing FX, reverb, or delay return is likely.")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn low_end_mono_maker_is_not_labeled_missing_fx() {
        let bass = stereo(tone(60.0, 0.20, N), tone(60.0, 0.08, N));
        let vocal = dual(tone(1800.0, 0.12, N));
        let mix_wide = add(&bass, &vocal);
        let mid: Vec<f64> = mix_wide
            .left
            .iter()
            .zip(mix_wide.right.iter())
            .map(|(l, r)| 0.5 * (l + r))
            .collect();
        let mix = dual(mid);
        let report = analyze_stem_integrity(&mix, &names(vec![("Bass", bass), ("Vox", vocal)]));
        assert!(
            !report
                .likely_causes
                .iter()
                .any(|cause| cause.contains("A missing FX, reverb, or delay return is likely.")),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn inverted_polarity_still_warns() {
        let bass = noise(21, 0.12, N);
        let vocal = dual(tone(1800.0, 0.12, N));
        let sum = add(&bass, &vocal);
        let mix = scale(&sum, -1.0);
        let report = analyze_stem_integrity(&mix, &names(vec![("Bass", bass), ("Vox", vocal)]));
        assert_eq!(report.status, "warn_mismatch", "{report:?}");
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
    }

    #[test]
    fn inverted_low_stem_under_mix_bus_low_cut_warns_with_polarity() {
        let n = RATE as usize * 6;
        let bass = low_noise(31, 0.22, n);
        let kick = low_noise(47, 0.12, n);
        let vocal = dual(tone(1800.0, 0.12, n));
        let sum = add(&add(&bass, &kick), &vocal);
        let mix = highpass_12db(&sum, 26.4);
        let inverted = scale(&bass, -1.0);
        let correct = analyze_stem_integrity(
            &mix,
            &names(vec![
                ("Bass", bass),
                ("Kick", kick.clone()),
                ("Vox", vocal.clone()),
            ]),
        );
        assert!(
            !correct
                .likely_causes
                .iter()
                .any(|cause| cause.to_lowercase().contains("polarity")
                    || cause.contains("Flipping")),
            "correct stems picked up a polarity cause: {:?}",
            correct.likely_causes
        );
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", inverted), ("Kick", kick), ("Vox", vocal)]),
        );
        assert_eq!(report.status, "warn_mismatch", "{report:?}");
        assert_ne!(report.status, "mix_bus_delta", "{report:?}");
        assert!(
            report.likely_causes.iter().any(|cause| {
                cause.to_lowercase().contains("polarity") || cause.contains("Flipping")
            }),
            "{:?}",
            report.likely_causes
        );
    }

    #[test]
    fn long_low_cut_mix_keeps_correct_stems_off_polarity() {
        let n = RATE as usize * 16;
        let bass = dual(tone(70.0, 0.16, n));
        let vocal = dual(tone(1400.0, 0.10, n));
        let air = noise(19, 0.03, n);
        let sum = add(&add(&bass, &vocal), &air);
        let mix = highpass_12db(&sum, 26.4);
        let report = analyze_stem_integrity(
            &mix,
            &names(vec![("Bass", bass), ("Vox", vocal), ("Air", air)]),
        );
        assert_ne!(report.status, "warn_mismatch", "{report:?}");
        assert!(
            !report.likely_causes.iter().any(|cause| {
                cause.to_lowercase().contains("polarity") || cause.contains("Flipping")
            }),
            "{:?}",
            report.likely_causes
        );
    }
}
