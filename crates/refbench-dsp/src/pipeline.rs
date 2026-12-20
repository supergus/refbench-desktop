//! Extensible analysis pipeline.
//!
//! `with_default_modules` runs the frozen v1.0 loudness, spectrum, and stereo
//! meters. `register_module` appends a module whose JSON lands in
//! `extensions` and whose version lands in `dsp_modules`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use crate::analyze::{self, AnalyzeOptions, Detail};
use crate::context::AnalysisContext;
use crate::error::DspError;
use crate::vector;
use crate::DSP_VERSION;

pub const CORE_MODULE_IDS: &[&str] = &["loudness", "spectrum", "stereo"];

pub trait DspModule: Send + Sync {
    fn id(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn schema_fragment(&self) -> Option<Value> {
        None
    }
    fn analyze(&self, ctx: &AnalysisContext) -> Result<Value, DspError>;
}

pub struct LoudnessModule;

impl DspModule for LoudnessModule {
    fn id(&self) -> &'static str {
        "loudness"
    }

    fn version(&self) -> &'static str {
        DSP_VERSION
    }

    fn analyze(&self, ctx: &AnalysisContext) -> Result<Value, DspError> {
        Ok(ctx.loudness_json.clone())
    }
}

pub struct SpectrumModule;

impl DspModule for SpectrumModule {
    fn id(&self) -> &'static str {
        "spectrum"
    }

    fn version(&self) -> &'static str {
        DSP_VERSION
    }

    fn analyze(&self, ctx: &AnalysisContext) -> Result<Value, DspError> {
        Ok(ctx.spectrum_json.clone())
    }
}

pub struct StereoModule;

impl DspModule for StereoModule {
    fn id(&self) -> &'static str {
        "stereo"
    }

    fn version(&self) -> &'static str {
        DSP_VERSION
    }

    fn analyze(&self, ctx: &AnalysisContext) -> Result<Value, DspError> {
        Ok(ctx.stereo_json.clone())
    }
}

pub struct AnalysisPipeline {
    modules: Vec<Box<dyn DspModule>>,
}

impl AnalysisPipeline {
    pub fn with_default_modules() -> Self {
        Self {
            modules: vec![
                Box::new(LoudnessModule),
                Box::new(SpectrumModule),
                Box::new(StereoModule),
            ],
        }
    }

    pub fn register_module(&mut self, module: Box<dyn DspModule>) {
        self.modules.push(module);
    }

    pub fn analyze_file(
        &self,
        path: &Path,
        detail: Detail,
        gain_override_db: Option<f64>,
    ) -> Result<Value, DspError> {
        self.analyze_file_with_mask(path, detail, gain_override_db, None)
    }

    pub fn analyze_file_with_mask(
        &self,
        path: &Path,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
    ) -> Result<Value, DspError> {
        self.analyze_file_with_options(
            path,
            detail,
            gain_override_db,
            kept_frame_mask,
            AnalyzeOptions::default(),
        )
    }

    pub fn analyze_file_with_options(
        &self,
        path: &Path,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
        options: AnalyzeOptions,
    ) -> Result<Value, DspError> {
        let (document, context) = analyze::prepare_file(
            path,
            detail,
            gain_override_db,
            kept_frame_mask,
            options,
        )?;
        self.finish(document, &context)
    }

    pub fn analyze_interleaved(
        &self,
        samples: &[f64],
        channels: usize,
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
    ) -> Result<Value, DspError> {
        self.analyze_interleaved_with_mask(
            samples,
            channels,
            sample_rate,
            detail,
            gain_override_db,
            None,
        )
    }

    pub fn analyze_interleaved_with_mask(
        &self,
        samples: &[f64],
        channels: usize,
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
    ) -> Result<Value, DspError> {
        self.analyze_interleaved_with_options(
            samples,
            channels,
            sample_rate,
            detail,
            gain_override_db,
            kept_frame_mask,
            AnalyzeOptions::default(),
        )
    }

    pub fn analyze_interleaved_with_options(
        &self,
        samples: &[f64],
        channels: usize,
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
        options: AnalyzeOptions,
    ) -> Result<Value, DspError> {
        let (document, context) = analyze::prepare_interleaved(
            samples,
            channels,
            sample_rate,
            detail,
            gain_override_db,
            kept_frame_mask,
            options,
        )?;
        self.finish(document, &context)
    }

    pub fn analyze_stereo(
        &self,
        left: &[f64],
        right: &[f64],
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
    ) -> Result<Value, DspError> {
        self.analyze_stereo_with_mask(left, right, sample_rate, detail, gain_override_db, None)
    }

    pub fn analyze_stereo_with_mask(
        &self,
        left: &[f64],
        right: &[f64],
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
    ) -> Result<Value, DspError> {
        self.analyze_stereo_with_options(
            left,
            right,
            sample_rate,
            detail,
            gain_override_db,
            kept_frame_mask,
            AnalyzeOptions::default(),
        )
    }

    pub fn analyze_stereo_with_options(
        &self,
        left: &[f64],
        right: &[f64],
        sample_rate: u32,
        detail: Detail,
        gain_override_db: Option<f64>,
        kept_frame_mask: Option<&[bool]>,
        options: AnalyzeOptions,
    ) -> Result<Value, DspError> {
        let (document, context) = analyze::prepare_stereo(
            left,
            right,
            sample_rate,
            detail,
            gain_override_db,
            kept_frame_mask,
            options,
        )?;
        self.finish(document, &context)
    }

    pub fn schema_fragments(&self) -> BTreeMap<String, Value> {
        let mut fragments = BTreeMap::new();
        for module in &self.modules {
            if let Some(fragment) = module.schema_fragment() {
                fragments.insert(module.id().to_string(), fragment);
            }
        }
        fragments
    }

    fn finish(&self, mut document: Value, context: &AnalysisContext) -> Result<Value, DspError> {
        let mut dsp_modules = BTreeMap::new();
        let mut extensions = BTreeMap::new();
        for module in &self.modules {
            let produced = module.analyze(context)?;
            if CORE_MODULE_IDS.contains(&module.id()) {
                if let Some(object) = document.as_object_mut() {
                    object.insert(module.id().to_string(), produced);
                }
            } else {
                dsp_modules.insert(module.id().to_string(), module.version().to_string());
                extensions.insert(module.id().to_string(), produced);
            }
        }
        if !extensions.is_empty() {
            if let Some(object) = document.as_object_mut() {
                object.insert("dsp_modules".to_string(), json!(dsp_modules));
                object.insert("extensions".to_string(), json!(extensions));
            }
        }
        Ok(document)
    }
}

pub fn track_vector_schema() -> Value {
    let pipeline = AnalysisPipeline::with_default_modules();
    vector::track_vector_schema(&pipeline.schema_fragments())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::TrackVector;

    struct MeanAbsModule;

    impl DspModule for MeanAbsModule {
        fn id(&self) -> &'static str {
            "mean_abs"
        }

        fn version(&self) -> &'static str {
            "0.1.0"
        }

        fn schema_fragment(&self) -> Option<Value> {
            Some(json!({
                "type": "object",
                "properties": {
                    "mean_abs": { "type": "number" },
                    "stft_frames": { "type": "integer" },
                    "decoded_samples": { "type": "integer" }
                }
            }))
        }

        fn analyze(&self, ctx: &AnalysisContext) -> Result<Value, DspError> {
            let frames = ctx.matched_left.len().max(1) as f64;
            let sum = ctx
                .matched_left
                .iter()
                .chain(ctx.matched_right.iter())
                .map(|sample| sample.abs())
                .sum::<f64>();
            Ok(json!({
                "mean_abs": sum / (2.0 * frames),
                "stft_frames": ctx.stft.as_ref().map(|stft| stft.left.n_frames).unwrap_or(0),
                "decoded_samples": ctx.decoded_left.len(),
                "k_weighted_samples": ctx.k_weighted_left.len(),
                "sample_rate_hz": ctx.sample_rate_hz,
            }))
        }
    }

    #[test]
    fn custom_module_reads_context_and_fills_extensions() {
        let mut pipeline = AnalysisPipeline::with_default_modules();
        pipeline.register_module(Box::new(MeanAbsModule));
        let n = 48_000usize;
        let tone: Vec<f64> = (0..n)
            .map(|i| 0.12 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin())
            .collect();
        let doc = pipeline
            .analyze_stereo(&tone, &tone, 48_000, Detail::Compact, None)
            .unwrap();
        assert_eq!(doc["dsp_version"], DSP_VERSION);
        assert_eq!(doc["dsp_modules"]["mean_abs"], "0.1.0");
        assert!(doc["extensions"]["mean_abs"]["mean_abs"].as_f64().unwrap() > 0.0);
        assert!(
            doc["extensions"]["mean_abs"]["stft_frames"]
                .as_u64()
                .unwrap()
                >= 1
        );
        assert_eq!(
            doc["extensions"]["mean_abs"]["decoded_samples"]
                .as_u64()
                .unwrap(),
            n as u64
        );
        assert_eq!(
            doc["extensions"]["mean_abs"]["k_weighted_samples"]
                .as_u64()
                .unwrap(),
            n as u64
        );
        assert!(doc["loudness"]["integrated_lufs"].is_number());
        assert!(doc.get("dsp_modules").is_some());

        let bare = AnalysisPipeline::with_default_modules()
            .analyze_stereo(&tone, &tone, 48_000, Detail::Compact, None)
            .unwrap();
        assert!(bare.get("extensions").is_none());
        assert!(bare.get("dsp_modules").is_none());
        assert_eq!(bare["loudness"], doc["loudness"]);
        assert_eq!(bare["spectrum"], doc["spectrum"]);

        let parsed: TrackVector = serde_json::from_value(doc).unwrap();
        assert_eq!(
            parsed.dsp_modules.get("mean_abs").map(String::as_str),
            Some("0.1.0")
        );
        assert!(parsed.extensions.contains_key("mean_abs"));
        let fragment = pipeline.schema_fragments();
        assert!(fragment["mean_abs"]["properties"]["mean_abs"].is_object());
    }
}
