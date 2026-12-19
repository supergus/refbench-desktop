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
    let mix_mono = mono(mix);
    let sum_mono = mono(&sum);
    let max_lag = ((MAX_LAG_S * rate as f64).round() as i64).max(1);
    let (mut lag, mut peak) = fft_lag(&mix_mono, &sum_mono, rate, max_lag);
    if peak < 0.50 {
        if let Some((stem_lag, stem_peak)) = per_stem_lag(mix, stems, rate, max_lag) {
            if stem_peak > peak {
                lag = stem_lag;
                peak = stem_peak;
            }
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

    let gain = optimal_gain(&mix_l, &mix_r, &sum_l, &sum_r);
    report.gain_offset_db = if gain > 1e-12 {
        20.0 * gain.log10()
    } else {
        0.0
    };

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

    let anomalies = localize_bands(
        &mix_l,
        &mix_r,
        &scaled_l,
        &scaled_r,
        &res_l,
        &res_r,
        rate,
    );
    report.missing_bands = compact_anomalies(&anomalies);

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
        .any(|flag| flag.reason.starts_with("muted") || flag.reason.starts_with("duplicate"));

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

    let mix_bus = corr > MIX_BUS_CORR
        && (quiet_match || residual_on_peaks)
        && (report.plr_delta_db > 1.0
            || crest_delta > 1.0
            || limiter_like
            || residual_on_peaks
            || smooth_tilt)
        && report.residual_side_ratio < 0.45
        && !localized_shortfall_dominates(&anomalies);

    if mix_bus && !has_gate_flags {
        report.status = "mix_bus_delta".into();
        report.likely_causes.push(
            "Mix-bus processing (limiter, clipper, or bus compressor) is the likely residual: stems still correlate with the bounce, quiet sections match, and leftover energy sits on loud peaks or a smooth spectral tilt."
                .into(),
        );
        return report;
    }

    describe_causes(&mut report, &anomalies);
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
    }
    (best_lag, best)
}

fn per_stem_lag(
    mix: &AudioBuffer,
    stems: &[(String, AudioBuffer)],
    rate: u32,
    max_lag: i64,
) -> Option<(i64, f64)> {
    let mix_mono = mono(mix);
    let mut best: Option<(i64, f64)> = None;
    for (_, stem) in stems {
        let stem_mono = mono(stem);
        let (lag, peak) = fft_lag(&mix_mono, &stem_mono, rate, max_lag);
        if best.map(|(_, p)| peak > p).unwrap_or(true) {
            best = Some((lag, peak));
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
    res_l: &[f64],
    res_r: &[f64],
    rate: u32,
) -> Vec<BandAnomaly> {
    let n = mix_l.len();
    let win = ((WINDOW_S * rate as f64) as usize).max(rate as usize / 2);
    let hop = (win / 2).max(1);
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < n {
        let end = (start + win).min(n);
        if end - start < rate as usize / 4 {
            break;
        }
        let mix_m = window_mono(mix_l, mix_r, start, end);
        let sum_m = window_mono(sum_l, sum_r, start, end);
        let res_m = window_mono(res_l, res_r, start, end);
        let mix_e = third_octave_energy(&mix_m, rate);
        let sum_e = third_octave_energy(&sum_m, rate);
        let res_e = third_octave_energy(&res_m, rate);
        let t0 = start as f64 / rate as f64;
        let t1 = end as f64 / rate as f64;
        for (i, &hz) in THIRD_OCTAVE_HZ.iter().enumerate() {
            let em = mix_e[i].max(1e-20);
            let es = sum_e[i].max(1e-20);
            let er = res_e[i];
            let delta = 10.0 * (es / em).log10();
            let residual_share = er / em;
            if delta.abs() > BAND_DELTA_DB || residual_share > 0.25 {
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

fn describe_causes(report: &mut StemIntegrityReport, anomalies: &[BandAnomaly]) {
    let short_low = anomalies.iter().any(|row| {
        row.direction == "shortfall" && row.delta_db < -BAND_DELTA_DB && (40.0..=100.0).contains(&row.band_hz)
    });
    let short_presence = anomalies.iter().any(|row| {
        row.direction == "shortfall"
            && row.delta_db < -BAND_DELTA_DB
            && (1000.0..=4000.0).contains(&row.band_hz)
    });
    let surplus = anomalies
        .iter()
        .any(|row| row.direction == "surplus" && row.delta_db > BAND_DELTA_DB);
    if report.residual_side_ratio >= 0.45 {
        report.likely_causes.push(
            "Residual is Side-heavy. A missing FX, reverb, or delay return is likely.".into(),
        );
    }
    if short_low {
        report.likely_causes.push(
            "Shortfall around 40–100 Hz. A dry bass or kick bus may be missing from the stem set."
                .into(),
        );
    }
    if short_presence {
        report.likely_causes.push(
            "Shortfall around 1–4 kHz. A dry vocal, lead, or keys bus may be missing from the stem set."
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
}
