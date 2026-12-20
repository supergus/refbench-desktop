//! Tier 2 compact meters: mono fold-down, verse/chorus contrast, band crest,
//! 12–20 kHz burstiness, and 40–200 Hz low-end modulation.
//!
//! All outputs are statistics. Filters run on the matched 48 kHz buffer and
//! the PCM is dropped with the rest of the analysis locals.

use serde_json::{json, Value};

use crate::biquad::sosfiltfilt;
use crate::loudness::{self, power_mean_lufs};
use crate::stereo::mid_side;
use crate::util::{
    db10, db20, finite_diff, json_num, json_nums, max_abs, mean_square, percentile_linear,
    round_half_even,
};

const ANALYSIS_HZ: f64 = 48_000.0;
const SHORT_FRAME_S: f64 = 0.050;
const SHORT_HOP_S: f64 = 0.010;
const ACTIVE_LUFS: f64 = -70.0;
const MIN_SECTION_SAMPLES: usize = 4_800;
const BRIGHTNESS_HZ: [f64; 2] = [2_000.0, 10_000.0];

/// 4th-order Butterworth band-pass designs at 48 kHz, matching `scipy.signal.butter`.
const SUB_LOW_20_120_SOS: [[f64; 6]; 4] = [
    [1.80397951959070746e-09, 3.60795903918141491e-09, 1.80397951959070746e-09, 1.00000000000000000e+00, -1.98140952757880706e+00, 9.81545992291651848e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.99128499298830142e+00, 9.91517575656386763e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.99444199983986614e+00, 9.94454243942259009e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.99849406780378036e+00, 9.98501302502601051e-01],
];
const SUB_LOW_20_120_ZI: [[f64; 2]; 4] = [
    [5.28757343081267192e-05, -5.18999318089680039e-05],
    [9.09344864313103129e-01, -9.01630966769596087e-01],
    [-9.09397741851390773e-01, 9.09397741851390773e-01],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

const LOW_MID_120_500_SOS: [[f64; 6]; 4] = [
    [3.58838112864278839e-07, 7.17676225728557677e-07, 3.58838112864278839e-07, 1.00000000000000000e+00, -1.93680959402565289e+00, 9.38975762514902113e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.96615644316219274e+00, 9.70128846407915413e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.97097712660605162e+00, 9.71443458887481737e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.99203551639391874e+00, 9.92296524386048984e-01],
];
const LOW_MID_120_500_ZI: [[f64; 2]; 4] = [
    [6.62263879640083387e-04, -6.21827833548906474e-04],
    [6.66563413275881755e-01, -6.46632601874078117e-01],
    [-6.67226035993634725e-01, 6.67226035993634725e-01],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

const MID_500_2000_SOS: [[f64; 6]; 4] = [
    [7.27725492899807696e-05, 1.45545098579961539e-04, 7.27725492899807696e-05, 1.00000000000000000e+00, -1.74943442875279365e+00, 7.81399090317834499e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.82805074716713900e+00, 8.88702589013089073e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.88114551471859670e+00, 8.88880814307621225e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.96441556447245880e+00, 9.68892732146709679e-01],
];
const MID_500_2000_ZI: [[f64; 2]; 4] = [
    [9.03385279594073366e-03, -7.04313621133863428e-03],
    [5.91476972320982064e-01, -5.24633572819528160e-01],
    [-6.00583597666212943e-01, 6.00583597666212943e-01],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

const PRESENCE_2000_6000_SOS: [[f64; 6]; 4] = [
    [2.57643442532262202e-03, 5.15286885064524403e-03, 2.57643442532262202e-03, 1.00000000000000000e+00, -1.27257705209873140e+00, 5.36213326111955157e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.58280251920227966e+00, 6.86378724702674470e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.26688451735414542e+00, 7.55600059976630156e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.82976671537207891e+00, 8.98331661764749323e-01],
];
const PRESENCE_2000_6000_ZI: [[f64; 2]; 4] = [
    [3.65143080753605881e-02, -1.83845426311546843e-02],
    [1.47055106419918458e+00, -9.97095275539813475e-01],
    [-1.50964180669986781e+00, 1.50964180669986781e+00],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

const AIR_6000_20000_SOS: [[f64; 6]; 4] = [
    [1.52843243788085476e-01, -3.05686487576170951e-01, 1.52843243788085476e-01, 1.00000000000000000e+00, -6.92403774794854154e-01, 1.77036509101527961e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, 1.06257974732236837e+00, 3.21173962699551563e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.13695260363103268e+00, 6.34120366872039321e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, 1.48474369302617348e+00, 7.25782813613002009e-01],
];
const AIR_6000_20000_ZI: [[f64; 2]; 4] = [
    [-1.52843243788085476e-01, 1.52843243788085476e-01],
    [0.00000000000000000e+00, 0.00000000000000000e+00],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
    [0.00000000000000000e+00, 0.00000000000000000e+00],
];

const BRIGHT_2000_10000_SOS: [[f64; 6]; 4] = [
    [2.60777217010923004e-02, 5.21554434021846008e-02, 2.60777217010923004e-02, 1.00000000000000000e+00, -6.07406866131530609e-01, 1.93132335227929608e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.47916951572377942e+00, 5.74981112081322299e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -4.49957091022519851e-01, 5.81653659701308667e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.79629148361415925e+00, 8.63336514673957556e-01],
];
const BRIGHT_2000_10000_ZI: [[f64; 2]; 4] = [
    [1.52010635913422953e-01, -8.31689868190566700e-03],
    [7.25685122735755073e+00, -4.09686147321016847e+00],
    [-7.43493958497206631e+00, 7.43493958497206631e+00],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

const AIR_12000_20000_SOS: [[f64; 6]; 4] = [
    [2.60777217010922970e-02, -5.21554434021845939e-02, 2.60777217010922970e-02, 1.00000000000000000e+00, 3.90935857600857417e-01, 2.60041501491152183e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, 1.08449645147272355e+00, 4.27037393075489990e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, 4.93066870334816429e-02, 6.33110270588295165e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, 1.53903091232273104e+00, 7.93168057196834142e-01],
];
const AIR_12000_20000_ZI: [[f64; 2]; 4] = [
    [-2.60777217010922970e-02, 2.60777217010922970e-02],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
    [0.00000000000000000e+00, -0.00000000000000000e+00],
    [0.00000000000000000e+00, 0.00000000000000000e+00],
];

const LOW_40_200_SOS: [[f64; 6]; 4] = [
    [1.17028982534229847e-08, 2.34057965068459694e-08, 1.17028982534229847e-08, 1.00000000000000000e+00, -1.97193768946843706e+00, 9.72295769449179614e-01],
    [1.00000000000000000e+00, 2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.98621938932963871e+00, 9.86861777539774443e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.98939842590692684e+00, 9.89449902058086250e-01],
    [1.00000000000000000e+00, -2.00000000000000000e+00, 1.00000000000000000e+00, 1.00000000000000000e+00, -1.99717122514031642e+00, 9.97200241601034820e-01],
];
const LOW_40_200_ZI: [[f64; 2]; 4] = [
    [1.30717730555742747e-04, -1.27095972191555126e-04],
    [8.13890645126787216e-01, -8.03195851220436130e-01],
    [-8.14021374560241151e-01, 8.14021374560241151e-01],
    [-0.00000000000000000e+00, 0.00000000000000000e+00],
];

pub const BAND_CREST_KEYS: [&str; 5] = [
    "sub_low_20_120",
    "low_mid_120_500",
    "mid_500_2000",
    "presence_2000_6000",
    "air_6000_20000",
];

/// Per-band mono fold-down loss in dB.
///
/// `10 * log10(E_M / (E_L + E_R))` with `M = (L+R)/√2`. Dual-mono in-phase
/// content is 0 dB. Uncorrelated equal-power channels sit near −3 dB.
/// Polarity inversion drives the ratio toward −∞ (JSON `null`).
pub fn mono_fold_loss_db(
    left_linear: &[f64],
    right_linear: &[f64],
    mid_linear: &[f64],
) -> Vec<f64> {
    let n = left_linear
        .len()
        .min(right_linear.len())
        .min(mid_linear.len());
    let mut out = vec![f64::NAN; n];
    for i in 0..n {
        let el = left_linear[i];
        let er = right_linear[i];
        let em = mid_linear[i];
        if !(el.is_finite() && er.is_finite() && em.is_finite()) {
            continue;
        }
        let stereo = el + er;
        if stereo > 0.0 && em > 0.0 {
            out[i] = 10.0 * (em / stereo).log10();
        }
    }
    out
}

pub fn body_window_json(lufs: f64) -> Value {
    json!({
        "lufs": json_num(lufs),
        "selection": "active_outside_peak",
        "active_floor_lufs": ACTIVE_LUFS,
    })
}

pub fn section_contrast_json(
    peak_vs_body_lufs: f64,
    peak_vs_body_brightness_db: f64,
    peak_vs_body_width: f64,
) -> Value {
    json!({
        "peak_vs_body_lufs": json_num(peak_vs_body_lufs),
        "peak_vs_body_brightness_db": json_num(peak_vs_body_brightness_db),
        "peak_vs_body_width": json_num(peak_vs_body_width),
        "brightness_hz": BRIGHTNESS_HZ,
        "width_metric": "side_minus_mid_db",
    })
}

pub fn empty_band_crest_json() -> Value {
    let mut obj = serde_json::Map::new();
    for key in BAND_CREST_KEYS {
        obj.insert(key.to_string(), Value::Null);
    }
    Value::Object(obj)
}

pub fn band_crest_json(values: &[f64; 5]) -> Value {
    let mut obj = serde_json::Map::new();
    for (k, key) in BAND_CREST_KEYS.iter().enumerate() {
        obj.insert((*key).to_string(), json_num(values[k]));
    }
    Value::Object(obj)
}

/// Body-window LUFS and peak-versus-body contrast.
///
/// Peak windows are the existing top 15% of 3 s short-term LUFS. Body windows
/// are finite short-term windows at or above −70 LUFS that are not peak windows.
pub fn section_contrast(
    loud: &loudness::Loudness,
    orig_len: usize,
    sample_rate: u32,
    matched_left: &[f64],
    matched_right: &[f64],
    peak_lufs: f64,
) -> (f64, f64, f64, f64) {
    let nan = (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    let st = &loud.short_term_lufs;
    if st.is_empty() || orig_len == 0 || matched_left.len() != matched_right.len() {
        return nan;
    }
    // Rank the active short-term windows and keep the loudest 15% as peak.
    // A p85 threshold would mark every window as peak when the series is flat,
    // because nearly equal values all sit on the percentile.
    let mut ranked: Vec<(usize, f64)> = st
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite() && **v >= ACTIVE_LUFS)
        .map(|(i, v)| (i, *v))
        .collect();
    if ranked.len() < 4 {
        return nan;
    }
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let n_peak = ((ranked.len() as f64) * 0.15).round().max(1.0) as usize;
    let n_peak = n_peak.min(ranked.len() - 1);
    let mut is_peak = vec![false; st.len()];
    let mut peak_vals = Vec::new();
    for (i, v) in ranked.iter().take(n_peak) {
        is_peak[*i] = true;
        peak_vals.push(*v);
    }
    let peak_from_rank = power_mean_lufs(&peak_vals);
    let peak_ref = if peak_lufs.is_finite() {
        peak_lufs
    } else {
        peak_from_rank
    };
    // Label hop slices, not the overlapping 3 s spans. Unioning the full
    // windows would paint almost every sample as peak on a steady track.
    let mut peak_cover = vec![0u8; orig_len];
    let mut body_cover = vec![0u8; orig_len];
    let mut body_vals = Vec::new();
    let last = st.len() - 1;
    for (i, v) in st.iter().enumerate() {
        if !v.is_finite() {
            continue;
        }
        let s0 = i.saturating_mul(loud.short_term_hop).min(orig_len);
        let s1 = if i == last {
            orig_len
        } else {
            ((i + 1).saturating_mul(loud.short_term_hop)).min(orig_len)
        };
        if s0 >= s1 {
            continue;
        }
        if is_peak[i] {
            peak_cover[s0..s1].fill(1);
        } else if *v >= ACTIVE_LUFS {
            body_cover[s0..s1].fill(1);
            body_vals.push(*v);
        }
    }
    let body_lufs = if body_vals.is_empty() {
        f64::NAN
    } else {
        power_mean_lufs(&body_vals)
    };
    let lufs_lift = finite_diff(peak_ref, body_lufs);
    if matched_left.is_empty() {
        return (body_lufs, lufs_lift, f64::NAN, f64::NAN);
    }
    let peak_m = map_cover(&peak_cover, sample_rate, matched_left.len());
    let body_m = map_cover(&body_cover, sample_rate, matched_left.len());
    let brightness = brightness_lift(matched_left, matched_right, &peak_m, &body_m);
    let width = width_lift(matched_left, matched_right, &peak_m, &body_m);
    (body_lufs, lufs_lift, brightness, width)
}

pub fn band_crest_db(left: &[f64], right: &[f64]) -> [f64; 5] {
    let filters: [(&[[f64; 6]], &[[f64; 2]]); 5] = [
        (&SUB_LOW_20_120_SOS, &SUB_LOW_20_120_ZI),
        (&LOW_MID_120_500_SOS, &LOW_MID_120_500_ZI),
        (&MID_500_2000_SOS, &MID_500_2000_ZI),
        (&PRESENCE_2000_6000_SOS, &PRESENCE_2000_6000_ZI),
        (&AIR_6000_20000_SOS, &AIR_6000_20000_ZI),
    ];
    let mut out = [f64::NAN; 5];
    for (k, (sos, zi)) in filters.iter().enumerate() {
        out[k] = filtered_crest(left, right, sos, zi);
    }
    out
}

pub fn air_burstiness_db(left: &[f64], right: &[f64]) -> f64 {
    percentile_span(left, right, &AIR_12000_20000_SOS, &AIR_12000_20000_ZI, 95.0, 50.0)
}

pub fn low_end_recovery_db(left: &[f64], right: &[f64]) -> f64 {
    percentile_span(left, right, &LOW_40_200_SOS, &LOW_40_200_ZI, 90.0, 10.0)
}

fn filtered_crest(left: &[f64], right: &[f64], sos: &[[f64; 6]], zi: &[[f64; 2]]) -> f64 {
    let Some(fl) = sosfiltfilt(sos, zi, left) else {
        return f64::NAN;
    };
    let Some(fr) = sosfiltfilt(sos, zi, right) else {
        return f64::NAN;
    };
    stereo_crest(&fl, &fr)
}

fn stereo_crest(left: &[f64], right: &[f64]) -> f64 {
    if left.is_empty() || right.is_empty() {
        return f64::NAN;
    }
    let peak = max_abs(left).max(max_abs(right));
    let rms_power = 0.5 * (mean_square(left) + mean_square(right));
    finite_diff(db20(peak), db10(rms_power))
}

fn percentile_span(
    left: &[f64],
    right: &[f64],
    sos: &[[f64; 6]],
    zi: &[[f64; 2]],
    hi: f64,
    lo: f64,
) -> f64 {
    let Some(fl) = sosfiltfilt(sos, zi, left) else {
        return f64::NAN;
    };
    let Some(fr) = sosfiltfilt(sos, zi, right) else {
        return f64::NAN;
    };
    let series = short_frame_db(&fl, &fr);
    if series.len() < 8 {
        return f64::NAN;
    }
    finite_diff(percentile_linear(&series, hi), percentile_linear(&series, lo))
}

fn short_frame_db(left: &[f64], right: &[f64]) -> Vec<f64> {
    let win = round_half_even(SHORT_FRAME_S * ANALYSIS_HZ).max(1) as usize;
    let hop = round_half_even(SHORT_HOP_S * ANALYSIS_HZ).max(1) as usize;
    let n = left.len().min(right.len());
    if n < win {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start + win <= n {
        let l = &left[start..start + win];
        let r = &right[start..start + win];
        let power = 0.5 * (mean_square(l) + mean_square(r));
        out.push(db10(power));
        start += hop;
    }
    out
}

fn map_cover(cover: &[u8], sample_rate: u32, dst_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; dst_len];
    if cover.is_empty() || dst_len == 0 || sample_rate == 0 {
        return out;
    }
    let src_rate = sample_rate as f64;
    for (j, slot) in out.iter_mut().enumerate() {
        let src = ((j as f64) * src_rate / ANALYSIS_HZ).round() as usize;
        if src < cover.len() {
            *slot = cover[src];
        } else {
            *slot = cover[cover.len() - 1];
        }
    }
    out
}

fn covered_pair<'a>(left: &'a [f64], right: &'a [f64], cover: &[u8]) -> (Vec<f64>, Vec<f64>) {
    let n = left.len().min(right.len()).min(cover.len());
    let mut l = Vec::new();
    let mut r = Vec::new();
    for i in 0..n {
        if cover[i] == 1 {
            l.push(left[i]);
            r.push(right[i]);
        }
    }
    (l, r)
}

fn brightness_lift(left: &[f64], right: &[f64], peak: &[u8], body: &[u8]) -> f64 {
    let Some(fl) = sosfiltfilt(&BRIGHT_2000_10000_SOS, &BRIGHT_2000_10000_ZI, left) else {
        return f64::NAN;
    };
    let Some(fr) = sosfiltfilt(&BRIGHT_2000_10000_SOS, &BRIGHT_2000_10000_ZI, right) else {
        return f64::NAN;
    };
    finite_diff(
        covered_rms_db(&fl, &fr, peak),
        covered_rms_db(&fl, &fr, body),
    )
}

fn width_lift(left: &[f64], right: &[f64], peak: &[u8], body: &[u8]) -> f64 {
    let (mid, side) = mid_side(left, right);
    finite_diff(covered_width_db(&mid, &side, peak), covered_width_db(&mid, &side, body))
}

fn covered_rms_db(left: &[f64], right: &[f64], cover: &[u8]) -> f64 {
    let (l, r) = covered_pair(left, right, cover);
    if l.len() < MIN_SECTION_SAMPLES {
        return f64::NAN;
    }
    db10(0.5 * (mean_square(&l) + mean_square(&r)))
}

fn covered_width_db(mid: &[f64], side: &[f64], cover: &[u8]) -> f64 {
    let n = mid.len().min(side.len()).min(cover.len());
    let mut m = Vec::new();
    let mut s = Vec::new();
    for i in 0..n {
        if cover[i] == 1 {
            m.push(mid[i]);
            s.push(side[i]);
        }
    }
    if m.len() < MIN_SECTION_SAMPLES {
        return f64::NAN;
    }
    // Dual-mono side energy is ~0. Floor at 1e-20 so width stays finite and
    // a later chorus with real Side still reports a large positive lift.
    let side_db = db10(mean_square(&s).max(1e-20));
    let mid_db = db10(mean_square(&m).max(1e-20));
    finite_diff(side_db, mid_db)
}

pub fn mono_fold_json(values: &[f64]) -> Value {
    json_nums(values)
}
