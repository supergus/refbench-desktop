//! ITU-R BS.1770-4 integrated loudness and EBU Tech 3342 LRA.
//!
//! Block indexing, gating, and the K-weighting biquads follow pyloudnorm's
//! default `Meter` (the implementation `mix-analyzer` calls). That meter uses
//! the RBJ shelf/high-pass, not the DeMan coefficient table. Gating thresholds,
//! the −0.691 LUFS offset, 400 ms blocks at 75% overlap, and channel weights
//! of 1.0 / 1.0 for stereo are the BS.1770-4 algorithm.

use crate::biquad::kweight;
use crate::util::{mean_square, percentile_linear, round_half_even};

#[derive(Clone, Debug)]
pub struct Loudness {
    pub integrated_lufs: f64,
    pub lra_lu: f64,
    pub short_term_max_lufs: f64,
    pub momentary_max_lufs: f64,
    /// Short-term (3 s, 100 ms hop) LUFS series. Empty when the file is shorter than 3 s.
    pub short_term_lufs: Vec<f64>,
    pub short_term_win: usize,
    pub short_term_hop: usize,
    pub momentary_lufs: Vec<f64>,
}

pub fn measure(left: &[f64], right: &[f64], sample_rate: u32) -> Loudness {
    let rate = sample_rate as f64;
    let wl = kweight(left, rate);
    let wr = kweight(right, rate);
    let integrated = integrated_lufs(&wl, &wr, rate);
    let lra = loudness_range(left, right, rate);
    let (st, st_win, st_hop, st_energy) = sliding_lufs(&wl, &wr, rate, 3.0, 0.1);
    let (mom, _, _, mom_energy) = sliding_lufs(&wl, &wr, rate, 0.400, 0.100);
    let short_term_max = series_max(&st, st_energy);
    let momentary_max = series_max(&mom, mom_energy);
    Loudness {
        integrated_lufs: integrated,
        lra_lu: lra,
        short_term_max_lufs: short_term_max,
        momentary_max_lufs: momentary_max,
        short_term_lufs: st,
        short_term_win: st_win,
        short_term_hop: st_hop,
        momentary_lufs: mom,
    }
}

fn series_max(series: &[f64], any_energy: bool) -> f64 {
    if !any_energy {
        return f64::NAN;
    }
    let mut best = f64::NEG_INFINITY;
    for v in series {
        if v.is_finite() {
            best = best.max(*v);
        }
    }
    if best.is_finite() {
        best
    } else {
        f64::NAN
    }
}

fn too_short(n: usize, block_s: f64, rate: f64) -> bool {
    (n as f64) < block_s * rate
}

/// BS.1770-4 gated integrated loudness on already K-weighted stereo.
pub fn integrated_lufs(wl: &[f64], wr: &[f64], rate: f64) -> f64 {
    let n = wl.len().min(wr.len());
    const BLOCK: f64 = 0.400;
    const OVERLAP: f64 = 0.75;
    if too_short(n, BLOCK, rate) {
        return f64::NAN;
    }
    let blocks = block_powers(&wl[..n], &wr[..n], rate, BLOCK, OVERLAP);
    gated_lufs(&blocks)
}

fn loudness_range(left: &[f64], right: &[f64], rate: f64) -> f64 {
    // Tech 3342 via pyloudnorm: 3 s blocks, overlap 0.97, 1.5 s of silence appended,
    // absolute gate −70 LUFS, relative gate −20 LU, LRA = p95 − p10.
    let nsil = (1.5 * rate).trunc() as usize;
    let mut el = Vec::with_capacity(left.len() + nsil);
    let mut er = Vec::with_capacity(right.len() + nsil);
    el.extend_from_slice(left);
    er.extend_from_slice(right);
    el.resize(left.len() + nsil, 0.0);
    er.resize(right.len() + nsil, 0.0);
    const BLOCK: f64 = 3.0;
    const OVERLAP: f64 = 0.97;
    if too_short(el.len(), BLOCK, rate) {
        return f64::NAN;
    }
    let wl = kweight(&el, rate);
    let wr = kweight(&er, rate);
    let blocks = block_powers(&wl, &wr, rate, BLOCK, OVERLAP);
    let abs_gated: Vec<f64> = blocks
        .iter()
        .map(|b| b.lufs)
        .filter(|v| v.is_finite() && *v >= -70.0)
        .collect();
    if abs_gated.is_empty() {
        return f64::NAN;
    }
    let mut acc = 0.0;
    for v in &abs_gated {
        acc += 10f64.powf(v / 10.0);
    }
    let stl_integrated = 10.0 * (acc / abs_gated.len() as f64).log10();
    let rel = stl_integrated - 20.0;
    let rel_gated: Vec<f64> = abs_gated.into_iter().filter(|v| *v >= rel).collect();
    if rel_gated.is_empty() {
        return f64::NAN;
    }
    percentile_linear(&rel_gated, 95.0) - percentile_linear(&rel_gated, 10.0)
}

struct Block {
    z_l: f64,
    z_r: f64,
    lufs: f64,
}

fn block_powers(wl: &[f64], wr: &[f64], rate: f64, block_s: f64, overlap: f64) -> Vec<Block> {
    let n = wl.len().min(wr.len());
    let step = 1.0 - overlap;
    let t = n as f64 / rate;
    let nblocks_f = ((t - block_s) / (block_s * step)).round_ties_even() + 1.0;
    let nblocks = nblocks_f as i64;
    if nblocks < 1 {
        return Vec::new();
    }
    let mut blocks = Vec::with_capacity(nblocks as usize);
    let div = block_s * rate;
    for j in 0..nblocks {
        let jf = j as f64;
        let l = (block_s * (jf * step) * rate).trunc() as isize;
        let u = (block_s * (jf * step + 1.0) * rate).trunc() as isize;
        let z_l = window_z(wl, l, u, div);
        let z_r = window_z(wr, l, u, div);
        let sum_g = z_l + z_r; // G = 1 for L and R
        let lufs = if sum_g > 0.0 {
            -0.691 + 10.0 * sum_g.log10()
        } else {
            f64::NEG_INFINITY
        };
        blocks.push(Block { z_l, z_r, lufs });
    }
    blocks
}

fn window_z(x: &[f64], l: isize, u: isize, div: f64) -> f64 {
    if div <= 0.0 || u <= l {
        return 0.0;
    }
    let n = x.len() as isize;
    let lo = l.max(0).min(n) as usize;
    let hi = u.max(0).min(n) as usize;
    if hi <= lo {
        return 0.0;
    }
    let mut acc = 0.0;
    for s in &x[lo..hi] {
        acc += s * s;
    }
    // pyloudnorm divides by T_g * rate, not by the truncated slice length.
    acc / div
}

fn gated_lufs(blocks: &[Block]) -> f64 {
    if blocks.is_empty() {
        return f64::NAN;
    }
    const GAMMA_A: f64 = -70.0;
    let mut abs_idx = Vec::new();
    for (j, b) in blocks.iter().enumerate() {
        if b.lufs >= GAMMA_A {
            abs_idx.push(j);
        }
    }
    if abs_idx.is_empty() {
        return f64::NEG_INFINITY;
    }
    let (avg_l, avg_r) = mean_z(blocks, &abs_idx);
    let sum = avg_l + avg_r;
    if sum <= 0.0 {
        return f64::NEG_INFINITY;
    }
    let gamma_r = -0.691 + 10.0 * sum.log10() - 10.0;
    let mut rel_idx = Vec::new();
    for (j, b) in blocks.iter().enumerate() {
        // Second pass is strict `>`, matching pyloudnorm.
        if b.lufs > gamma_r && b.lufs > GAMMA_A {
            rel_idx.push(j);
        }
    }
    if rel_idx.is_empty() {
        return f64::NEG_INFINITY;
    }
    let (avg_l, avg_r) = mean_z(blocks, &rel_idx);
    let sum = avg_l + avg_r;
    if sum <= 0.0 {
        f64::NEG_INFINITY
    } else {
        -0.691 + 10.0 * sum.log10()
    }
}

fn mean_z(blocks: &[Block], idx: &[usize]) -> (f64, f64) {
    let mut sl = 0.0;
    let mut sr = 0.0;
    for &j in idx {
        sl += blocks[j].z_l;
        sr += blocks[j].z_r;
    }
    let n = idx.len() as f64;
    (sl / n, sr / n)
}

/// Sliding K-weighted loudness. Window and hop match `mix-analyzer`'s `sliding_rms`
/// (`int(round(seconds * rate))`), which is the short-term / momentary series
/// reported alongside the pyloudnorm integrated value.
pub fn sliding_lufs(
    wl: &[f64],
    wr: &[f64],
    rate: f64,
    win_s: f64,
    hop_s: f64,
) -> (Vec<f64>, usize, usize, bool) {
    let win = round_half_even(win_s * rate).max(1) as usize;
    let hop = round_half_even(hop_s * rate).max(1) as usize;
    let n = wl.len().min(wr.len());
    if n < win {
        return (Vec::new(), win, hop, false);
    }
    let mut out = Vec::new();
    let mut any_energy = false;
    let mut start = 0usize;
    while start + win <= n {
        let ms = mean_square(&wl[start..start + win]) + mean_square(&wr[start..start + win]);
        if ms > 0.0 {
            any_energy = true;
        }
        let ms = ms.max(1e-20);
        out.push(-0.691 + 10.0 * ms.log10());
        start += hop;
    }
    (out, win, hop, any_energy)
}

/// Power-mean of LUFS values, using the BS.1770 mean-square reconstruction.
pub fn power_mean_lufs(values: &[f64]) -> f64 {
    let mut acc = 0.0;
    let mut n = 0usize;
    for v in values {
        if v.is_finite() {
            acc += 10f64.powf((v + 0.691) / 10.0);
            n += 1;
        }
    }
    if n == 0 || acc <= 0.0 {
        f64::NAN
    } else {
        -0.691 + 10.0 * (acc / n as f64).log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_997_hz_matches_pyloudnorm() {
        let sr = 48_000u32;
        let n = (sr as usize) * 2;
        let amp = 10f64.powf(-20.0 / 20.0);
        let mut channel = vec![0.0; n];
        for (i, s) in channel.iter_mut().enumerate() {
            *s = amp * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / sr as f64).sin();
        }
        let measured = measure(&channel, &channel, sr);
        assert!(
            (measured.integrated_lufs - (-20.04136817927438)).abs() < 1e-6,
            "lufs {}",
            measured.integrated_lufs
        );
        assert!(
            (measured.lra_lu - 1.1509172092136488).abs() < 1e-6,
            "lra {}",
            measured.lra_lu
        );
    }

    #[test]
    fn silence_and_short_clips_are_non_finite_not_panics() {
        let z = vec![0.0; 48_000];
        let m = measure(&z, &z, 48_000);
        assert!(!m.integrated_lufs.is_finite());
        let tiny = vec![0.1; 100];
        let m = measure(&tiny, &tiny, 48_000);
        assert!(m.integrated_lufs.is_nan());
        assert!(m.lra_lu.is_nan());
        assert!(m.short_term_lufs.is_empty());
        assert!(m.momentary_lufs.is_empty());
    }
}
