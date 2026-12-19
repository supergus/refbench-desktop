//! Mid/side time-domain measurements at the 48 kHz canonical rate.
//!
//! Linkwitz-Riley 4 and the sibilance bandpass are the SciPy Butterworth
//! SOS designs at 48 kHz, run zero-phase (`sosfiltfilt`) so a short edge
//! transient does not move the correlation or the 30 ms peak.

use crate::biquad::sosfiltfilt;
use crate::util::{db10, db20, mean_square, pearson};

/// 2nd-order Butterworth low-pass at 120 Hz, fs = 48 kHz.
/// Forward-backward this section is a 4th-order Linkwitz-Riley low-pass.
const LR_LP: [[f64; 6]; 1] = [[
    6.1006178758064257e-05,
    1.2201235751612851e-04,
    6.1006178758064257e-05,
    1.0,
    -1.9777864837767636,
    0.9780305084917958,
]];
const LR_ZI: [[f64; 2]; 1] = [[0.9999389938212093, -0.977969502313006]];

/// 4th-order Butterworth band-pass, 5–7 kHz, fs = 48 kHz.
const SIB_BP: [[f64; 6]; 4] = [
    [
        2.1313872697507875e-04,
        4.2627745395015749e-04,
        2.1313872697507875e-04,
        1.0,
        -1.1980899275344159,
        0.77366140242355175,
    ],
    [1.0, 2.0, 1.0, 1.0, -1.3402574168264507, 0.79369576925295648],
    [
        1.0,
        -2.0,
        1.0,
        1.0,
        -1.1694005386143573,
        0.89445758134387188,
    ],
    [
        1.0,
        -2.0,
        1.0,
        1.0,
        -1.5106608171039682,
        0.91648889788118326,
    ],
];
const SIB_ZI: [[f64; 2]; 4] = [
    [0.00126809330952313, -0.00093283332769682],
    [0.01158543538209686, -0.00888972661187615],
    [-0.01306666741859507, 0.01306666741859507],
    [0.0, 0.0],
];

#[derive(Clone, Debug)]
pub struct StereoTime {
    pub low_end_correlation: f64,
    pub full_band_correlation: f64,
    pub sustained_side_db: f64,
    pub side_max_30ms_db: f64,
    pub side_minus_mid_db: f64,
}

pub fn stereo_time(left: &[f64], right: &[f64], sample_rate: f64) -> StereoTime {
    let nan = StereoTime {
        low_end_correlation: f64::NAN,
        full_band_correlation: f64::NAN,
        sustained_side_db: f64::NAN,
        side_max_30ms_db: f64::NAN,
        side_minus_mid_db: f64::NAN,
    };
    if (sample_rate - 48_000.0).abs() > 0.1 || left.len() != right.len() || left.is_empty() {
        return nan;
    }
    let full = pearson(left, right);
    let low = match (
        sosfiltfilt(&LR_LP, &LR_ZI, left),
        sosfiltfilt(&LR_LP, &LR_ZI, right),
    ) {
        (Some(fl), Some(fr)) => pearson(&fl, &fr),
        _ => f64::NAN,
    };

    let scale = std::f64::consts::FRAC_1_SQRT_2;
    let mut mid = vec![0.0; left.len()];
    let mut side = vec![0.0; left.len()];
    for i in 0..left.len() {
        mid[i] = (left[i] + right[i]) * scale;
        side[i] = (left[i] - right[i]) * scale;
    }
    let (sustained_side_db, side_max_30ms_db, side_minus_mid_db) = match (
        sosfiltfilt(&SIB_BP, &SIB_ZI, &side),
        sosfiltfilt(&SIB_BP, &SIB_ZI, &mid),
    ) {
        (Some(fs), Some(fm)) => {
            let side_db = db10(mean_square(&fs));
            let mid_db = db10(mean_square(&fm));
            let win = (0.030 * sample_rate).round() as usize;
            let hop = (0.001 * sample_rate).round().max(1.0) as usize;
            let peak = sliding_rms_db_max(&fs, win.max(1), hop);
            let diff = if side_db.is_finite() && mid_db.is_finite() {
                side_db - mid_db
            } else {
                f64::NAN
            };
            (side_db, peak, diff)
        }
        _ => (f64::NAN, f64::NAN, f64::NAN),
    };

    StereoTime {
        low_end_correlation: low,
        full_band_correlation: full,
        sustained_side_db,
        side_max_30ms_db,
        side_minus_mid_db,
    }
}

fn sliding_rms_db_max(x: &[f64], win: usize, hop: usize) -> f64 {
    if win == 0 || x.len() < win {
        return f64::NAN;
    }
    let mut acc = vec![0.0; x.len() + 1];
    for (i, s) in x.iter().enumerate() {
        acc[i + 1] = acc[i] + s * s;
    }
    let mut best = 0.0f64;
    let mut start = 0usize;
    while start + win <= x.len() {
        let ms = (acc[start + win] - acc[start]) / win as f64;
        best = best.max(ms);
        start += hop;
    }
    db20(best.sqrt())
}

pub fn mid_side(left: &[f64], right: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let scale = std::f64::consts::FRAC_1_SQRT_2;
    let mut mid = vec![0.0; left.len()];
    let mut side = vec![0.0; left.len()];
    for i in 0..left.len() {
        mid[i] = (left[i] + right[i]) * scale;
        side[i] = (left[i] - right[i]) * scale;
    }
    (mid, side)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linkwitz_riley_matches_scipy_sosfiltfilt() {
        let sr = 48_000.0;
        let x: Vec<f64> = (0..256)
            .map(|i| (2.0 * std::f64::consts::PI * 80.0 * i as f64 / sr).sin())
            .collect();
        let y = sosfiltfilt(&LR_LP, &LR_ZI, &x).unwrap();
        let expect = [
            (0, 0.208036670384),
            (32, 0.363259082678),
            (64, 0.523660375864),
            (96, 0.666045407222),
            (128, 0.772898193623),
            (160, 0.837462383075),
            (192, 0.865089947531),
            (224, 0.870374102422),
        ];
        for (i, e) in expect {
            assert!((y[i] - e).abs() < 1e-8, "y[{i}]={} expected {e}", y[i]);
        }
    }

    #[test]
    fn mono_low_end_correlation_is_one() {
        let sr = 48_000.0;
        let n = 48_000;
        let left: Vec<f64> = (0..n)
            .map(|i| 0.2 * (2.0 * std::f64::consts::PI * 60.0 * i as f64 / sr).sin())
            .collect();
        let m = stereo_time(&left, &left, sr);
        assert!((m.full_band_correlation - 1.0).abs() < 1e-9);
        assert!(
            (m.low_end_correlation - 1.0).abs() < 1e-6,
            "{}",
            m.low_end_correlation
        );
    }
}
