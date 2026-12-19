//! Shared buffers for one analysis pass.
//!
//! Core v1.0 meters and any later [`crate::DspModule`] read these buffers
//! instead of decoding, resampling, or transforming the file again.

use crate::stft::StftPower;
use serde_json::Value;

/// Hann STFT of the loudness-matched 48 kHz buffers.
///
/// `nperseg` is 32,768 when the matched buffer is long enough, and the
/// v1.0 power-of-two step-down otherwise.
#[derive(Clone, Debug)]
pub struct CachedStft {
    pub nperseg: usize,
    pub hop: usize,
    pub left: StftPower,
    pub right: StftPower,
    pub mid: StftPower,
    pub side: StftPower,
}

/// PCM and spectra produced once per file.
///
/// `decoded_*` is the file resampled to 48 kHz at unity gain.
/// `matched_*` is the v1.0 analysis buffer: linear gain first, then the
/// polyphase resample to 48 kHz. Loudness and true peak stay on the
/// original-rate samples inside the frozen core; those samples are
/// `original_*`.
#[derive(Clone, Debug)]
pub struct AnalysisContext {
    pub sample_rate_hz: u32,
    pub original_left: Vec<f64>,
    pub original_right: Vec<f64>,
    pub decoded_left: Vec<f64>,
    pub decoded_right: Vec<f64>,
    pub matched_left: Vec<f64>,
    pub matched_right: Vec<f64>,
    pub k_weighted_left: Vec<f64>,
    pub k_weighted_right: Vec<f64>,
    pub stft: Option<CachedStft>,
    pub loudness_json: Value,
    pub spectrum_json: Value,
    pub stereo_json: Value,
}
