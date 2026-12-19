//! Polyphase resampling matching `scipy.signal.resample_poly`.
//!
//! The default Kaiser FIR (`beta = 5`, `half_len = 10 * max(up, down)`) is the
//! 4× true-peak oversampler used by the mix-analyzer reference, and the same
//! design resamples spectra to the 48 kHz canonical rate.

use crate::error::DspError;

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let y = std::f64::consts::PI * x;
        y.sin() / y
    }
}

/// Modified Bessel I0. The argument stays ≤ 5 for the Kaiser window we design.
fn bessel_i0(x: f64) -> f64 {
    let half = x.abs() * 0.5;
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..80 {
        let kf = k as f64;
        term *= (half * half) / (kf * kf);
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
    }
    sum
}

fn kaiser(m: usize, beta: f64) -> Vec<f64> {
    if m <= 1 {
        return vec![1.0; m.max(1)];
    }
    let alpha = (m - 1) as f64 / 2.0;
    let i0b = bessel_i0(beta);
    (0..m)
        .map(|n| {
            let r = (n as f64 - alpha) / alpha;
            let inside = (1.0 - r * r).max(0.0).sqrt();
            bessel_i0(beta * inside) / i0b
        })
        .collect()
}

/// `scipy.signal.firwin` low-pass, symmetric Kaiser window, DC gain scaled to 1.
/// `fc_nyquist` is the cutoff as a fraction of Nyquist, in (0, 1).
fn firwin_lowpass(numtaps: usize, fc_nyquist: f64, beta: f64) -> Vec<f64> {
    let alpha = 0.5 * (numtaps - 1) as f64;
    let mut h = vec![0.0; numtaps];
    for i in 0..numtaps {
        let m = i as f64 - alpha;
        h[i] = fc_nyquist * sinc(fc_nyquist * m);
    }
    let win = kaiser(numtaps, beta);
    for i in 0..numtaps {
        h[i] *= win[i];
    }
    let s: f64 = h.iter().sum();
    if s != 0.0 {
        for v in &mut h {
            *v /= s;
        }
    }
    h
}

fn output_len(len_h: usize, n_in: usize, up: usize, down: usize) -> usize {
    if n_in == 0 || len_h == 0 {
        return 0;
    }
    (((n_in - 1) * up + len_h - 1) / down) + 1
}

/// Constant-zero `upfirdn` for output indices `[m_start, m_end)`.
fn upfirdn_range(
    h: &[f64],
    x: &[f64],
    up: usize,
    down: usize,
    m_start: usize,
    m_end: usize,
) -> Vec<f64> {
    let mut y = vec![0.0; m_end.saturating_sub(m_start)];
    if h.is_empty() || x.is_empty() || up == 0 || down == 0 || m_end <= m_start {
        return y;
    }
    let hlen = h.len();
    let n = x.len();
    for (oi, m) in (m_start..m_end).enumerate() {
        let j = m.saturating_mul(down);
        let q_hi = (j / up).min(n - 1);
        let q_lo = if j + 1 >= hlen {
            let need = j + 1 - hlen;
            (need + up - 1) / up
        } else {
            0
        };
        if q_lo > q_hi {
            continue;
        }
        let mut acc = 0.0;
        let mut q = q_lo;
        while q <= q_hi {
            let k = j - q * up;
            acc += h[k] * x[q];
            q += 1;
        }
        y[oi] = acc;
    }
    y
}

pub fn resample_poly(x: &[f64], up: usize, down: usize) -> Result<Vec<f64>, DspError> {
    if up == 0 || down == 0 {
        return Err(DspError::Resample("up and down must be >= 1".into()));
    }
    if x.is_empty() {
        return Ok(Vec::new());
    }
    let g = gcd(up, down);
    let up = up / g;
    let down = down / g;
    if up == 1 && down == 1 {
        return Ok(x.to_vec());
    }
    let n_in = x.len();
    let prod = n_in.saturating_mul(up);
    let n_out = prod / down + usize::from(prod % down != 0);

    let max_rate = up.max(down);
    let half_len = 10 * max_rate;
    let fc = 1.0 / max_rate as f64;
    let mut h = firwin_lowpass(2 * half_len + 1, fc, 5.0);
    for v in &mut h {
        *v *= up as f64;
    }

    let n_pre_pad = down - (half_len % down);
    let n_pre_remove = (half_len + n_pre_pad) / down;
    let mut n_post_pad = 0usize;
    while output_len(h.len() + n_pre_pad + n_post_pad, n_in, up, down) < n_out + n_pre_remove {
        n_post_pad += 1;
        if n_post_pad > 100_000 {
            return Err(DspError::Resample(
                "polyphase padding did not converge".into(),
            ));
        }
    }
    let mut h_pad = Vec::with_capacity(n_pre_pad + h.len() + n_post_pad);
    h_pad.resize(n_pre_pad, 0.0);
    h_pad.extend_from_slice(&h);
    h_pad.resize(h_pad.len() + n_post_pad, 0.0);

    let end = n_pre_remove + n_out;
    Ok(upfirdn_range(&h_pad, x, up, down, n_pre_remove, end))
}

pub fn resample_to_rate(x: &[f64], from: u32, to: u32) -> Result<Vec<f64>, DspError> {
    if from == 0 || to == 0 {
        return Err(DspError::InvalidSampleRate);
    }
    if from == to {
        return Ok(x.to_vec());
    }
    resample_poly(x, to as usize, from as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bessel_i0_matches_scipy() {
        assert!((bessel_i0(0.0) - 1.0).abs() < 1e-15);
        assert!((bessel_i0(2.5) - 3.289839144050123).abs() < 1e-12);
        assert!((bessel_i0(5.0) - 27.239871823604442).abs() < 1e-12);
    }

    #[test]
    fn four_x_sine_matches_scipy_resample_poly() {
        let sr = 48_000.0;
        let x: Vec<f64> = (0..64)
            .map(|i| 0.5 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / sr).sin())
            .collect();
        let y = resample_poly(&x, 4, 1).unwrap();
        assert_eq!(y.len(), 256);
        let peak = y.iter().map(|v| v.abs()).fold(0.0, f64::max);
        assert!((peak - 0.5327491161818663).abs() < 1e-8, "peak {peak}");
        let expect = [
            5.11280861368e-19,
            0.0108592407041,
            0.0265721128681,
            0.0454371158856,
        ];
        for (i, e) in expect.iter().enumerate() {
            assert!((y[i] - e).abs() < 1e-9, "y[{i}]={} expected {e}", y[i]);
        }
    }
}
