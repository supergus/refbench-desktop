//! Hann STFT power spectrum matching `scipy.signal.stft(..., scaling="psd")`.
//!
//! SciPy's string window `"hann"` is the periodic Hann (`fftbins=True`).
//! The reference then doubles every bin except DC and Nyquist, because
//! `scaling="psd"` does not apply the one-sided factor itself.

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

#[derive(Clone, Debug)]
pub struct StftPower {
    pub freqs: Vec<f64>,
    /// Frequency-major PSD, index `k * n_frames + frame`, power per Hz.
    pub psd: Vec<f64>,
    pub n_frames: usize,
    /// Unwindowed mean square of each raw frame, used for the RMS gate.
    pub frame_ms: Vec<f64>,
}

fn hann_periodic(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos())
        .collect()
}

pub fn stft_psd(x: &[f64], sample_rate: f64, nperseg: usize) -> StftPower {
    let n_freq = nperseg / 2 + 1;
    let hop = nperseg / 2;
    if nperseg < 4 || hop == 0 || x.len() < nperseg {
        return StftPower {
            freqs: Vec::new(),
            psd: Vec::new(),
            n_frames: 0,
            frame_ms: Vec::new(),
        };
    }
    let n_frames = 1 + (x.len() - nperseg) / hop;
    let win = hann_periodic(nperseg);
    let win_power: f64 = win.iter().map(|w| w * w).sum();
    let scale2 = 1.0 / (sample_rate * win_power);
    let df = sample_rate / nperseg as f64;
    let freqs: Vec<f64> = (0..n_freq).map(|k| k as f64 * df).collect();

    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(nperseg);
    let mut psd = vec![0.0; n_freq * n_frames];
    let mut frame_ms = vec![0.0; n_frames];
    let mut buf = vec![Complex::new(0.0, 0.0); nperseg];

    for frame in 0..n_frames {
        let start = frame * hop;
        let seg = &x[start..start + nperseg];
        let mut ms = 0.0;
        for (i, &s) in seg.iter().enumerate() {
            ms += s * s;
            buf[i] = Complex::new(s * win[i], 0.0);
        }
        frame_ms[frame] = ms / nperseg as f64;
        fft.process(&mut buf);
        let nyquist = nperseg / 2;
        for k in 0..n_freq {
            let mut p = buf[k].norm_sqr() * scale2;
            if k != 0 && k != nyquist {
                p *= 2.0;
            }
            psd[k * n_frames + frame] = p;
        }
    }

    StftPower {
        freqs,
        psd,
        n_frames,
        frame_ms,
    }
}

pub fn gate_frames(frame_ms_l: &[f64], frame_ms_r: &[f64]) -> (Vec<bool>, f64) {
    let n = frame_ms_l.len().min(frame_ms_r.len());
    if n == 0 {
        return (Vec::new(), f64::NEG_INFINITY);
    }
    let mut db = Vec::with_capacity(n);
    for i in 0..n {
        let ms = 0.5 * (frame_ms_l[i] + frame_ms_r[i]);
        db.push(10.0 * ms.max(1e-20).log10());
    }
    let p95 = crate::util::percentile_linear(&db, 95.0);
    let mut gate = p95 - 25.0;
    if gate < -60.0 {
        gate = -60.0;
    }
    let mut keep: Vec<bool> = db.iter().map(|v| *v >= gate).collect();
    let kept = keep.iter().filter(|k| **k).count();
    if kept < 8 {
        keep.fill(true);
        gate = f64::NEG_INFINITY;
    }
    (keep, gate)
}

/// Prefer a bounce kept-frame mask when its length matches this file's STFT.
/// A mismatched or empty mask falls back to this file's own `gate_frames`.
pub fn resolve_keep(
    frame_ms_l: &[f64],
    frame_ms_r: &[f64],
    bounce_mask: Option<&[bool]>,
) -> (Vec<bool>, f64, bool) {
    let (own_keep, gate) = gate_frames(frame_ms_l, frame_ms_r);
    if let Some(mask) = bounce_mask {
        if mask.len() == own_keep.len() && mask.iter().any(|keep| *keep) {
            return (mask.to_vec(), gate, true);
        }
    }
    (own_keep, gate, false)
}

pub fn mean_kept(psd: &[f64], n_freq: usize, n_frames: usize, keep: &[bool]) -> Vec<f64> {
    let n_keep = keep.iter().take(n_frames).filter(|k| **k).count();
    let n_keep = n_keep.max(1) as f64;
    let mut out = vec![0.0; n_freq];
    for k in 0..n_freq {
        let mut acc = 0.0;
        for frame in 0..n_frames {
            if keep.get(frame).copied().unwrap_or(false) {
                acc += psd[k * n_frames + frame];
            }
        }
        out[k] = acc / n_keep;
    }
    out
}
