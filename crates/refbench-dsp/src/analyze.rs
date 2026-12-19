//! Normative `dsp_version` 1.0.0 pipeline.
//!
//! Loudness and dynamics are measured on the input PCM. Spectral, mid/side,
//! and sibilance measurements run after a linear gain to −14 LUFS and a
//! polyphase resample to 48 kHz. PCM buffers are locals: they drop when this
//! function returns, and the JSON contains only statistics.

use std::path::Path;

use serde_json::{json, Value};

use crate::audio::decode_file;
use crate::bands::{
    integrate, log_slope, octave_summary_db, octave_summary_json, twelfth_octave_hz, OCTAVE_KEYS,
    THIRD_OCTAVE_HZ,
};
use crate::biquad::kweight;
use crate::context::{AnalysisContext, CachedStft};
use crate::error::DspError;
use crate::loudness::{self, power_mean_lufs};
use crate::resample::{resample_poly, resample_to_rate};
use crate::stereo::{self, mid_side};
use crate::stft::{self, gate_frames, mean_kept};
use crate::util::{
    db10, db20, finite_diff, floor_pow2, json_num, json_nums, max_abs, mean_square,
    percentile_linear, percentile_report, round_half_even,
};
use crate::{DSP_VERSION, SCHEMA_VERSION, TARGET_LUFS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Compact,
    Fine,
}

impl Detail {
    pub fn parse(value: &str) -> Result<Self, DspError> {
        match value {
            "compact" => Ok(Self::Compact),
            "fine" => Ok(Self::Fine),
            other => Err(DspError::BadDetail(other.to_string())),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Fine => "fine",
        }
    }
}

pub fn analyze_file(
    path: &Path,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<Value, DspError> {
    crate::pipeline::AnalysisPipeline::with_default_modules().analyze_file(
        path,
        detail,
        gain_override_db,
    )
}

pub(crate) fn prepare_file(
    path: &Path,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<(Value, AnalysisContext), DspError> {
    let decoded = decode_file(path)?;
    report(
        decoded.left,
        decoded.right,
        decoded.sample_rate,
        detail,
        gain_override_db,
        Source {
            format: Some(decoded.format),
            channels_in: decoded.channels_in,
            mono_promoted: decoded.mono_promoted,
            channels_truncated: decoded.channels_truncated,
        },
    )
}

pub fn analyze_interleaved(
    samples: &[f64],
    channels: usize,
    sample_rate: u32,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<Value, DspError> {
    crate::pipeline::AnalysisPipeline::with_default_modules().analyze_interleaved(
        samples,
        channels,
        sample_rate,
        detail,
        gain_override_db,
    )
}

pub(crate) fn prepare_interleaved(
    samples: &[f64],
    channels: usize,
    sample_rate: u32,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<(Value, AnalysisContext), DspError> {
    if channels == 0 {
        return Err(DspError::NoChannels);
    }
    if samples.len() % channels != 0 {
        return Err(DspError::ChannelMismatch);
    }
    let frames = samples.len() / channels;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let base = i * channels;
        let l = samples[base];
        let r = if channels == 1 { l } else { samples[base + 1] };
        left.push(l);
        right.push(r);
    }
    report(
        left,
        right,
        sample_rate,
        detail,
        gain_override_db,
        Source {
            format: None,
            channels_in: channels,
            mono_promoted: channels == 1,
            channels_truncated: channels > 2,
        },
    )
}

pub fn analyze_stereo(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<Value, DspError> {
    crate::pipeline::AnalysisPipeline::with_default_modules().analyze_stereo(
        left,
        right,
        sample_rate,
        detail,
        gain_override_db,
    )
}

pub(crate) fn prepare_stereo(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
    detail: Detail,
    gain_override_db: Option<f64>,
) -> Result<(Value, AnalysisContext), DspError> {
    if left.len() != right.len() {
        return Err(DspError::ChannelMismatch);
    }
    report(
        left.to_vec(),
        right.to_vec(),
        sample_rate,
        detail,
        gain_override_db,
        Source {
            format: None,
            channels_in: 2,
            mono_promoted: false,
            channels_truncated: false,
        },
    )
}

struct Source {
    format: Option<String>,
    channels_in: usize,
    mono_promoted: bool,
    channels_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NormMode {
    SelfMinus14,
    Override,
}

impl NormMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::SelfMinus14 => "self_minus14_lufs",
            Self::Override => "override",
        }
    }
}

fn report(
    left: Vec<f64>,
    right: Vec<f64>,
    sample_rate: u32,
    detail: Detail,
    gain_override_db: Option<f64>,
    source: Source,
) -> Result<(Value, AnalysisContext), DspError> {
    validate(&left, &right, sample_rate)?;
    let n = left.len();
    let rate = sample_rate as f64;
    let duration = n as f64 / rate;
    let digital_silence = left.iter().chain(right.iter()).all(|s| *s == 0.0);
    let below_400ms = duration < 0.400;
    let below_3s = duration < 3.0;

    let loud = loudness::measure(&left, &right, sample_rate);
    let sample_peak = max_abs(&left).max(max_abs(&right));
    let (true_peak, env) = true_peak_env(&left, &right)?;
    let rms_power = {
        let mut acc = 0.0;
        for s in left.iter().chain(right.iter()) {
            acc += s * s;
        }
        acc / (n * 2) as f64
    };
    let sample_peak_db = db20(sample_peak);
    let true_peak_db = db20(true_peak);
    let rms_db = db10(rms_power);
    let crest = finite_diff(sample_peak_db, rms_db);
    let plr = finite_diff(true_peak_db, loud.integrated_lufs);
    let (pw_lufs, pw_crest, pw_plr) = peak_window(&loud, &left, &right, &env);

    // Loudness above is the raw file. Spectral, mid/side, and sibilance use one
    // linear gain: the stem override when a mix bounce supplied it, otherwise
    // the gain that would put this file on −14 LUFS.
    let (mode, gain_db) = match gain_override_db {
        Some(gain) => {
            if !gain.is_finite() || gain.abs() > 120.0 {
                return Err(DspError::GainOverride(
                    "gain_override_db must be finite and within ±120 dB".into(),
                ));
            }
            (NormMode::Override, gain)
        }
        None => {
            let gain = if loud.integrated_lufs.is_finite() {
                TARGET_LUFS - loud.integrated_lufs
            } else {
                f64::NAN
            };
            (NormMode::SelfMinus14, gain)
        }
    };
    let (decoded_left, decoded_right) = if sample_rate == 48_000 {
        (left.clone(), right.clone())
    } else {
        (
            resample_to_rate(&left, sample_rate, 48_000)?,
            resample_to_rate(&right, sample_rate, 48_000)?,
        )
    };
    let original_left = left.clone();
    let original_right = right.clone();
    // Gain, then resample. That order is the v1.0 matched buffer.
    let (mut gl, mut gr, applied) = apply_gain(left, right, gain_db);
    if sample_rate != 48_000 {
        gl = resample_to_rate(&gl, sample_rate, 48_000)?;
        gr = resample_to_rate(&gr, sample_rate, 48_000)?;
    }
    let analysis_len = gl.len();
    let mut nperseg = 32_768usize;
    let short_clip = analysis_len < nperseg;
    if short_clip {
        nperseg = floor_pow2(analysis_len);
    }

    let mut notes = Vec::new();
    if source.mono_promoted {
        notes.push("Mono input was duplicated to dual-mono before measurement.".to_string());
    }
    if source.channels_truncated {
        notes.push("Only the first two channels were analyzed.".to_string());
    }
    if digital_silence {
        notes.push("Digital silence: loudness and spectrum are not reported.".to_string());
    } else if !loud.integrated_lufs.is_finite() {
        notes.push(
            "Integrated LUFS needs at least one 400 ms block above the meter floor.".to_string(),
        );
    }
    if !digital_silence && !loud.lra_lu.is_finite() {
        notes.push("LRA needs a 3 s block that survives the −70 LUFS absolute gate.".to_string());
    }
    if loud.short_term_lufs.is_empty() {
        notes.push("File is shorter than the 3 s short-term window.".to_string());
    }
    if loud.momentary_lufs.is_empty() {
        notes.push("File is shorter than the 400 ms momentary window.".to_string());
    }
    if applied && mode == NormMode::Override {
        notes.push(format!(
            "Spectral, mid/side, and sibilance measurements use {gain_db:.4} dB from gain_override_db so this stem stays on the mix bounce scale."
        ));
    } else if applied {
        notes.push(format!(
            "Spectral, mid/side, and sibilance measurements use {gain_db:.4} dB of linear gain toward {TARGET_LUFS} LUFS."
        ));
    } else if !digital_silence {
        notes.push(
            "Integrated LUFS was not finite, so later measurements stayed at unity gain."
                .to_string(),
        );
    }
    if sample_rate != 48_000 {
        notes.push("Spectral measurements were polyphase-resampled to 48000 Hz.".to_string());
    }
    if short_clip {
        notes.push(format!(
            "STFT frame stepped down to {nperseg} samples because the 48 kHz buffer is shorter than 32768."
        ));
    }

    let k_weighted_left = if gl.is_empty() {
        Vec::new()
    } else {
        kweight(&gl, 48_000.0)
    };
    let k_weighted_right = if gr.is_empty() {
        Vec::new()
    } else {
        kweight(&gr, 48_000.0)
    };
    let stft = if digital_silence || nperseg < 4 || gl.len() < nperseg {
        None
    } else {
        let (mid, side) = mid_side(&gl, &gr);
        Some(CachedStft {
            nperseg,
            hop: nperseg / 2,
            left: stft::stft_psd(&gl, 48_000.0, nperseg),
            right: stft::stft_psd(&gr, 48_000.0, nperseg),
            mid: stft::stft_psd(&mid, 48_000.0, nperseg),
            side: stft::stft_psd(&side, 48_000.0, nperseg),
        })
    };
    let spectrum = if let Some(cached) = stft.as_ref() {
        measure_spectrum(
            &gl,
            &gr,
            &k_weighted_left,
            &k_weighted_right,
            cached,
            short_clip,
            detail,
        )?
    } else {
        Spectrum::empty(nperseg, short_clip)
    };
    // Time-domain stereo uses the same normalized 48 kHz buffers.
    let timed = if digital_silence {
        stereo::StereoTime {
            low_end_correlation: f64::NAN,
            full_band_correlation: f64::NAN,
            sustained_side_db: f64::NAN,
            side_max_30ms_db: f64::NAN,
            side_minus_mid_db: f64::NAN,
        }
    } else {
        stereo::stereo_time(&gl, &gr, 48_000.0)
    };

    let mut value = json!({
        "schema_version": SCHEMA_VERSION,
        "dsp_version": DSP_VERSION,
        "detail": detail.as_str(),
        "input": {
            "format": source.format,
            "sample_rate_hz": sample_rate,
            "analysis_sample_rate_hz": 48_000,
            "channels_in": source.channels_in,
            "channels": 2,
            "samples": n,
            "duration_s": duration,
            "mono_promoted": source.mono_promoted,
            "channels_truncated": source.channels_truncated,
            "short_clip": short_clip,
            "below_400ms": below_400ms,
            "below_3s": below_3s,
            "digital_silence": digital_silence,
        },
        "loudness": {
            "integrated_lufs": json_num(loud.integrated_lufs),
            "lra_lu": json_num(loud.lra_lu),
            "true_peak_dbtp": json_num(true_peak_db),
            "sample_peak_dbfs": json_num(sample_peak_db),
            "plr_db": json_num(plr),
            "rms_dbfs": json_num(rms_db),
            "crest_factor_db": json_num(crest),
            "short_term_max_lufs": json_num(loud.short_term_max_lufs),
            "momentary_max_lufs": json_num(loud.momentary_max_lufs),
            "peak_window": {
                "window_fraction": 0.15,
                "lufs": json_num(pw_lufs),
                "crest_factor_db": json_num(pw_crest),
                "plr_db": json_num(pw_plr),
            },
            "standard": "ITU-R BS.1770-4 integrated loudness and EBU Tech 3342 LRA via the pyloudnorm K-weighting and gating used by the mix-analyzer reference. True peak is a 4x Kaiser polyphase oversample (scipy resample_poly), not the BS.1770-4 48 kHz true-peak FIR.",
        },
        "normalization": {
            "target_lufs": TARGET_LUFS,
            "applied_gain_db": json_num(if applied { gain_db } else { f64::NAN }),
            "mode": mode.as_str(),
        },
        "spectrum": spectrum.compact,
        "stereo": {
            "encoding": "M=(L+R)/sqrt(2); S=(L-R)/sqrt(2)",
            "mid_third_octave_db": spectrum.mid_db,
            "side_third_octave_db": spectrum.side_db,
            "side_minus_mid_third_octave_db": spectrum.side_minus_mid,
            "low_end_phase_correlation_lt_120hz": json_num(timed.low_end_correlation),
            "full_band_phase_correlation": json_num(timed.full_band_correlation),
            "sibilance_side_5_7k": {
                "sustained_side_db": json_num(timed.sustained_side_db),
                "side_max_30ms_db": json_num(timed.side_max_30ms_db),
                "side_minus_mid_db": json_num(timed.side_minus_mid_db),
            },
        },
        "notes": notes,
    });
    if detail == Detail::Fine {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("fine".to_string(), spectrum.fine);
        }
    }
    let context = AnalysisContext {
        sample_rate_hz: sample_rate,
        original_left,
        original_right,
        decoded_left,
        decoded_right,
        matched_left: gl,
        matched_right: gr,
        k_weighted_left,
        k_weighted_right,
        stft,
        loudness_json: value["loudness"].clone(),
        spectrum_json: value["spectrum"].clone(),
        stereo_json: value["stereo"].clone(),
    };
    Ok((value, context))
}

fn validate(left: &[f64], right: &[f64], sample_rate: u32) -> Result<(), DspError> {
    if !(1_000..=384_000).contains(&sample_rate) {
        return Err(DspError::InvalidSampleRate);
    }
    if left.is_empty() || right.is_empty() {
        return Err(DspError::Empty);
    }
    if left.len() != right.len() {
        return Err(DspError::ChannelMismatch);
    }
    if left.iter().any(|s| !s.is_finite()) || right.iter().any(|s| !s.is_finite()) {
        return Err(DspError::NonFinite);
    }
    Ok(())
}

fn apply_gain(mut left: Vec<f64>, mut right: Vec<f64>, gain_db: f64) -> (Vec<f64>, Vec<f64>, bool) {
    if !gain_db.is_finite() || gain_db.abs() > 120.0 {
        return (left, right, false);
    }
    let g = 10f64.powf(gain_db / 20.0);
    if !g.is_finite() || g <= 0.0 {
        return (left, right, false);
    }
    for s in &mut left {
        *s *= g;
    }
    for s in &mut right {
        *s *= g;
    }
    (left, right, true)
}

fn true_peak_env(left: &[f64], right: &[f64]) -> Result<(f64, Vec<f64>), DspError> {
    let yl = resample_poly(left, 4, 1)?;
    let yr = resample_poly(right, 4, 1)?;
    let n = yl.len().min(yr.len());
    let mut env = Vec::with_capacity(n);
    let mut peak = 0.0f64;
    for i in 0..n {
        let m = yl[i].abs().max(yr[i].abs());
        peak = peak.max(m);
        env.push(m);
    }
    Ok((peak, env))
}

fn peak_window(
    loud: &loudness::Loudness,
    left: &[f64],
    right: &[f64],
    env: &[f64],
) -> (f64, f64, f64) {
    let st = &loud.short_term_lufs;
    if st.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let thr = percentile_linear(st, 85.0);
    let selected: Vec<f64> = st
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v + 1e-9 >= thr)
        .collect();
    if selected.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let lufs = power_mean_lufs(&selected);
    let n = left.len();
    let mut cover = vec![0u8; n];
    for (i, v) in st.iter().enumerate() {
        if v.is_finite() && *v + 1e-9 >= thr {
            let s0 = i.saturating_mul(loud.short_term_hop);
            let s1 = (s0 + loud.short_term_win).min(n);
            if s0 < s1 {
                cover[s0..s1].fill(1);
            }
        }
    }
    let mut count = 0usize;
    let mut sq = 0.0f64;
    let mut sample_peak = 0.0f64;
    let mut true_peak = 0.0f64;
    for i in 0..n {
        if cover[i] == 0 {
            continue;
        }
        let l = left[i];
        let r = right[i];
        sq += l * l + r * r;
        count += 2;
        sample_peak = sample_peak.max(l.abs()).max(r.abs());
        let a = i.saturating_mul(4);
        let b = (a + 4).min(env.len());
        if a < env.len() {
            for e in &env[a..b] {
                true_peak = true_peak.max(*e);
            }
        }
    }
    let rms = if count > 0 { sq / count as f64 } else { 0.0 };
    let crest = finite_diff(db20(sample_peak), db10(rms));
    let plr = finite_diff(db20(true_peak), lufs);
    (lufs, crest, plr)
}

struct Spectrum {
    compact: Value,
    mid_db: Value,
    side_db: Value,
    side_minus_mid: Value,
    fine: Value,
}

impl Spectrum {
    fn empty(nperseg: usize, short_clip: bool) -> Self {
        let null_bands = Value::Null;
        Self {
            compact: json!({
                "sample_rate_hz": 48000,
                "stft_frame": nperseg,
                "hop": nperseg / 2,
                "window": "hann",
                "short_clip": short_clip,
                "gate_dbfs": null,
                "third_octave_hz": THIRD_OCTAVE_HZ.to_vec(),
                "third_octave_db": null_bands,
                "spectral_tilt_db_per_oct": null,
                "spectral_tilt_fit_hz": [63.0, 16000.0],
                "sub_slope_db_per_oct": null,
                "sub_slope_fit_hz": [25.0, 50.0],
                "octave_summary_db": octave_summary_json(&[f64::NAN; 6]),
            }),
            mid_db: Value::Null,
            side_db: Value::Null,
            side_minus_mid: Value::Null,
            fine: Value::Null,
        }
    }
}

fn measure_spectrum(
    left: &[f64],
    right: &[f64],
    kw_left: &[f64],
    kw_right: &[f64],
    cached: &CachedStft,
    short_clip: bool,
    detail: Detail,
) -> Result<Spectrum, DspError> {
    let nperseg = cached.nperseg;
    let st_l = &cached.left;
    let st_r = &cached.right;
    if st_l.n_frames == 0 || st_l.freqs.is_empty() {
        return Ok(Spectrum::empty(nperseg, short_clip));
    }
    let (keep, gate) = gate_frames(&st_l.frame_ms, &st_r.frame_ms);
    let n_freq = st_l.freqs.len();
    let n_frames = st_l.n_frames;
    let mean_l = mean_kept(&st_l.psd, n_freq, n_frames, &keep);
    let mean_r = mean_kept(&st_r.psd, n_freq, n_frames, &keep);
    let psd_avg: Vec<f64> = mean_l
        .iter()
        .zip(mean_r.iter())
        .map(|(l, r)| 0.5 * (l + r))
        .collect();

    let st_m = &cached.mid;
    let st_s = &cached.side;
    let psd_m = mean_kept(&st_m.psd, st_m.freqs.len(), st_m.n_frames, &keep);
    let psd_s = mean_kept(&st_s.psd, st_s.freqs.len(), st_s.n_frames, &keep);

    let lr = integrate(&st_l.freqs, &psd_avg, &THIRD_OCTAVE_HZ, 3.0, 48_000.0);
    let md = integrate(&st_m.freqs, &psd_m, &THIRD_OCTAVE_HZ, 3.0, 48_000.0);
    let sd = integrate(&st_s.freqs, &psd_s, &THIRD_OCTAVE_HZ, 3.0, 48_000.0);
    let smm: Vec<f64> = md
        .db
        .iter()
        .zip(sd.db.iter())
        .map(|(m, s)| {
            if m.is_finite() && s.is_finite() {
                s - m
            } else {
                f64::NAN
            }
        })
        .collect();
    let tilt = log_slope(&lr.hz, &lr.db, 63.0, 16_000.0);
    let sub = log_slope(&lr.hz, &lr.db, 25.0, 50.0);
    let oct = octave_summary_db(&lr.hz, &lr.linear);

    let fine = if detail == Detail::Fine {
        fine_block(left, right, kw_left, kw_right, &st_l.freqs, &psd_avg)
    } else {
        Value::Null
    };

    Ok(Spectrum {
        compact: json!({
            "sample_rate_hz": 48000,
            "stft_frame": nperseg,
            "hop": nperseg / 2,
            "window": "hann",
            "short_clip": short_clip,
            "gate_dbfs": json_num(gate),
            "stft_frames": n_frames,
            "third_octave_hz": json_nums(&lr.hz),
            "third_octave_db": json_nums(&lr.db),
            "spectral_tilt_db_per_oct": json_num(tilt),
            "spectral_tilt_fit_hz": [63.0, 16000.0],
            "sub_slope_db_per_oct": json_num(sub),
            "sub_slope_fit_hz": [25.0, 50.0],
            "octave_summary_db": octave_summary_json(&oct),
            "method": "Periodic Hann STFT, 50% hop, scipy-compatible PSD scaling with interior bins doubled, frame-RMS gated, L/R power average. After gain to -14 LUFS and polyphase resample to 48000 Hz.",
        }),
        mid_db: json_nums(&md.db),
        side_db: json_nums(&sd.db),
        side_minus_mid: json_nums(&smm),
        fine,
    })
}

fn fine_block(
    left: &[f64],
    right: &[f64],
    kw_left: &[f64],
    kw_right: &[f64],
    freqs: &[f64],
    psd_avg: &[f64],
) -> Value {
    let centers = twelfth_octave_hz();
    let twelfth = integrate(freqs, psd_avg, &centers, 12.0, 48_000.0);
    let time = time_bins(left, right, kw_left, kw_right);
    json!({
        "level_reference": "after -14 LUFS normalization and 48000 Hz resampling",
        "twelfth_octave_hz": json_nums(&twelfth.hz),
        "twelfth_octave_db": json_nums(&twelfth.db),
        "time_window_s": 3.0,
        "time_hop_s": 1.5,
        "short_term_lufs": time.short_term,
        "crest_factor_db": time.crest,
        "octave_energy_db": time.octaves,
    })
}

struct TimeBins {
    short_term: Value,
    crest: Value,
    octaves: Value,
}

fn time_bins(left: &[f64], right: &[f64], kw_l: &[f64], kw_r: &[f64]) -> TimeBins {
    let sr = 48_000.0;
    let win = round_half_even(3.0 * sr).max(1) as usize;
    let hop = round_half_even(1.5 * sr).max(1) as usize;
    if left.len() < win || right.len() < win || kw_l.len() < win || kw_r.len() < win {
        return TimeBins {
            short_term: Value::Null,
            crest: Value::Null,
            octaves: Value::Null,
        };
    }
    let mut st = Vec::new();
    let mut crest = Vec::new();
    let mut octaves = vec![Vec::new(); 6];
    let mut start = 0usize;
    while start + win <= left.len() {
        let l = &left[start..start + win];
        let r = &right[start..start + win];
        let wl = &kw_l[start..start + win];
        let wr = &kw_r[start..start + win];
        let ms = mean_square(wl) + mean_square(wr);
        st.push(-0.691 + 10.0 * ms.max(1e-20).log10());
        let sample_peak = max_abs(l).max(max_abs(r));
        let rms_power = 0.5 * (mean_square(l) + mean_square(r));
        crest.push(finite_diff(db20(sample_peak), db10(rms_power)));

        let mut nperseg = 32_768usize;
        if l.len() < nperseg {
            nperseg = floor_pow2(l.len());
        }
        if nperseg >= 4 {
            let sl = stft::stft_psd(l, sr, nperseg);
            let srch = stft::stft_psd(r, sr, nperseg);
            let (keep, _) = gate_frames(&sl.frame_ms, &srch.frame_ms);
            let ml = mean_kept(&sl.psd, sl.freqs.len(), sl.n_frames, &keep);
            let mr = mean_kept(&srch.psd, srch.freqs.len(), srch.n_frames, &keep);
            let avg: Vec<f64> = ml
                .iter()
                .zip(mr.iter())
                .map(|(a, b)| 0.5 * (a + b))
                .collect();
            let bands = integrate(&sl.freqs, &avg, &THIRD_OCTAVE_HZ, 3.0, sr);
            let summary = octave_summary_db(&bands.hz, &bands.linear);
            for k in 0..6 {
                octaves[k].push(summary[k]);
            }
        }
        start += hop;
    }
    let mut oct_map = serde_json::Map::new();
    for (k, key) in OCTAVE_KEYS.iter().enumerate() {
        oct_map.insert((*key).to_string(), percentile_report(&octaves[k]));
    }
    TimeBins {
        short_term: percentile_report(&st),
        crest: percentile_report(&crest),
        octaves: Value::Object(oct_map),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_short_and_mono_do_not_panic() {
        let silent = vec![0.0; 48_000];
        let doc = analyze_stereo(&silent, &silent, 48_000, Detail::Compact, None).unwrap();
        assert_eq!(doc["schema_version"], "1.0.0");
        assert_eq!(doc["dsp_version"], "1.0.0");
        assert!(doc["loudness"]["integrated_lufs"].is_null());
        assert!(doc["spectrum"]["third_octave_db"].is_null());
        assert!(doc["input"]["digital_silence"].as_bool().unwrap());

        let mut short = vec![0.0; 9_600];
        for (i, s) in short.iter_mut().enumerate() {
            *s = 0.1 * (i as f64 * 0.17).sin();
        }
        let doc = analyze_stereo(&short, &short, 48_000, Detail::Compact, None).unwrap();
        assert!(doc["loudness"]["integrated_lufs"].is_null());
        assert!(doc["input"]["below_400ms"].as_bool().unwrap());
        assert!(doc["input"]["short_clip"].as_bool().unwrap());
        assert!(doc["input"]["mono_promoted"].as_bool().unwrap() == false);

        let mono = vec![0.05; 48_000];
        let doc = analyze_interleaved(&mono, 1, 48_000, Detail::Compact, None).unwrap();
        assert!(doc["input"]["mono_promoted"].as_bool().unwrap());
        assert!(doc["loudness"]["integrated_lufs"].is_number());
    }

    #[test]
    fn one_second_has_integrated_but_not_lra() {
        let n = 48_000;
        let tone: Vec<f64> = (0..n)
            .map(|i| 0.1 * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / 48_000.0).sin())
            .collect();
        let doc = analyze_stereo(&tone, &tone, 48_000, Detail::Fine, None).unwrap();
        assert!(doc["loudness"]["integrated_lufs"].is_number());
        assert!(doc["loudness"]["lra_lu"].is_null());
        assert!(doc["loudness"]["momentary_max_lufs"].is_number());
        assert!(doc["loudness"]["short_term_max_lufs"].is_null());
        assert!(doc["fine"]["twelfth_octave_db"].as_array().unwrap().len() == 120);
        let text = doc.to_string();
        assert!(!text.contains("\"pcm\""));
    }

    #[test]
    fn repeated_calls_match() {
        let n = 16_384;
        let left: Vec<f64> = (0..n)
            .map(|i| 0.2 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin())
            .collect();
        let right: Vec<f64> = (0..n)
            .map(|i| 0.1 * (2.0 * std::f64::consts::PI * 880.0 * i as f64 / 48_000.0).sin())
            .collect();
        let a = analyze_stereo(&left, &right, 48_000, Detail::Compact, None).unwrap();
        let b = analyze_stereo(&left, &right, 48_000, Detail::Compact, None).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn gain_override_matches_summed_stem_energy() {
        let n = 48_000usize;
        let tone: Vec<f64> = (0..n)
            .map(|i| 0.15 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin())
            .collect();
        let summed: Vec<f64> = tone.iter().map(|s| s + s).collect();
        let plus_6 = 20.0 * 2.0f64.log10();
        let base = analyze_stereo(&tone, &tone, 48_000, Detail::Compact, Some(0.0)).unwrap();
        let doubled = analyze_stereo(&summed, &summed, 48_000, Detail::Compact, Some(0.0)).unwrap();
        let gained = analyze_stereo(&tone, &tone, 48_000, Detail::Compact, Some(plus_6)).unwrap();

        assert_eq!(base["normalization"]["mode"], "override");
        assert_eq!(gained["normalization"]["mode"], "override");
        assert!((base["normalization"]["applied_gain_db"].as_f64().unwrap() - 0.0).abs() < 1e-12);
        assert!(
            (gained["normalization"]["applied_gain_db"].as_f64().unwrap() - plus_6).abs() < 1e-12
        );
        // Loudness is measured before the spectral gain, so the override does not move it.
        let base_lufs = base["loudness"]["integrated_lufs"].as_f64().unwrap();
        let gained_lufs = gained["loudness"]["integrated_lufs"].as_f64().unwrap();
        assert!((base_lufs - gained_lufs).abs() < 1e-9);

        let base_db = band_db(&base);
        let doubled_db = band_db(&doubled);
        let gained_db = band_db(&gained);
        let mut peak_i = 0usize;
        for (i, level) in base_db.iter().enumerate() {
            if *level > base_db[peak_i] {
                peak_i = i;
            }
        }
        for (doubled_band, gained_band) in doubled_db.iter().zip(gained_db.iter()) {
            assert!(
                (doubled_band - gained_band).abs() < 1e-6,
                "summed stem {doubled_band} vs +6.02 dB override {gained_band}"
            );
        }
        // The tone's own band scales with the override. Quieter bands can move
        // by a different amount when the absolute −60 dBFS frame gate keeps an
        // extra window after the level rises.
        assert!((gained_db[peak_i] - base_db[peak_i] - plus_6).abs() < 1e-4);

        let auto = analyze_stereo(&tone, &tone, 48_000, Detail::Compact, None).unwrap();
        assert_eq!(auto["normalization"]["mode"], "self_minus14_lufs");
        let applied = auto["normalization"]["applied_gain_db"].as_f64().unwrap();
        let integrated = auto["loudness"]["integrated_lufs"].as_f64().unwrap();
        assert!((applied - (TARGET_LUFS - integrated)).abs() < 1e-9);
        assert!(analyze_stereo(&tone, &tone, 48_000, Detail::Compact, Some(f64::NAN)).is_err());
    }

    #[test]
    fn track_vector_round_trip_matches_the_core_document() {
        use crate::vector::TrackVector;

        let n = 48_000;
        let tone: Vec<f64> = (0..n)
            .map(|i| 0.1 * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / 48_000.0).sin())
            .collect();
        for detail in [Detail::Compact, Detail::Fine] {
            let doc = analyze_stereo(&tone, &tone, 48_000, detail, None).unwrap();
            let parsed: TrackVector = serde_json::from_value(doc.clone()).unwrap();
            let back = serde_json::to_value(&parsed).unwrap();
            assert_eq!(back, doc, "detail {}", detail.as_str());
        }
        let silent = vec![0.0; 4_800];
        let silence = analyze_stereo(&silent, &silent, 48_000, Detail::Fine, None).unwrap();
        let parsed: TrackVector = serde_json::from_value(silence.clone()).unwrap();
        let back = serde_json::to_value(&parsed).unwrap();
        assert_eq!(back, silence);
    }

    fn band_db(doc: &Value) -> Vec<f64> {
        doc["spectrum"]["third_octave_db"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().expect("band level"))
            .collect()
    }
}
