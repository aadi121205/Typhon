//! A small damped least squares solver with bounds, for the compass fit.

/// Minimise the sum of the lengths of consecutive `group` residuals (a robust norm) over `x`, kept within `bounds`.
/// `eval` fills the residual vector, whose length must not change. Returns the final cost (mean group length) or `None`
/// when cancelled.
pub(crate) fn fit(
    x: &mut [f64],
    bounds: &[(f64, f64)],
    group: usize,
    residual_count: usize,
    eval: impl Fn(&[f64], &mut [f64]),
    cancelled: &dyn Fn() -> bool,
) -> Option<f64> {
    let n = x.len();
    let cost = |r: &[f64]| {
        r.chunks(group)
            .map(|g| g.iter().map(|v| v * v).sum::<f64>().sqrt())
            .sum::<f64>()
            / (r.len() / group).max(1) as f64
    };
    for (v, b) in x.iter_mut().zip(bounds) {
        *v = v.clamp(b.0, b.1);
    }
    let mut r = vec![0.0; residual_count];
    let mut trial = vec![0.0; residual_count];
    let mut jac = vec![0.0; residual_count * n];
    eval(x, &mut r);
    let mut best = cost(&r);
    let mut damping = 1e-3;
    for _ in 0..150 {
        if cancelled() {
            return None;
        }
        // Reweighting turns least squares into a sum of lengths.
        let weights: Vec<f64> = r
            .chunks(group)
            .map(|g| 1.0 / g.iter().map(|v| v * v).sum::<f64>().sqrt().max(0.5))
            .collect();
        for j in 0..n {
            let step = 1e-6 * x[j].abs().max(1.0);
            let mut moved = x.to_vec();
            moved[j] += step;
            eval(&moved, &mut trial);
            for i in 0..residual_count {
                jac[i * n + j] = (trial[i] - r[i]) / step;
            }
        }
        let mut a = vec![0.0; n * n];
        let mut g = vec![0.0; n];
        for i in 0..residual_count {
            let w = weights[i / group];
            let row = &jac[i * n..i * n + n];
            for j in 0..n {
                g[j] += w * row[j] * r[i];
                for k in j..n {
                    a[j * n + k] += w * row[j] * row[k];
                }
            }
        }
        for j in 0..n {
            for k in 0..j {
                a[j * n + k] = a[k * n + j];
            }
        }
        let mut improved = false;
        while damping < 1e9 {
            let mut m = a.clone();
            for j in 0..n {
                m[j * n + j] += damping * a[j * n + j].max(1e-9);
            }
            let mut d: Vec<f64> = g.iter().map(|v| -v).collect();
            if !cholesky_solve(&mut m, &mut d) {
                damping *= 10.0;
                continue;
            }
            let moved: Vec<f64> = x
                .iter()
                .zip(&d)
                .zip(bounds)
                .map(|((v, d), b)| (v + d).clamp(b.0, b.1))
                .collect();
            eval(&moved, &mut trial);
            let c = cost(&trial);
            if c < best {
                improved = best - c > best * 1e-7;
                x.copy_from_slice(&moved);
                std::mem::swap(&mut r, &mut trial);
                best = c;
                damping = (damping / 10.0).max(1e-7);
                break;
            }
            damping *= 10.0;
        }
        if !improved {
            break;
        }
    }
    Some(best)
}

/// Solve `a x = b` for a symmetric positive definite `a`, leaving `x` in `b`.
pub(crate) fn cholesky_solve(a: &mut [f64], b: &mut [f64]) -> bool {
    let n = b.len();
    for i in 0..n {
        for j in 0..=i {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if s <= 0.0 || !s.is_finite() {
                    return false;
                }
                a[i * n + i] = s.sqrt();
            } else {
                a[i * n + j] = s / a[j * n + j];
            }
        }
    }
    for i in 0..n {
        let s: f64 = (0..i).map(|k| a[i * n + k] * b[k]).sum();
        b[i] = (b[i] - s) / a[i * n + i];
    }
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|k| a[k * n + i] * b[k]).sum();
        b[i] = (b[i] - s) / a[i * n + i];
    }
    true
}
