//! Flat-topped sample-run detector for clipping and hard limiting.
//!
//! Measured on original-rate, ungained PCM, per channel, before any −14 LUFS
//! gain or 48 kHz resample. Those later stages would hide identical-sample
//! plateaus. The report is compact statistics only: counts, levels, and a
//! handful of worst-run timestamps. No PCM leaves this module.

use serde_json::{json, Value};

use crate::util::{db20, json_num};

/// Consecutive identical (or within 1 LSB) samples required to count as a run.
pub const MIN_RUN_SAMPLES: usize = 3;
/// Search this many dB below the file's global sample peak.
pub const SEARCH_WINDOW_DB: f64 = 6.0;
/// Ignore plateaus quieter than this, even if they sit near a quiet file peak.
pub const ABS_FLOOR_DBFS: f64 = -40.0;
/// Runs at least this long may leave the plateau slowly (low-frequency clips).
pub const LONG_RUN_SAMPLES: usize = 8;
/// Worst-run list length written into the vector.
pub const WORST_RUNS: usize = 5;
/// Distinct plateau levels kept in the compact summary.
pub const DISTINCT_LEVELS: usize = 8;

/// Source quantization used for the 1 LSB identity test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceQuant {
    /// Container or inferred bit depth. 16, 24, and 32 are the common cases.
    pub bits: u16,
    /// True for IEEE float PCM, including 32-bit float WAV/AIFF.
    pub float: bool,
}

impl SourceQuant {
    pub fn integer(bits: u16) -> Self {
        Self {
            bits: bits.max(1),
            float: false,
        }
    }

    pub fn float(bits: u16) -> Self {
        Self {
            bits: if bits == 0 { 32 } else { bits },
            float: true,
        }
    }

    /// One least-significant step in linear full-scale units.
    ///
    /// Integer `N`-bit PCM uses `2^(1-N)` (16-bit → 1/32768, 24-bit → 1/8388608).
    /// 32-bit float uses the float32 mantissa step at full scale, `2^-23`,
    /// which matches 24-bit integer resolution. 64-bit float uses `2^-52`.
    pub fn lsb(self) -> f64 {
        if self.float {
            if self.bits > 32 {
                2f64.powi(-52)
            } else {
                2f64.powi(-23)
            }
        } else {
            2f64.powi(1 - i32::from(self.bits))
        }
    }

    /// Short runs must leave the plateau by more than a quantization dwell.
    fn short_leave_lsb(self) -> f64 {
        if !self.float && self.bits <= 16 {
            4.0
        } else {
            3.0
        }
    }
}

/// Infer integer 16- or 24-bit grids from PCM; otherwise treat as 32-bit float.
pub fn infer_quant(left: &[f64], right: &[f64]) -> SourceQuant {
    if on_integer_grid(left, right, 32_768.0) {
        SourceQuant::integer(16)
    } else if on_integer_grid(left, right, 8_388_608.0) {
        SourceQuant::integer(24)
    } else {
        SourceQuant::float(32)
    }
}

fn on_integer_grid(left: &[f64], right: &[f64], scale: f64) -> bool {
    let mut seen = 0usize;
    let mut hits = 0usize;
    for sample in left.iter().chain(right.iter()).copied() {
        if sample == 0.0 || !sample.is_finite() {
            continue;
        }
        seen += 1;
        let scaled = sample * scale;
        if (scaled - scaled.round()).abs() <= 1e-6 {
            hits += 1;
        }
        if seen >= 4_096 {
            break;
        }
    }
    seen >= 8 && hits * 100 >= seen * 98
}

#[derive(Clone, Debug)]
struct Run {
    start: usize,
    length: usize,
    level_dbfs: f64,
    channel: &'static str,
}

/// Detect flat-topped runs and return the compact `loudness.flat_top` object.
///
/// `mono` is true when a one-channel source was duplicated to dual-mono.
/// Those files are scanned once so each plateau is not counted twice.
pub fn measure(
    left: &[f64],
    right: &[f64],
    sample_rate: u32,
    sample_peak: f64,
    quant: SourceQuant,
    mono: bool,
) -> Value {
    let duration_s = if sample_rate > 0 {
        left.len().max(right.len()) as f64 / f64::from(sample_rate)
    } else {
        0.0
    };
    let lsb = quant.lsb();
    let mut runs = Vec::new();
    if sample_peak > 0.0 && sample_rate > 0 {
        collect_channel(left, "L", sample_peak, lsb, quant, &mut runs);
        if !mono {
            collect_channel(right, "R", sample_peak, lsb, quant, &mut runs);
        }
    }
    report_json(&runs, sample_rate, duration_s)
}

fn collect_channel(
    samples: &[f64],
    channel: &'static str,
    sample_peak: f64,
    lsb: f64,
    quant: SourceQuant,
    out: &mut Vec<Run>,
) {
    let n = samples.len();
    if n < MIN_RUN_SAMPLES {
        return;
    }
    let search_floor = sample_peak * 10f64.powf(-SEARCH_WINDOW_DB / 20.0);
    let abs_floor = 10f64.powf(ABS_FLOOR_DBFS / 20.0);
    let level_floor = search_floor.max(abs_floor);
    let mut i = 0usize;
    while i < n {
        let start_sample = samples[i];
        if !start_sample.is_finite() || start_sample.abs() < level_floor {
            i += 1;
            continue;
        }
        // Grow the maximal window whose samples all sit within 1 LSB of each
        // other. Anchoring only on the first sample missed a plateau when the
        // preceding ramp sample was already within 1 LSB of that plateau.
        let mut min_s = start_sample;
        let mut max_s = start_sample;
        let mut peak = start_sample;
        let mut j = i + 1;
        while j < n && samples[j].is_finite() && samples[j].abs() + 1e-18 >= level_floor {
            let next_min = min_s.min(samples[j]);
            let next_max = max_s.max(samples[j]);
            if next_max - next_min > lsb + 1e-15 {
                break;
            }
            min_s = next_min;
            max_s = next_max;
            if samples[j].abs() > peak.abs() {
                peak = samples[j];
            }
            j += 1;
        }
        let length = j - i;
        if length >= MIN_RUN_SAMPLES
            && is_local_peak(samples, i, j, peak, lsb)
            && leaves_like_clip(samples, i, j, peak, lsb, quant, length)
        {
            out.push(Run {
                start: i,
                length,
                level_dbfs: db20(peak.abs()),
                channel,
            });
        }
        // The window is maximal, so the next sample starts a new candidate.
        // Accepted and rejected windows both advance to `j` without overlap.
        i = j.max(i + 1);
    }
}

fn is_local_peak(samples: &[f64], start: usize, end: usize, plateau: f64, lsb: f64) -> bool {
    let mag = plateau.abs();
    let left_ok = if start == 0 {
        true
    } else {
        let neighbor = samples[start - 1];
        neighbor.is_finite() && neighbor.abs() + lsb < mag && (neighbor - plateau).abs() > lsb
    };
    let right_ok = if end >= samples.len() {
        true
    } else {
        let neighbor = samples[end];
        neighbor.is_finite() && neighbor.abs() + lsb < mag && (neighbor - plateau).abs() > lsb
    };
    left_ok && right_ok
}

fn leaves_like_clip(
    samples: &[f64],
    start: usize,
    end: usize,
    plateau: f64,
    lsb: f64,
    quant: SourceQuant,
    length: usize,
) -> bool {
    if length >= LONG_RUN_SAMPLES {
        return true;
    }
    let left_step = if start == 0 {
        f64::INFINITY
    } else {
        (plateau - samples[start - 1]).abs()
    };
    let right_step = if end >= samples.len() {
        f64::INFINITY
    } else {
        (plateau - samples[end]).abs()
    };
    left_step.max(right_step) + 1e-18 >= quant.short_leave_lsb() * lsb
}

fn report_json(runs: &[Run], sample_rate: u32, duration_s: f64) -> Value {
    let count = runs.len() as u64;
    let minutes = if duration_s > 0.0 {
        duration_s / 60.0
    } else {
        f64::NAN
    };
    let per_minute = if minutes.is_finite() && minutes > 0.0 {
        count as f64 / minutes
    } else if count == 0 {
        0.0
    } else {
        f64::NAN
    };
    let longest = runs.iter().map(|run| run.length).max().unwrap_or(0);
    let longest_ms = if sample_rate > 0 {
        longest as f64 * 1000.0 / f64::from(sample_rate)
    } else {
        f64::NAN
    };
    json!({
        "run_count": count,
        "runs_per_minute": json_num(per_minute),
        "longest_run_samples": longest as u64,
        "longest_run_ms": json_num(longest_ms),
        "levels_dbfs": levels_json(runs),
        "worst_runs": worst_json(runs, sample_rate),
    })
}

fn levels_json(runs: &[Run]) -> Value {
    if runs.is_empty() {
        return json!({
            "min": null,
            "median": null,
            "max": null,
            "distinct": [],
        });
    }
    let mut levels: Vec<f64> = runs.iter().map(|run| run.level_dbfs).collect();
    levels.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let min = levels[0];
    let max = levels[levels.len() - 1];
    let median = percentile_sorted(&levels, 50.0);
    let distinct = most_common_levels(&levels);
    json!({
        "min": json_num(min),
        "median": json_num(median),
        "max": json_num(max),
        "distinct": distinct,
    })
}

/// Up to eight 0.1 dB levels, ranked by how many runs sit on that level.
/// Ties keep the hotter level first so a short list still shows the ceiling.
fn most_common_levels(levels: &[f64]) -> Vec<f64> {
    let mut counts: Vec<(f64, usize)> = Vec::new();
    for level in levels {
        let rounded = (level * 10.0).round() / 10.0;
        if let Some(entry) = counts
            .iter_mut()
            .find(|(seen, _)| (seen - rounded).abs() <= 1e-9)
        {
            entry.1 += 1;
        } else {
            counts.push((rounded, 1));
        }
    }
    counts.sort_by(|a, b| {
        b.1.cmp(&a.1).then_with(|| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    counts
        .into_iter()
        .take(DISTINCT_LEVELS)
        .map(|(level, _)| level)
        .collect()
}

fn percentile_sorted(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (pct / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let w = rank - lo as f64;
        sorted[lo] * (1.0 - w) + sorted[hi] * w
    }
}

fn worst_json(runs: &[Run], sample_rate: u32) -> Value {
    let mut ranked = runs.to_vec();
    ranked.sort_by(|a, b| {
        b.length
            .cmp(&a.length)
            .then_with(|| {
                b.level_dbfs
                    .partial_cmp(&a.level_dbfs)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.start.cmp(&b.start))
    });
    let items: Vec<Value> = ranked
        .into_iter()
        .take(WORST_RUNS)
        .map(|run| {
            let time_s = if sample_rate > 0 {
                run.start as f64 / f64::from(sample_rate)
            } else {
                f64::NAN
            };
            let length_ms = if sample_rate > 0 {
                run.length as f64 * 1000.0 / f64::from(sample_rate)
            } else {
                f64::NAN
            };
            json!({
                "time_s": json_num(time_s),
                "level_dbfs": json_num(run.level_dbfs),
                "length_samples": run.length as u64,
                "length_ms": json_num(length_ms),
                "channel": run.channel,
            })
        })
        .collect();
    Value::Array(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, hz: f64, amp: f64, rate: f64) -> Vec<f64> {
        (0..n)
            .map(|i| amp * (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin())
            .collect()
    }

    fn clip(samples: &mut [f64], ceiling: f64) {
        for sample in samples {
            *sample = sample.clamp(-ceiling, ceiling);
        }
    }

    #[test]
    fn detects_clipped_runs_at_the_global_peak() {
        let mut left = sine(48_000, 997.0, 1.2, 48_000.0);
        clip(&mut left, 0.89);
        let right = left.clone();
        let peak = 0.89;
        let report = measure(&left, &right, 48_000, peak, SourceQuant::float(32), false);
        assert!(report["run_count"].as_u64().unwrap() > 10);
        assert!(report["longest_run_samples"].as_u64().unwrap() >= 3);
        let level = report["levels_dbfs"]["max"].as_f64().unwrap();
        assert!((level - db20(0.89)).abs() < 0.05);
    }

    #[test]
    fn detects_clipped_runs_attenuated_one_db_below_a_later_peak() {
        let mut left = sine(48_000, 997.0, 1.2, 48_000.0);
        clip(&mut left, 0.89);
        let attenuated = 10f64.powf(-1.0 / 20.0);
        for sample in &mut left {
            *sample *= attenuated;
        }
        // A later unclipped spike sets a higher global peak, 1 dB above the flats.
        left[100] = 0.89;
        let right = vec![0.0; left.len()];
        let peak = 0.89;
        let report = measure(&left, &right, 48_000, peak, SourceQuant::float(32), false);
        assert!(
            report["run_count"].as_u64().unwrap() > 10,
            "attenuated clips should still be inside the 6 dB window: {report}"
        );
        let max_level = report["levels_dbfs"]["max"].as_f64().unwrap();
        assert!(max_level < db20(0.89) - 0.5);
    }

    #[test]
    fn silence_and_unclipped_sine_report_zero_runs() {
        let silence = vec![0.0; 48_000];
        let silent = measure(&silence, &silence, 48_000, 0.0, SourceQuant::integer(16), false);
        assert_eq!(silent["run_count"], 0);
        let tone = sine(48_000, 997.0, 0.5, 48_000.0);
        let clean = measure(&tone, &tone, 48_000, 0.5, SourceQuant::float(32), false);
        assert_eq!(clean["run_count"], 0);
    }

    #[test]
    fn sixteen_bit_low_frequency_quantization_is_not_a_clip() {
        let mut tone = sine(48_000, 30.0, 0.99, 48_000.0);
        let scale = 32_768.0;
        for sample in &mut tone {
            *sample = (*sample * scale).round() / scale;
        }
        let report = measure(&tone, &tone, 48_000, 0.99, SourceQuant::integer(16), false);
        assert_eq!(
            report["run_count"], 0,
            "16-bit 30 Hz quantization dwell should not count as clipping: {report}"
        );
    }

    #[test]
    fn mono_scan_counts_each_run_once() {
        let mut left = sine(48_000, 997.0, 1.2, 48_000.0);
        clip(&mut left, 0.89);
        let stereo = measure(&left, &left, 48_000, 0.89, SourceQuant::float(32), false);
        let mono = measure(&left, &left, 48_000, 0.89, SourceQuant::float(32), true);
        let stereo_count = stereo["run_count"].as_u64().unwrap();
        let mono_count = mono["run_count"].as_u64().unwrap();
        assert!(mono_count > 10);
        assert_eq!(stereo_count, mono_count * 2);
        assert!(mono["worst_runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["channel"] == "L"));
    }

    #[test]
    fn ramp_sample_within_one_lsb_does_not_hide_a_24_bit_plateau() {
        let lsb = SourceQuant::integer(24).lsb();
        let plateau = (0.89 / lsb).round() * lsb;
        let ramp = plateau - lsb;
        let mut left = vec![0.1; 64];
        left[10] = ramp;
        for sample in left.iter_mut().take(23).skip(11) {
            *sample = plateau;
        }
        left[23] = ramp;
        let right = vec![0.0; left.len()];
        let report = measure(&left, &right, 48_000, plateau, SourceQuant::integer(24), false);
        assert_eq!(
            report["run_count"], 1,
            "a ramp sample 1 LSB below the plateau must not skip the run: {report}"
        );
        assert!(report["longest_run_samples"].as_u64().unwrap() >= 3);
        let level = report["levels_dbfs"]["max"].as_f64().unwrap();
        assert!((level - db20(plateau)).abs() < 0.05);
    }

    #[test]
    fn distinct_levels_keep_the_most_common_plateaus() {
        let mut runs = Vec::new();
        for _ in 0..3 {
            runs.push(Run {
                start: 0,
                length: 4,
                level_dbfs: -6.0,
                channel: "L",
            });
        }
        for i in 0..9 {
            runs.push(Run {
                start: i,
                length: 4,
                level_dbfs: -1.0 - i as f64,
                channel: "L",
            });
        }
        let levels = levels_json(&runs);
        let distinct = levels["distinct"].as_array().unwrap();
        assert_eq!(distinct[0], -6.0);
        assert_eq!(distinct.len(), DISTINCT_LEVELS);
        assert!(
            distinct.iter().any(|value| value.as_f64() == Some(-6.0)),
            "the repeated -6 dBFS plateau should beat rarer lower levels: {levels}"
        );
    }
}
