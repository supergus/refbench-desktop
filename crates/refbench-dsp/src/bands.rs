//! Fractional-octave integration of a one-sided PSD.
//!
//! Band edges are `fc * 2^(±1/(2N))`. Bins are included when
//! `lo <= f < hi`, and the integral is the trapezoid of those bins —
//! the same partial-bin rule as `mix-analyzer`.

use crate::util::{db10, json_num};

pub const THIRD_OCTAVE_HZ: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

/// 120 exact base-2 centers, `k = −67..=52`, nominal 20 Hz–20 kHz.
pub fn twelfth_octave_hz() -> Vec<f64> {
    (-67i32..=52)
        .map(|k| 1000.0 * 2f64.powf(k as f64 / 12.0))
        .collect()
}

pub struct BandLevels {
    pub hz: Vec<f64>,
    pub linear: Vec<f64>,
    pub db: Vec<f64>,
}

pub fn integrate(
    freqs: &[f64],
    psd: &[f64],
    centers: &[f64],
    fraction: f64,
    sample_rate: f64,
) -> BandLevels {
    let nyquist = sample_rate / 2.0;
    let half = 0.5 / fraction;
    let mut linear = vec![f64::NAN; centers.len()];
    for (i, &fc) in centers.iter().enumerate() {
        let lo = fc * 2f64.powf(-half);
        let mut hi = fc * 2f64.powf(half);
        if lo >= nyquist {
            continue;
        }
        hi = hi.min(nyquist);
        if hi <= lo {
            continue;
        }
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for (k, &f) in freqs.iter().enumerate() {
            if f >= lo && f < hi {
                xs.push(f);
                ys.push(psd[k]);
            }
        }
        if ys.is_empty() {
            continue;
        }
        linear[i] = trapezoid(&ys, &xs);
    }
    let db = linear
        .iter()
        .map(|&e| {
            if e.is_finite() {
                10.0 * e.max(1e-20).log10()
            } else {
                f64::NAN
            }
        })
        .collect();
    BandLevels {
        hz: centers.to_vec(),
        linear,
        db,
    }
}

fn trapezoid(y: &[f64], x: &[f64]) -> f64 {
    if y.len() < 2 {
        return 0.0;
    }
    let mut acc = 0.0;
    for i in 0..y.len() - 1 {
        acc += (y[i] + y[i + 1]) * 0.5 * (x[i + 1] - x[i]);
    }
    acc
}

/// Ordinary least squares of dB versus log2(Hz). Slope is dB/octave.
pub fn log_slope(hz: &[f64], db: &[f64], fmin: f64, fmax: f64) -> f64 {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for (i, &f) in hz.iter().enumerate() {
        if f >= fmin && f <= fmax && db[i].is_finite() && f > 0.0 {
            xs.push(f.log2());
            ys.push(db[i]);
        }
    }
    if xs.len() < 2 {
        return f64::NAN;
    }
    let n = xs.len() as f64;
    let mx = xs.iter().sum::<f64>() / n;
    let my = ys.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..xs.len() {
        let dx = xs[i] - mx;
        num += dx * (ys[i] - my);
        den += dx * dx;
    }
    if den == 0.0 {
        f64::NAN
    } else {
        num / den
    }
}

pub const OCTAVE_KEYS: [&str; 6] = [
    "sub_20_60",
    "low_60_150",
    "low_mid_150_500",
    "mid_500_2000",
    "presence_2000_6000",
    "air_6000_20000",
];

pub fn octave_index(fc: f64) -> Option<usize> {
    if (20.0..60.0).contains(&fc) {
        Some(0)
    } else if (60.0..150.0).contains(&fc) {
        Some(1)
    } else if (150.0..500.0).contains(&fc) {
        Some(2)
    } else if (500.0..2000.0).contains(&fc) {
        Some(3)
    } else if (2000.0..6000.0).contains(&fc) {
        Some(4)
    } else if (6000.0..=20000.0).contains(&fc) {
        Some(5)
    } else {
        None
    }
}

/// Power-sum of 1/3-octave band energies into the six named ranges.
pub fn octave_summary_db(hz: &[f64], linear: &[f64]) -> [f64; 6] {
    let mut acc = [0.0; 6];
    let mut any = [false; 6];
    for (i, &f) in hz.iter().enumerate() {
        let e = linear.get(i).copied().unwrap_or(f64::NAN);
        if !e.is_finite() || e < 0.0 {
            continue;
        }
        if let Some(k) = octave_index(f) {
            acc[k] += e;
            any[k] = true;
        }
    }
    let mut out = [f64::NAN; 6];
    for k in 0..6 {
        if any[k] {
            out[k] = db10(acc[k]);
        }
    }
    out
}

pub fn octave_summary_json(summary: &[f64; 6]) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    for (k, key) in OCTAVE_KEYS.iter().enumerate() {
        obj.insert((*key).to_string(), json_num(summary[k]));
    }
    serde_json::Value::Object(obj)
}
