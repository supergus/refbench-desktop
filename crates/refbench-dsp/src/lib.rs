//! Reference metrology DSP (`dsp_version` 1.0.0).
//!
//! The core is pure Rust and does not depend on Python or any audio driver.
//! A future plugin can call the same functions the Phase 1 bindings use.
//! Analysis owns its PCM buffers and returns only acoustic statistics:
//! nothing in the report can reconstruct the waveform.

#![forbid(unsafe_code)]

mod aac;
mod analyze;
mod audio;
mod clip_runs;
mod bands;
mod biquad;
mod context;
mod error;
mod loudness;
mod pipeline;
mod resample;
mod stem_integrity;
mod stereo;
mod stft;
mod tier2;
mod tier3;
mod util;
mod vector;

pub use analyze::{
    analyze_file, analyze_file_with_mask, analyze_file_with_options, analyze_interleaved,
    analyze_interleaved_with_mask, analyze_interleaved_with_options, analyze_stereo,
    analyze_stereo_with_mask, analyze_stereo_with_options, kept_frame_mask_file,
    kept_frame_mask_interleaved, kept_frame_mask_stereo, AnalyzeOptions, Detail,
};
pub use audio::{
    decode_file, is_supported_audio_extension, lossy_hint_for_path, probe_file, read_audio,
    AudioProbe, Decoded, LossyHint, LOSSY_FORMAT_WARNING,
};
pub use context::{AnalysisContext, CachedStft};
pub use error::DspError;
pub use pipeline::{
    track_vector_schema, AnalysisPipeline, DspModule, LoudnessModule, SpectrumModule, StereoModule,
    CORE_MODULE_IDS,
};
pub use stem_integrity::{
    analyze_stem_integrity, decode_buffer, AudioBuffer, MissingBand, StemFlag, StemIntegrityReport,
};
pub use stft::StftPower;
pub use vector::TrackVector;

pub const DSP_VERSION: &str = "1.0.0";
pub const SCHEMA_VERSION: &str = "1.0.0";
pub const TARGET_LUFS: f64 = -14.0;
