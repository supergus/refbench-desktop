//! Opt-in AAC-256 encode/decode true-peak check.
//!
//! The check is off unless the caller sets `aac_check`. PCM is encoded with a
//! local AAC encoder (`ffmpeg` at 256 kbps, or macOS `afconvert`) and decoded
//! immediately. Prefer in-memory pipes. When a tool needs a filesystem path,
//! the files live in a `tempfile` directory that is deleted before this
//! function returns. Audio is never retained and never uploaded.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;

use crate::resample::resample_poly;
use crate::util::db20;

/// Result of one AAC-256 round trip. Both values are NaN when the check did
/// not run or could not complete.
#[derive(Clone, Debug)]
pub struct AacTruePeak {
    pub aac_true_peak_dbtp: f64,
    pub aac_overshoot_db: f64,
    pub note: Option<String>,
}

impl AacTruePeak {
    pub fn skipped() -> Self {
        Self {
            aac_true_peak_dbtp: f64::NAN,
            aac_overshoot_db: f64::NAN,
            note: None,
        }
    }

    fn unavailable(reason: &str) -> Self {
        Self {
            aac_true_peak_dbtp: f64::NAN,
            aac_overshoot_db: f64::NAN,
            note: Some(reason.to_string()),
        }
    }
}

/// Measure AAC-256 true peak of original-rate stereo PCM.
///
/// `true_peak_dbtp` is the already-measured source true peak, used only to
/// form `aac_overshoot_db = aac_true_peak_dbtp - true_peak_dbtp`.
pub fn measure_aac_true_peak(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
    true_peak_dbtp: f64,
) -> AacTruePeak {
    if left.is_empty() || right.is_empty() || left.len() != right.len() {
        return AacTruePeak::unavailable(
            "AAC-256 true-peak check was requested, but the PCM buffer was empty.",
        );
    }
    match encode_decode(left, right, sample_rate) {
        Ok((decoded_l, decoded_r)) => {
            let peak = match true_peak_linear(&decoded_l, &decoded_r) {
                Ok(peak) => peak,
                Err(_) => {
                    return AacTruePeak::unavailable(
                        "AAC-256 true-peak check decoded audio, but the 4× true-peak oversample failed.",
                    );
                }
            };
            let aac_tp = db20(peak);
            let overshoot = if aac_tp.is_finite() && true_peak_dbtp.is_finite() {
                aac_tp - true_peak_dbtp
            } else {
                f64::NAN
            };
            AacTruePeak {
                aac_true_peak_dbtp: aac_tp,
                aac_overshoot_db: overshoot,
                note: None,
            }
        }
        Err(reason) => AacTruePeak::unavailable(&reason),
    }
}

fn encode_decode(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    if ffmpeg_aac_available() {
        match ffmpeg_pipe_roundtrip(left, right, sample_rate) {
            Ok(decoded) => return Ok(decoded),
            Err(_) => {
                // Fall through to a tempfile round trip if pipes fail.
                if let Ok(decoded) = ffmpeg_temp_roundtrip(left, right, sample_rate) {
                    return Ok(decoded);
                }
            }
        }
    }
    if afconvert_available() {
        return afconvert_temp_roundtrip(left, right, sample_rate);
    }
    Err(
        "AAC-256 true-peak check was requested, but no local AAC encoder (ffmpeg with aac, or macOS afconvert) was available. aac_true_peak_dbtp was left unset."
            .to_string(),
    )
}

fn ffmpeg_aac_available() -> bool {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            text.lines().any(|line| {
                let trimmed = line.trim_start();
                trimmed.contains(" aac ") || trimmed.ends_with(" aac") || trimmed.contains("aac ")
            }) && text.to_ascii_lowercase().contains("aac")
        }
        _ => false,
    }
}

fn afconvert_available() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    Command::new("afconvert")
        .arg("-h")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn ffmpeg_pipe_roundtrip(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let pcm = interleaved_f32le(left, right);
    let encoded = ffmpeg_pipe(
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "f32le",
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-f",
            "adts",
            "pipe:1",
        ],
        &pcm,
    )?;
    if encoded.is_empty() {
        return Err("ffmpeg AAC encode produced no bytes".into());
    }
    let decoded = ffmpeg_pipe(
        &[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "aac",
            "-i",
            "pipe:0",
            "-f",
            "f32le",
            "-ac",
            "2",
            "-ar",
            &sample_rate.to_string(),
            "pipe:1",
        ],
        &encoded,
    )?;
    split_f32le(&decoded)
}

fn ffmpeg_temp_roundtrip(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let wav = dir.path().join("bounce.wav");
    let aac = dir.path().join("bounce.m4a");
    write_wav_f32(&wav, left, right, sample_rate)?;
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
        ])
        .arg(&wav)
        .args(["-c:a", "aac", "-b:a", "256k"])
        .arg(&aac)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| err.to_string())?;
    if !status.success() {
        return Err("ffmpeg AAC-256 encode failed".into());
    }
    let decoded = crate::audio::decode_file(&aac).map_err(|err| err.to_string())?;
    // `dir` drops here and deletes the WAV and M4A.
    Ok((decoded.left, decoded.right))
}

fn afconvert_temp_roundtrip(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let wav = dir.path().join("bounce.wav");
    let aac = dir.path().join("bounce.m4a");
    write_wav_f32(&wav, left, right, sample_rate)?;
    let status = Command::new("afconvert")
        .args(["-f", "m4af", "-d", "aac", "-b", "256000"])
        .arg(&wav)
        .arg(&aac)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| err.to_string())?;
    if !status.success() {
        return Err("afconvert AAC-256 encode failed".into());
    }
    let decoded = crate::audio::decode_file(&aac).map_err(|err| err.to_string())?;
    Ok((decoded.left, decoded.right))
}

fn ffmpeg_pipe(args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg stdin was not piped".to_string())?;
    let payload = input.to_vec();
    let writer = thread::spawn(move || stdin.write_all(&payload));
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout was not piped".to_string())?;
    let mut output = Vec::new();
    stdout
        .read_to_end(&mut output)
        .map_err(|err| err.to_string())?;
    writer
        .join()
        .map_err(|_| "ffmpeg stdin writer panicked".to_string())?
        .map_err(|err| err.to_string())?;
    let status = child.wait().map_err(|err| err.to_string())?;
    if !status.success() {
        return Err("ffmpeg AAC pipe failed".into());
    }
    Ok(output)
}

fn interleaved_f32le(left: &[f64], right: &[f64]) -> Vec<u8> {
    let n = left.len().min(right.len());
    let mut out = Vec::with_capacity(n * 8);
    for i in 0..n {
        out.extend_from_slice(&(left[i] as f32).to_le_bytes());
        out.extend_from_slice(&(right[i] as f32).to_le_bytes());
    }
    out
}

fn split_f32le(bytes: &[u8]) -> Result<(Vec<f64>, Vec<f64>), String> {
    if bytes.len() < 8 || bytes.len() % 8 != 0 {
        return Err("decoded AAC PCM was empty or truncated".into());
    }
    let frames = bytes.len() / 8;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for chunk in bytes.chunks_exact(8) {
        let l = f32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let r = f32::from_le_bytes(chunk[4..8].try_into().unwrap());
        left.push(l as f64);
        right.push(r as f64);
    }
    Ok((left, right))
}

fn write_wav_f32(
    path: &std::path::Path,
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|err| err.to_string())?;
    let n = left.len().min(right.len());
    for i in 0..n {
        writer
            .write_sample(left[i] as f32)
            .map_err(|err| err.to_string())?;
        writer
            .write_sample(right[i] as f32)
            .map_err(|err| err.to_string())?;
    }
    writer.finalize().map_err(|err| err.to_string())?;
    Ok(())
}

fn true_peak_linear(left: &[f64], right: &[f64]) -> Result<f64, crate::error::DspError> {
    let yl = resample_poly(left, 4, 1)?;
    let yr = resample_poly(right, 4, 1)?;
    let n = yl.len().min(yr.len());
    let mut peak = 0.0f64;
    for i in 0..n {
        peak = peak.max(yl[i].abs()).max(yr[i].abs());
    }
    Ok(peak)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, amp: f64) -> Vec<f64> {
        (0..n)
            .map(|i| amp * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn skipped_check_is_nan() {
        let skipped = AacTruePeak::skipped();
        assert!(skipped.aac_true_peak_dbtp.is_nan());
        assert!(skipped.note.is_none());
    }

    #[test]
    fn ffmpeg_roundtrip_reports_finite_true_peak_when_encoder_exists() {
        if !ffmpeg_aac_available() {
            let left = tone(48_000, 0.5);
            let result = measure_aac_true_peak(&left, &left, 48_000, -6.0);
            assert!(result.aac_true_peak_dbtp.is_nan());
            assert!(result.note.as_deref().unwrap_or("").contains("no local AAC encoder"));
            return;
        }
        let left = tone(48_000, 0.5);
        let result = measure_aac_true_peak(&left, &left, 48_000, -6.0);
        assert!(
            result.aac_true_peak_dbtp.is_finite(),
            "AAC true peak should be finite when ffmpeg aac is available, note={:?}",
            result.note
        );
        assert!(result.note.is_none());
        assert!(result.aac_overshoot_db.is_finite());
    }
}
