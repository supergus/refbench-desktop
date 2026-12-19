//! Direct-form II transposed biquads, matching `scipy.signal.lfilter`.

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    pub fn from_ba(b: [f64; 3], a: [f64; 3]) -> Self {
        let a0 = a[0];
        Self {
            b0: b[0] / a0,
            b1: b[1] / a0,
            b2: b[2] / a0,
            a1: a[1] / a0,
            a2: a[2] / a0,
        }
    }

    pub fn process(self, x: &[f64]) -> Vec<f64> {
        let mut y = vec![0.0; x.len()];
        let mut z0 = 0.0;
        let mut z1 = 0.0;
        for (i, &xn) in x.iter().enumerate() {
            let yn = self.b0 * xn + z0;
            z0 = self.b1 * xn - self.a1 * yn + z1;
            z1 = self.b2 * xn - self.a2 * yn;
            y[i] = yn;
        }
        y
    }
}

/// RBJ high shelf. `G` is dB, `q` is the shelf Q, `fc` is Hz.
/// This is the pyloudnorm "K-weighting" pre-filter (not the DeMan ITU table).
pub fn high_shelf(g_db: f64, q: f64, fc: f64, rate: f64) -> Biquad {
    let a = 10f64.powf(g_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * (fc / rate);
    let alpha = w0.sin() / (2.0 * q);
    let cos_w = w0.cos();
    let sqrt_a = a.sqrt();
    let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w + 2.0 * sqrt_a * alpha);
    let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w);
    let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w - 2.0 * sqrt_a * alpha);
    let a0 = (a + 1.0) - (a - 1.0) * cos_w + 2.0 * sqrt_a * alpha;
    let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w);
    let a2 = (a + 1.0) - (a - 1.0) * cos_w - 2.0 * sqrt_a * alpha;
    Biquad::from_ba([b0, b1, b2], [a0, a1, a2])
}

/// RBJ high-pass. pyloudnorm calls this with Q = 0.5 and fc = 38 Hz.
pub fn high_pass(q: f64, fc: f64, rate: f64) -> Biquad {
    let w0 = 2.0 * std::f64::consts::PI * (fc / rate);
    let alpha = w0.sin() / (2.0 * q);
    let cos_w = w0.cos();
    let b0 = (1.0 + cos_w) / 2.0;
    let b1 = -(1.0 + cos_w);
    let b2 = (1.0 + cos_w) / 2.0;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cos_w;
    let a2 = 1.0 - alpha;
    Biquad::from_ba([b0, b1, b2], [a0, a1, a2])
}

/// One cascaded SOS filter, `scipy.signal.sosfilt` with a supplied zi.
/// Each section is `[b0, b1, b2, a0, a1, a2]`.
pub fn sosfilt(sos: &[[f64; 6]], zi: &[[f64; 2]], x: &[f64]) -> Vec<f64> {
    let mut state: Vec<(f64, f64)> = zi.iter().map(|z| (z[0], z[1])).collect();
    let mut y = vec![0.0; x.len()];
    for (i, &xn0) in x.iter().enumerate() {
        let mut xn = xn0;
        for (s, sec) in sos.iter().enumerate() {
            let b0 = sec[0];
            let b1 = sec[1];
            let b2 = sec[2];
            let a1 = sec[4];
            let a2 = sec[5];
            let (z0, z1) = state[s];
            let yn = b0 * xn + z0;
            state[s] = (b1 * xn - a1 * yn + z1, b2 * xn - a2 * yn);
            xn = yn;
        }
        y[i] = xn;
    }
    y
}

fn pad_edge(sos: &[[f64; 6]]) -> usize {
    let mut zeros_b2 = 0usize;
    let mut zeros_a2 = 0usize;
    for sec in sos {
        if sec[2] == 0.0 {
            zeros_b2 += 1;
        }
        if sec[5] == 0.0 {
            zeros_a2 += 1;
        }
    }
    let ntaps = 2 * sos.len() + 1 - zeros_b2.min(zeros_a2);
    ntaps * 3
}

fn odd_extend(x: &[f64], edge: usize) -> Vec<f64> {
    let n = x.len();
    let mut ext = Vec::with_capacity(n + 2 * edge);
    // left: 2*x[0] - x[edge], x[edge-1], ..., x[1]
    for i in (1..=edge).rev() {
        ext.push(2.0 * x[0] - x[i]);
    }
    ext.extend_from_slice(x);
    // right: 2*x[-1] - x[-2], x[-3], ..., x[-edge-1]
    for i in 1..=edge {
        ext.push(2.0 * x[n - 1] - x[n - 1 - i]);
    }
    ext
}

/// `scipy.signal.sosfiltfilt` with default odd padding and `sosfilt_zi`.
/// Returns `None` when the signal is shorter than the padding the filter needs.
pub fn sosfiltfilt(sos: &[[f64; 6]], zi_unit: &[[f64; 2]], x: &[f64]) -> Option<Vec<f64>> {
    if sos.is_empty() || x.is_empty() {
        return None;
    }
    let edge = pad_edge(sos);
    if x.len() <= edge {
        return None;
    }
    let ext = odd_extend(x, edge);
    let scale0 = ext[0];
    let zi0: Vec<[f64; 2]> = zi_unit
        .iter()
        .map(|z| [z[0] * scale0, z[1] * scale0])
        .collect();
    let y = sosfilt(sos, &zi0, &ext);
    let scale1 = *y.last().unwrap_or(&0.0);
    let zi1: Vec<[f64; 2]> = zi_unit
        .iter()
        .map(|z| [z[0] * scale1, z[1] * scale1])
        .collect();
    let mut rev = y;
    rev.reverse();
    let mut y2 = sosfilt(sos, &zi1, &rev);
    y2.reverse();
    Some(y2[edge..y2.len() - edge].to_vec())
}

/// pyloudnorm K-weighting: +4 dB high shelf at 1.5 kHz, then 38 Hz high-pass.
pub fn kweight(x: &[f64], sample_rate: f64) -> Vec<f64> {
    let q_shelf = 1.0 / std::f64::consts::SQRT_2;
    let shelf = high_shelf(4.0, q_shelf, 1500.0, sample_rate);
    let hp = high_pass(0.5, 38.0, sample_rate);
    hp.process(&shelf.process(x))
}
