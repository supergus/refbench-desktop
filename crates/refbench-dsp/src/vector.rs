//! Typed `TrackVector` and the canonical JSON Schema derived from it.

use std::collections::BTreeMap;

use schemars::gen::SchemaGenerator;
use schemars::schema::{InstanceType, Schema, SchemaObject, SingleOrVec, SubschemaValidation};
use schemars::JsonSchema;
use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{DSP_VERSION, SCHEMA_VERSION};

/// Finite f64 as a JSON number, and every non-finite value as null.
#[derive(Clone, Copy, Debug)]
pub struct JsonF64(pub f64);

impl Serialize for JsonF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(number) = serde_json::Number::from_f64(self.0) {
            number.serialize(serializer)
        } else {
            serializer.serialize_none()
        }
    }
}

impl<'de> Deserialize<'de> for JsonF64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Option::<f64>::deserialize(deserializer)?;
        Ok(JsonF64(value.unwrap_or(f64::NAN)))
    }
}

impl Default for JsonF64 {
    fn default() -> Self {
        JsonF64(f64::NAN)
    }
}

impl JsonSchema for JsonF64 {
    fn schema_name() -> String {
        "NullableNumber".to_string()
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        nullable_number()
    }

    fn is_referenceable() -> bool {
        false
    }
}

fn nullable_number() -> Schema {
    Schema::Object(SchemaObject {
        instance_type: Some(SingleOrVec::Vec(vec![
            InstanceType::Number,
            InstanceType::Null,
        ])),
        ..Default::default()
    })
}

/// `fine` is absent on compact reports, JSON null when a fine report has no
/// spectrum, and an object otherwise.
#[derive(Clone, Debug)]
pub enum FineSlot {
    Omitted,
    Null,
    Present(FineReport),
}

impl FineSlot {
    pub fn is_omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }
}

impl Default for FineSlot {
    fn default() -> Self {
        Self::Omitted
    }
}

impl Serialize for FineSlot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Omitted | Self::Null => serializer.serialize_none(),
            Self::Present(report) => report.serialize(serializer),
        }
    }
}

fn deserialize_fine<'de, D: Deserializer<'de>>(deserializer: D) -> Result<FineSlot, D::Error> {
    match Option::<FineReport>::deserialize(deserializer)? {
        None => Ok(FineSlot::Null),
        Some(report) => Ok(FineSlot::Present(report)),
    }
}

impl JsonSchema for FineSlot {
    fn schema_name() -> String {
        "Fine".to_string()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let report = FineReport::json_schema(generator);
        Schema::Object(SchemaObject {
            subschemas: Some(Box::new(SubschemaValidation {
                any_of: Some(vec![
                    Schema::Object(SchemaObject {
                        instance_type: Some(SingleOrVec::Single(Box::new(InstanceType::Null))),
                        ..Default::default()
                    }),
                    report,
                ]),
                ..Default::default()
            })),
            ..Default::default()
        })
    }

    fn is_referenceable() -> bool {
        false
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Input {
    pub format: Option<String>,
    pub sample_rate_hz: u32,
    pub analysis_sample_rate_hz: u32,
    pub channels_in: usize,
    pub channels: usize,
    pub samples: usize,
    pub duration_s: f64,
    pub mono_promoted: bool,
    pub channels_truncated: bool,
    pub short_clip: bool,
    pub below_400ms: bool,
    pub below_3s: bool,
    pub digital_silence: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct PeakWindow {
    pub window_fraction: f64,
    pub lufs: JsonF64,
    pub crest_factor_db: JsonF64,
    pub plr_db: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Loudness {
    pub integrated_lufs: JsonF64,
    pub lra_lu: JsonF64,
    pub true_peak_dbtp: JsonF64,
    pub sample_peak_dbfs: JsonF64,
    pub plr_db: JsonF64,
    pub rms_dbfs: JsonF64,
    pub crest_factor_db: JsonF64,
    pub short_term_max_lufs: JsonF64,
    pub momentary_max_lufs: JsonF64,
    pub peak_window: PeakWindow,
    pub standard: String,
    /// Samples whose absolute value is within 0.01 dB of `sample_peak_dbfs`.
    #[serde(default)]
    pub near_ceiling_0_01db_count: Option<u64>,
    #[serde(default)]
    pub near_ceiling_0_01db_pct: JsonF64,
    #[serde(default)]
    pub near_ceiling_0_01db_per_minute: JsonF64,
    /// Samples whose absolute value is within 0.1 dB of `sample_peak_dbfs`.
    #[serde(default)]
    pub near_ceiling_0_1db_count: Option<u64>,
    #[serde(default)]
    pub near_ceiling_0_1db_pct: JsonF64,
    #[serde(default)]
    pub near_ceiling_0_1db_per_minute: JsonF64,
    /// `true_peak_dbtp - sample_peak_dbfs`. Positive values are inter-sample overshoot.
    #[serde(default)]
    pub isp_overshoot_db: JsonF64,
    /// Flat-topped sample runs. Optional on older stored vectors.
    #[serde(default)]
    pub flat_top: Option<FlatTop>,
    /// Typical non-silent body (verse) loudness outside the peak window.
    #[serde(default)]
    pub body_window: Option<BodyWindow>,
    /// Peak-window versus body-window contrast.
    #[serde(default)]
    pub section_contrast: Option<SectionContrast>,
    /// Peak-to-RMS crest in five analysis bands.
    #[serde(default)]
    pub band_crest_db: Option<BandCrestDb>,
    /// True peak of a local AAC-256 encode/decode round trip. Null unless opted in.
    #[serde(default)]
    pub aac_true_peak_dbtp: JsonF64,
    /// `aac_true_peak_dbtp - true_peak_dbtp`. Null unless the AAC check ran.
    #[serde(default)]
    pub aac_overshoot_db: JsonF64,
}

/// Clipped or hard-limited plateaus on the original-rate waveform.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct FlatTop {
    #[serde(default)]
    pub run_count: Option<u64>,
    #[serde(default)]
    pub runs_per_minute: JsonF64,
    #[serde(default)]
    pub longest_run_samples: Option<u64>,
    #[serde(default)]
    pub longest_run_ms: JsonF64,
    #[serde(default)]
    pub levels_dbfs: Option<FlatTopLevels>,
    #[serde(default)]
    pub worst_runs: Option<Vec<FlatTopRun>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct FlatTopLevels {
    #[serde(default)]
    pub min: JsonF64,
    #[serde(default)]
    pub median: JsonF64,
    #[serde(default)]
    pub max: JsonF64,
    /// Up to eight 0.1 dB plateau levels, ranked by how many runs sit there.
    #[serde(default)]
    pub distinct: Option<Vec<f64>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct FlatTopRun {
    #[serde(default)]
    pub time_s: JsonF64,
    #[serde(default)]
    pub level_dbfs: JsonF64,
    #[serde(default)]
    pub length_samples: Option<u64>,
    #[serde(default)]
    pub length_ms: JsonF64,
    /// `"L"` or `"R"`.
    #[serde(default)]
    pub channel: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct BodyWindow {
    #[serde(default)]
    pub lufs: JsonF64,
    #[serde(default)]
    pub selection: Option<String>,
    #[serde(default)]
    pub active_floor_lufs: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct SectionContrast {
    #[serde(default)]
    pub peak_vs_body_lufs: JsonF64,
    #[serde(default)]
    pub peak_vs_body_brightness_db: JsonF64,
    #[serde(default)]
    pub peak_vs_body_width: JsonF64,
    #[serde(default)]
    pub brightness_hz: Option<Vec<f64>>,
    #[serde(default)]
    pub width_metric: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct BandCrestDb {
    #[serde(default)]
    pub sub_low_20_120: JsonF64,
    #[serde(default)]
    pub low_mid_120_500: JsonF64,
    #[serde(default)]
    pub mid_500_2000: JsonF64,
    #[serde(default)]
    pub presence_2000_6000: JsonF64,
    #[serde(default)]
    pub air_6000_20000: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Normalization {
    pub target_lufs: f64,
    pub applied_gain_db: JsonF64,
    pub mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct OctaveSummaryDb {
    pub sub_20_60: JsonF64,
    pub low_60_150: JsonF64,
    pub low_mid_150_500: JsonF64,
    pub mid_500_2000: JsonF64,
    pub presence_2000_6000: JsonF64,
    pub air_6000_20000: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Spectrum {
    pub sample_rate_hz: u32,
    pub stft_frame: u64,
    pub hop: u64,
    pub window: String,
    pub short_clip: bool,
    pub gate_dbfs: JsonF64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stft_frames: Option<u64>,
    pub third_octave_hz: Vec<f64>,
    pub third_octave_db: Option<Vec<JsonF64>>,
    pub spectral_tilt_db_per_oct: JsonF64,
    pub spectral_tilt_fit_hz: Vec<f64>,
    pub sub_slope_db_per_oct: JsonF64,
    pub sub_slope_fit_hz: Vec<f64>,
    pub octave_summary_db: OctaveSummaryDb,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Per-band p95 of 3 s / 1.5 s window LTAS levels. Optional on older vectors.
    #[serde(default)]
    pub third_octave_p95_db: Option<Vec<JsonF64>>,
    /// Per-band maximum of 3 s / 1.5 s window LTAS levels.
    #[serde(default)]
    pub third_octave_max_db: Option<Vec<JsonF64>>,
    /// Band dB minus the mean of adjacent neighbors (one neighbor at the edges).
    #[serde(default)]
    pub third_octave_prominence_db: Option<Vec<JsonF64>>,
    #[serde(default)]
    pub band_window_s: Option<f64>,
    #[serde(default)]
    pub band_hop_s: Option<f64>,
    /// `p95 − p50` dB of 50 ms / 10 ms 12–20 kHz band energy.
    #[serde(default)]
    pub air_burstiness_12_20k_db: JsonF64,
    /// `p90 − p10` dB of 50 ms / 10 ms 40–200 Hz band energy.
    #[serde(default)]
    pub low_end_recovery_40_200_db: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Sibilance {
    pub sustained_side_db: JsonF64,
    pub side_max_30ms_db: JsonF64,
    pub side_minus_mid_db: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Stereo {
    pub encoding: String,
    pub mid_third_octave_db: Option<Vec<JsonF64>>,
    pub side_third_octave_db: Option<Vec<JsonF64>>,
    pub side_minus_mid_third_octave_db: Option<Vec<JsonF64>>,
    pub low_end_phase_correlation_lt_120hz: JsonF64,
    pub full_band_phase_correlation: JsonF64,
    pub sibilance_side_5_7k: Sibilance,
    /// Full-band `L_rms_db - R_rms_db`. Positive means left-heavy.
    #[serde(default)]
    pub lr_balance_db: JsonF64,
    /// Same L−R RMS difference inside each of the six octave groups.
    #[serde(default)]
    pub lr_balance_octave_db: Option<OctaveSummaryDb>,
    /// Per 1/3-octave `10*log10(E_M / (E_L + E_R))`. 0 dB is in-phase mono.
    #[serde(default)]
    pub mono_fold_loss_db: Option<Vec<JsonF64>>,
    /// Pearson L/R correlation in the six octave groups, clamped to `[-1, 1]`.
    #[serde(default)]
    pub phase_correlation_6band: Option<OctaveSummaryDb>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct PercentileReport {
    pub p10: JsonF64,
    pub p50: JsonF64,
    pub p90: JsonF64,
    pub max: JsonF64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct OctaveEnergy {
    pub sub_20_60: Option<PercentileReport>,
    pub low_60_150: Option<PercentileReport>,
    pub low_mid_150_500: Option<PercentileReport>,
    pub mid_500_2000: Option<PercentileReport>,
    pub presence_2000_6000: Option<PercentileReport>,
    pub air_6000_20000: Option<PercentileReport>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct FineReport {
    pub level_reference: String,
    pub twelfth_octave_hz: Vec<f64>,
    pub twelfth_octave_db: Vec<JsonF64>,
    pub time_window_s: f64,
    pub time_hop_s: f64,
    pub short_term_lufs: Option<PercentileReport>,
    pub crest_factor_db: Option<PercentileReport>,
    pub octave_energy_db: Option<OctaveEnergy>,
}

/// Acoustic statistics for one bounce or bus stem.
///
/// `dsp_modules` and `extensions` are omitted when empty, so a core v1.0
/// document stays byte-compatible with the Phase 1 shape.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct TrackVector {
    pub schema_version: String,
    pub dsp_version: String,
    pub detail: String,
    pub input: Input,
    pub loudness: Loudness,
    pub normalization: Normalization,
    pub spectrum: Spectrum,
    pub stereo: Stereo,
    pub notes: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "FineSlot::is_omitted",
        deserialize_with = "deserialize_fine"
    )]
    pub fine: FineSlot,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dsp_modules: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, Value>,
}

/// JSON Schema for [`TrackVector`], plus any [`crate::DspModule::schema_fragment`]s.
pub fn track_vector_schema(fragments: &BTreeMap<String, Value>) -> Value {
    let settings = schemars::gen::SchemaSettings::draft2019_09().with(|settings| {
        settings.inline_subschemas = true;
    });
    let generator = settings.into_generator();
    let root = generator.into_root_schema_for::<TrackVector>();
    let mut schema = serde_json::to_value(&root).unwrap_or_else(|_| json!({}));
    if let Some(object) = schema.as_object_mut() {
        object.insert(
            "$schema".to_string(),
            json!("https://json-schema.org/draft/2020-12/schema"),
        );
        object.insert(
            "$id".to_string(),
            json!("https://refbench.local/schemas/track-vector.schema.json"),
        );
        object.insert("title".to_string(), json!("TrackVector"));
        object.entry("$defs").or_insert_with(|| json!({}));
    }
    force_const(&mut schema, "/properties/schema_version", SCHEMA_VERSION);
    force_const(&mut schema, "/properties/dsp_version", DSP_VERSION);
    const OPTIONAL_FIELDS: &[&str] = &[
        "fine",
        "dsp_modules",
        "extensions",
        "stft_frames",
        "method",
        "near_ceiling_0_01db_count",
        "near_ceiling_0_01db_pct",
        "near_ceiling_0_01db_per_minute",
        "near_ceiling_0_1db_count",
        "near_ceiling_0_1db_pct",
        "near_ceiling_0_1db_per_minute",
        "isp_overshoot_db",
        "flat_top",
        "third_octave_p95_db",
        "third_octave_max_db",
        "third_octave_prominence_db",
        "band_window_s",
        "band_hop_s",
        "lr_balance_db",
        "lr_balance_octave_db",
        "body_window",
        "section_contrast",
        "band_crest_db",
        "air_burstiness_12_20k_db",
        "low_end_recovery_40_200_db",
        "mono_fold_loss_db",
        "phase_correlation_6band",
        "aac_true_peak_dbtp",
        "aac_overshoot_db",
        "selection",
        "active_floor_lufs",
        "brightness_hz",
        "width_metric",
        "peak_vs_body_lufs",
        "peak_vs_body_brightness_db",
        "peak_vs_body_width",
        "sub_low_20_120",
        "low_mid_120_500",
        "mid_500_2000",
        "presence_2000_6000",
        "air_6000_20000",
    ];
    strip_required(&mut schema, OPTIONAL_FIELDS);
    for pointer in [
        "/properties/loudness",
        "/properties/spectrum",
        "/properties/stereo",
        "/$defs/Loudness",
        "/$defs/Spectrum",
        "/$defs/Stereo",
        "/$defs/BodyWindow",
        "/$defs/SectionContrast",
        "/$defs/BandCrestDb",
        "/$defs/FlatTop",
        "/$defs/FlatTopLevels",
        "/$defs/FlatTopRun",
    ] {
        if let Some(node) = schema.pointer_mut(pointer) {
            strip_required(node, OPTIONAL_FIELDS);
        }
    }
    if let Some(extensions) = schema.pointer_mut("/properties/extensions") {
        *extensions = json!({
            "type": "object",
            "description": "Extension-module results keyed by DspModule::id. Unknown keys are ignored by the v1.0 core.",
            "additionalProperties": true
        });
    }
    if let Some(modules) = schema.pointer_mut("/properties/dsp_modules") {
        *modules = json!({
            "type": "object",
            "description": "Extension module id to the module's version string.",
            "additionalProperties": { "type": "string" }
        });
    }
    if !fragments.is_empty() {
        schema["x-refbench-module-schemas"] = json!(fragments);
    }
    schema
}

fn strip_required(schema: &mut Value, optional: &[&str]) {
    if let Some(required) = schema
        .pointer_mut("/required")
        .and_then(|v| v.as_array_mut())
    {
        required.retain(|item| item.as_str().map(|name| !optional.contains(&name)).unwrap_or(true));
    }
}

fn force_const(schema: &mut Value, pointer: &str, value: &str) {
    let Some(node) = schema.pointer_mut(pointer) else {
        return;
    };
    let Some(object) = node.as_object_mut() else {
        return;
    };
    object.insert("const".to_string(), json!(value));
    object.remove("type");
}
