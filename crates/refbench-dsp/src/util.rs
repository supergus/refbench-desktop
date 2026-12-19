use serde_json::{Number, Value};

pub fn db10(power: f64) -> f64 {
    if power > 0.0 {
        10.0 * power.log10()
    } else {
        f64::NEG_INFINITY
    }
}

pub fn db20(amplitude: f64) -> f64 {
    if amplitude > 0.0 {
        20.0 * amplitude.log10()
    } else {
        f64::NEG_INFINITY
    }
}

pub fn finite_diff(a: f64, b: f64) -> f64 {
    if a.is_finite() && b.is_finite() {
        a - b
    } else {
        f64::NAN
    }
}

pub fn json_num(v: f64) -> Value {
    if v.is_finite() {
        Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

pub fn json_nums(xs: &[f64]) -> Value {
    Value::Array(xs.iter().copied().map(json_num).collect())
}

/// NumPy's `percentile(..., method="linear")` (Hyndman-Fan type 7).
pub fn percentile_linear(values: &[f64], q: f64) -> f64 {
    let mut xs: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if xs.is_empty() {
        return f64::NAN;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if xs.len() == 1 {
        return xs[0];
    }
    let pos = (xs.len() - 1) as f64 * (q / 100.0);
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let w = pos - lo as f64;
    xs[lo] * (1.0 - w) + xs[hi] * w
}

pub fn floor_pow2(n: usize) -> usize {
    if n == 0 {
        0
    } else {
        1usize << (usize::BITS - 1 - n.leading_zeros())
    }
}

/// Python 3 `round` / NumPy `round`: half to even, then truncate toward zero.
pub fn round_half_even(x: f64) -> i64 {
    if !x.is_finite() {
        return 0;
    }
    x.round_ties_even() as i64
}

pub fn mean_square(x: &[f64]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    let mut acc = 0.0;
    for s in x {
        acc += s * s;
    }
    acc / x.len() as f64
}

pub fn max_abs(x: &[f64]) -> f64 {
    let mut m = 0.0f64;
    for s in x {
        m = m.max(s.abs());
    }
    m
}

pub fn pearson(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() || a.len() < 2 {
        return f64::NAN;
    }
    let n = a.len() as f64;
    let mut ma = 0.0;
    let mut mb = 0.0;
    for i in 0..a.len() {
        ma += a[i];
        mb += b[i];
    }
    ma /= n;
    mb /= n;
    let mut num = 0.0;
    let mut da = 0.0;
    let mut db = 0.0;
    for i in 0..a.len() {
        let xa = a[i] - ma;
        let xb = b[i] - mb;
        num += xa * xb;
        da += xa * xa;
        db += xb * xb;
    }
    if da <= 0.0 || db <= 0.0 {
        f64::NAN
    } else {
        num / (da.sqrt() * db.sqrt())
    }
}

pub fn percentile_report(xs: &[f64]) -> Value {
    let finite: Vec<f64> = xs.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return Value::Null;
    }
    let max = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    serde_json::json!({
        "p10": json_num(percentile_linear(&finite, 10.0)),
        "p50": json_num(percentile_linear(&finite, 50.0)),
        "p90": json_num(percentile_linear(&finite, 90.0)),
        "max": json_num(max),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numpy_linear_percentile_examples() {
        let a = [1.0, 2.0, 3.0, 4.0, 10.0];
        assert!((percentile_linear(&a, 95.0) - 8.8).abs() < 1e-12);
        assert!((percentile_linear(&a, 10.0) - 1.4).abs() < 1e-12);
        assert!((percentile_linear(&a, 85.0) - 6.4).abs() < 1e-9);
    }

    #[test]
    fn floor_pow2_matches_bit_length() {
        assert_eq!(floor_pow2(1), 1);
        assert_eq!(floor_pow2(512), 512);
        assert_eq!(floor_pow2(1000), 512);
        assert_eq!(floor_pow2(32768), 32768);
    }
}
