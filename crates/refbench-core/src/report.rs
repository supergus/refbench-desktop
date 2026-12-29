//! Human-readable mix writeup. Numbers come only from the local vector.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub struct Written {
    pub json_path: PathBuf,
    pub text_path: PathBuf,
}

pub fn write_reports(
    source: &Path,
    document: &Value,
    out_dir: Option<&Path>,
) -> Result<Written, String> {
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| format!("audio path has no file stem: {}", source.display()))?;
    let directory = match out_dir {
        Some(dir) => {
            fs::create_dir_all(dir).map_err(|err| err.to_string())?;
            dir.to_path_buf()
        }
        None => source
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
    };
    let json_path = directory.join(format!("{stem}.refbench.json"));
    let text_path = directory.join(format!("{stem}.refbench.txt"));
    let json = serde_json::to_string_pretty(document).map_err(|err| err.to_string())?;
    fs::write(&json_path, json + "\n").map_err(|err| err.to_string())?;
    fs::write(&text_path, writeup(source, document)).map_err(|err| err.to_string())?;
    Ok(Written {
        json_path,
        text_path,
    })
}

const GUIDANCE: &str = "\
This file is a human-readable summary of the headline acoustic measurements
for quick review. AI agents, DAW copilots, and automated tools should consume
the companion .refbench.json file instead, which contains the full structured
feature vector—including all 31 ISO 1/3-octave spectral and Mid/Side width
bands, peak-window dynamics, and normalization metadata—for deeper analysis
and reference corridor comparison.";

const GLOSSARY: &str = "\
Glossary
  iLUFS          Integrated Loudness Units Full Scale (ITU-R BS.1770-4): perceived
                 overall loudness of the whole track, K-weighted and gated.
  LRA            Loudness Range (EBU Tech 3342, in LU): macro-dynamic spread
                 between the quietest and loudest sections (10th to 95th percentile).
  True Peak      Maximum inter-sample peak level (in dBTP) measured via 4x
                 oversampling; values above 0.0 dBTP can clip D/A converters or codecs.
  PLR            Peak-to-Loudness Ratio (True Peak minus iLUFS, in dB): overall
                 headroom/punch margin; lower values indicate heavier limiting.
  Crest          Unweighted Crest Factor (sample peak minus RMS, in dB): short-term
                 transient punch relative to average signal energy.
  Spectral tilt  Overall tonal slope from 63 Hz to 16 kHz (in dB/octave, OLS fit);
                 more negative is warmer/darker, flatter is brighter.
  Sub slope      Low-end roll-off slope from 25 Hz to 50 Hz (in dB/octave); shows
                 how steeply the deepest sub-bass builds or rolls off.
  Octave summary Six broad frequency-band energy averages (in dB) after loudness-
                 matching the track to −14 LUFS for apples-to-apples tonal comparison.
  PCM            Pulse-Code Modulation: uncompressed raw audio samples decoded
                 temporarily in memory during measurement and never stored or uploaded.
";

pub fn writeup(source: &Path, document: &Value) -> String {
    let loud = &document["loudness"];
    let spectrum = &document["spectrum"];
    let stereo = &document["stereo"];
    let sibilance = &stereo["sibilance_side_5_7k"];
    let octave = &spectrum["octave_summary_db"];
    let mut text = String::new();
    text.push_str("REFBENCH ANALYSIS SUMMARY\n\n");
    text.push_str(&format!("file: {}\n", source.display()));
    text.push_str(&format!(
        "dsp_version: {}\n",
        document["dsp_version"].as_str().unwrap_or("n/a")
    ));
    text.push_str(&format!(
        "detail: {}\n",
        document["detail"].as_str().unwrap_or("n/a")
    ));
    text.push_str(&format!("analyzed: {}\n\n", analyzed_stamp()));
    text.push_str(GUIDANCE);
    text.push_str("\n\n");
    text.push_str("Loudness and dynamics\n");
    line(
        &mut text,
        "Integrated LUFS",
        num(loud, "integrated_lufs"),
        " LUFS",
    );
    line(&mut text, "LRA", num(loud, "lra_lu"), " LU");
    line(&mut text, "True peak", num(loud, "true_peak_dbtp"), " dBTP");
    if let Some(flat) = loud.get("flat_top") {
        if let Some(count) = flat.get("run_count").and_then(|value| value.as_u64()) {
            text.push_str(&format!("  {:<16} {count} runs\n", "Flat-top runs"));
        }
        if let Some(longest) = num(flat, "longest_run_ms") {
            line(&mut text, "Longest flat-top", Some(longest), " ms");
        }
    }
    if let Some(aac) = num(loud, "aac_true_peak_dbtp") {
        line(&mut text, "AAC-256 TP", Some(aac), " dBTP");
        if let Some(overshoot) = num(loud, "aac_overshoot_db") {
            line(&mut text, "AAC overshoot", Some(overshoot), " dB");
        }
    }
    line(&mut text, "PLR", num(loud, "plr_db"), " dB");
    line(&mut text, "Crest", num(loud, "crest_factor_db"), " dB");
    text.push('\n');
    text.push_str("Spectrum after −14 LUFS match\n");
    line(
        &mut text,
        "Spectral tilt",
        num(spectrum, "spectral_tilt_db_per_oct"),
        " dB/oct",
    );
    line(
        &mut text,
        "Sub slope",
        num(spectrum, "sub_slope_db_per_oct"),
        " dB/oct",
    );
    text.push('\n');
    text.push_str("Octave summary\n");
    for (label, key) in [
        ("20–60 Hz", "sub_20_60"),
        ("60–150 Hz", "low_60_150"),
        ("150–500 Hz", "low_mid_150_500"),
        ("500 Hz–2 kHz", "mid_500_2000"),
        ("2–6 kHz", "presence_2000_6000"),
        ("6–20 kHz", "air_6000_20000"),
    ] {
        text.push_str(&format!("  {label:<16} {}\n", fmt(octave[key].as_f64())));
    }
    text.push('\n');
    text.push_str("Stereo\n");
    text.push_str(&format!("  M/S width          {}\n", width_note(stereo)));
    let low = stereo["low_end_phase_correlation_lt_120hz"].as_f64();
    text.push_str(&format!("  Phase < 120 Hz     {}\n", phase_note(low)));
    if let Some(bands) = stereo.get("phase_correlation_6band") {
        text.push_str("  6-band phase\n");
        for (label, key) in [
            ("20–60 Hz", "sub_20_60"),
            ("60–150 Hz", "low_60_150"),
            ("150–500 Hz", "low_mid_150_500"),
            ("500 Hz–2 kHz", "mid_500_2000"),
            ("2–6 kHz", "presence_2000_6000"),
            ("6–20 kHz", "air_6000_20000"),
        ] {
            text.push_str(&format!(
                "    {label:<14} {}\n",
                phase_note(bands.get(key).and_then(|value| value.as_f64()))
            ));
        }
    }
    text.push('\n');
    text.push_str("Sibilance 5–7 kHz\n");
    text.push_str(&format!("  {}\n", sibilance_note(sibilance)));
    text.push_str("\nNotes\n  PCM was measured in memory and discarded.\n");
    if let Some(notes) = document["notes"].as_array() {
        for note in notes {
            if let Some(text_note) = note.as_str() {
                text.push_str(&format!("  {text_note}\n"));
            }
        }
    }
    if let Some(integrity) = document.get("stem_integrity") {
        text.push('\n');
        text.push_str(&stem_integrity_writeup(integrity));
        text.push('\n');
    }
    text.push_str("\n\n");
    text.push_str(GLOSSARY);
    text
}

fn stem_integrity_writeup(integrity: &Value) -> String {
    let mut text = String::from("Stem integrity\n");
    text.push_str(&format!(
        "  Status             {}\n",
        integrity["status"].as_str().unwrap_or("n/a")
    ));
    text.push_str(&format!(
        "  Source             {}\n",
        integrity["source"].as_str().unwrap_or("n/a")
    ));
    text.push_str(&format!(
        "  Lag                {} samples ({} ms)\n",
        integrity["lag_samples"].as_i64().unwrap_or(0),
        fmt(integrity["lag_ms"].as_f64())
    ));
    text.push_str(&format!(
        "  Gain offset        {} dB\n",
        fmt(integrity["gain_offset_db"].as_f64())
    ));
    text.push_str(&format!(
        "  Null residual      {} dB\n",
        fmt(integrity["null_residual_db"].as_f64())
    ));
    text.push_str(&format!(
        "  PLR delta          {} dB\n",
        fmt(integrity["plr_delta_db"].as_f64())
    ));
    text.push_str(&format!(
        "  Residual Side      {}\n",
        fmt(integrity["residual_side_ratio"].as_f64())
    ));
    if let Some(causes) = integrity["likely_causes"].as_array() {
        for cause in causes {
            if let Some(line) = cause.as_str() {
                text.push_str(&format!("  Cause              {line}\n"));
            }
        }
    }
    if let Some(flags) = integrity["stem_flags"].as_array() {
        for flag in flags {
            let name = flag["name"].as_str().unwrap_or("stem");
            let reason = flag["reason"].as_str().unwrap_or("");
            text.push_str(&format!("  Stem flag          {name}: {reason}\n"));
        }
    }
    text
}

fn analyzed_stamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

pub fn terminal_summary(source: &Path, document: &Value, written: &Written) -> String {
    let loud = &document["loudness"];
    format!(
        "{}\n  LUFS {}   LRA {} LU   True peak {} dBTP\n  wrote {}\n  wrote {}\n",
        source.display(),
        fmt(num(loud, "integrated_lufs")),
        fmt(num(loud, "lra_lu")),
        fmt(num(loud, "true_peak_dbtp")),
        written.json_path.display(),
        written.text_path.display()
    )
}

fn line(text: &mut String, label: &str, value: Option<f64>, unit: &str) {
    text.push_str(&format!("  {label:<16} {}{unit}\n", fmt(value)));
}

fn num(object: &Value, key: &str) -> Option<f64> {
    object.get(key).and_then(|value| value.as_f64())
}

fn fmt(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.2}"),
        None => "n/a".to_string(),
    }
}

fn width_note(stereo: &Value) -> String {
    let correlation = stereo["full_band_phase_correlation"].as_f64();
    let label = match correlation {
        Some(value) if value >= 0.9 => "narrow",
        Some(value) if value >= 0.4 => "moderate",
        Some(_) => "wide",
        None => "not measured",
    };
    format!("{label} (full-band correlation {})", fmt(correlation))
}

fn phase_note(correlation: Option<f64>) -> String {
    match correlation {
        Some(value) if value < 0.70 => {
            format!("{:.2}  below 0.70; mono low end may cancel", value)
        }
        Some(value) => format!("{value:.2}"),
        None => "n/a".to_string(),
    }
}

fn sibilance_note(sibilance: &Value) -> String {
    let side = num(sibilance, "sustained_side_db");
    let peak = num(sibilance, "side_max_30ms_db");
    let delta = num(sibilance, "side_minus_mid_db");
    let check = match delta {
        None => "not measured",
        Some(value) if value > 1.0 => "side-heavy; check sibilance",
        Some(_) => "side is at or below mid",
    };
    format!(
        "sustained {} dB, 30 ms max {} dB, side−mid {} dB ({check})",
        fmt(side),
        fmt(peak),
        fmt(delta)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_report_matches_the_approved_layout() {
        let document = json!({
            "dsp_version": "1.0.0",
            "detail": "compact",
            "loudness": {
                "integrated_lufs": -14.0,
                "lra_lu": 6.5,
                "true_peak_dbtp": -1.0,
                "plr_db": 13.0,
                "crest_factor_db": 12.0
            },
            "spectrum": {
                "spectral_tilt_db_per_oct": -3.2,
                "sub_slope_db_per_oct": 1.5,
                "octave_summary_db": {
                    "sub_20_60": -20.0,
                    "low_60_150": -18.0,
                    "low_mid_150_500": -16.0,
                    "mid_500_2000": -14.0,
                    "presence_2000_6000": -17.0,
                    "air_6000_20000": -22.0
                }
            },
            "stereo": {
                "full_band_phase_correlation": 0.8,
                "low_end_phase_correlation_lt_120hz": 0.95,
                "sibilance_side_5_7k": {
                    "sustained_side_db": -28.0,
                    "side_max_30ms_db": -20.0,
                    "side_minus_mid_db": -1.0
                }
            }
        });
        let text = writeup(Path::new("mixes/bounce.wav"), &document);

        assert!(text.starts_with("REFBENCH ANALYSIS SUMMARY\n\nfile: mixes/bounce.wav\n"));
        assert!(text.contains("file: mixes/bounce.wav\n"));
        assert!(text.contains("dsp_version: 1.0.0\n"));
        assert!(text.contains("\ndetail: compact\n"));
        assert!(!text.contains("dsp_version: 1.0.0    detail:"));
        let analyzed = text
            .lines()
            .find(|line| line.starts_with("analyzed: "))
            .expect("analyzed line");
        let stamp = analyzed.trim_start_matches("analyzed: ");
        assert!(
            is_local_stamp(stamp),
            "analyzed stamp {stamp:?} is not YYYY-MM-DD HH:MM:SS ±HH:MM"
        );
        assert!(text.contains(GUIDANCE));
        assert!(text.contains("Loudness and dynamics\n"));
        assert!(text.contains("Spectrum after −14 LUFS match\n"));
        assert!(text.contains("dB/oct\n\nOctave summary\n"));
        assert!(text.contains("Stereo\n"));
        assert!(text.contains("Phase < 120 Hz     0.95\n\nSibilance 5–7 kHz\n"));
        assert!(text.contains("Notes\n  PCM was measured in memory and discarded.\n\n\nGlossary\n"));
        for entry in [
            "iLUFS",
            "LRA",
            "True Peak",
            "PLR",
            "Crest",
            "Spectral tilt",
            "Sub slope",
            "Octave summary",
            "PCM",
        ] {
            let glossary = text.split_once("\n\n\nGlossary\n").expect("glossary").1;
            assert!(
                glossary.contains(&format!("  {entry}")),
                "glossary missing {entry}"
            );
        }
    }

    #[test]
    fn text_report_records_fine_detail_without_audio_fields() {
        let document = json!({
            "dsp_version": "1.0.0",
            "detail": "fine",
            "loudness": {
                "integrated_lufs": -14.0,
                "lra_lu": 6.5,
                "true_peak_dbtp": -1.0,
                "plr_db": 13.0,
                "crest_factor_db": 12.0
            },
            "spectrum": {
                "spectral_tilt_db_per_oct": -3.2,
                "sub_slope_db_per_oct": 1.5,
                "octave_summary_db": {
                    "sub_20_60": -20.0,
                    "low_60_150": -18.0,
                    "low_mid_150_500": -16.0,
                    "mid_500_2000": -14.0,
                    "presence_2000_6000": -17.0,
                    "air_6000_20000": -22.0
                }
            },
            "stereo": {
                "full_band_phase_correlation": 0.8,
                "low_end_phase_correlation_lt_120hz": 0.95,
                "sibilance_side_5_7k": {
                    "sustained_side_db": -28.0,
                    "side_max_30ms_db": -20.0,
                    "side_minus_mid_db": -1.0
                }
            },
            "fine": {
                "twelfth_octave_db": [-20.0, -19.5]
            }
        });
        let text = writeup(Path::new("mixes/bounce.wav"), &document);
        assert!(text.contains("\ndetail: fine\n"));
        assert!(!text.contains("pcm"));
        assert!(!text.contains("twelfth_octave_db"));
    }

    fn is_local_stamp(stamp: &str) -> bool {
        let bytes = stamp.as_bytes();
        if bytes.len() != "2026-12-18 19:32:05 +00:00".len() {
            return false;
        }
        let digits =
            |range: std::ops::Range<usize>| bytes[range].iter().all(|b| b.is_ascii_digit());
        digits(0..4)
            && bytes[4] == b'-'
            && digits(5..7)
            && bytes[7] == b'-'
            && digits(8..10)
            && bytes[10] == b' '
            && digits(11..13)
            && bytes[13] == b':'
            && digits(14..16)
            && bytes[16] == b':'
            && digits(17..19)
            && bytes[19] == b' '
            && (bytes[20] == b'+' || bytes[20] == b'-')
            && digits(21..23)
            && bytes[23] == b':'
            && digits(24..26)
    }
}
