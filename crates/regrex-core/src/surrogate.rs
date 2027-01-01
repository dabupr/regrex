//! A smooth model of the target, used to ask "what if" questions the rows
//! cannot answer directly: what would the target be with `x` from one row and
//! `y` from another? That is how [`crate::decompose`] tests whether a formula
//! splits into smaller pieces.
//!
//! The model is kernel ridge regression (the mean of a Gaussian process) with
//! a Gaussian kernel on standardised inputs. Its width and regularisation are
//! picked on held-out rows from a small fixed grid, so the result is
//! deterministic.

/// Rows used to fit the model at most. The fit costs the cube of this.
const MAX_ROWS: usize = 500;
/// Kernel widths tried, times `sqrt(d) / 2` on standardised inputs.
const WIDTHS: [f64; 8] = [0.7, 1.0, 1.4, 2.0, 2.8, 4.0, 5.6, 8.0];
/// Regularisations tried (on a target scaled to unit variance).
const RIDGES: [f64; 4] = [1e-10, 1e-8, 1e-6, 1e-4];
/// Stronger ones also tried on noisy data, where the best ridge is about the
/// share of the variance that is noise.
const NOISY_RIDGES: [f64; 2] = [1e-3, 1e-2];

/// Above this cross-validated error (normalised), the model is too rough
/// to measure noise.
const NOISE_GATE: f64 = 2e-2;
/// Normalised noise below this is rounding, not noise.
const MIN_NOISE: f64 = 1e-10;

/// A fitted smooth model of `y = f(x)`.
#[derive(Debug, Clone)]
pub struct Surrogate {
    x_mean: Vec<f64>,
    x_scale: Vec<f64>,
    y_mean: f64,
    y_scale: f64,
    width: f64,
    /// Standardised training rows, row-major (`n * d`).
    rows: Vec<f64>,
    weights: Vec<f64>,
    d: usize,
    /// Inputs modelled by their logarithm.
    log_inputs: Vec<bool>,
    /// The sign of the target when its logarithm is modelled.
    log_target: Option<f64>,
    /// Mean squared error on held-out rows, divided by the variance of the
    /// target: 0 is perfect, 1 is no better than the mean.
    pub holdout_nmse: f64,
    /// Five-fold cross-validated error (normalised like `holdout_nmse`);
    /// `NaN` unless fitted by [`Surrogate::fit_measuring_noise`].
    pub cv_nmse: f64,
    /// The same, with each fold trained on half as many rows.
    pub cv_half_nmse: f64,
    /// Variance of the target on the rows modelled.
    pub target_variance: f64,
}

impl Surrogate {
    /// Fits the model to columns `inputs` and `target` (all the same length).
    /// Returns `None` when there are too few rows or the target is constant.
    ///
    /// When the target keeps one sign, a second model of `ln |y|` on the
    /// logarithms of the positive inputs is fitted too, and the one that
    /// predicts held-out rows better is kept: products of powers, which span
    /// orders of magnitude, are flat in log space.
    pub fn fit(inputs: &[Vec<f64>], target: &[f64]) -> Option<Surrogate> {
        Self::fit_inner(inputs, target, false, false)
    }

    /// [`Surrogate::fit`] for data known to be noisy: stronger
    /// regularisations are tried too.
    pub fn fit_noisy(inputs: &[Vec<f64>], target: &[f64]) -> Option<Surrogate> {
        Self::fit_inner(inputs, target, true, false)
    }

    /// [`Surrogate::fit`], also measuring the noise on the target (see
    /// [`Surrogate::noise_variance`]): the stronger regularisations of
    /// [`Surrogate::fit_noisy`] are tried, and ten more fits measure it.
    pub fn fit_measuring_noise(inputs: &[Vec<f64>], target: &[f64]) -> Option<Surrogate> {
        Self::fit_inner(inputs, target, true, true)
    }

    fn fit_inner(
        inputs: &[Vec<f64>],
        target: &[f64],
        noisy: bool,
        noise: bool,
    ) -> Option<Surrogate> {
        let opts = (noisy, noise);
        let plain = Self::fit_with(inputs, target, vec![false; inputs.len()], None, opts);
        let sign = if target.iter().all(|&v| v > 0.0) {
            Some(1.0)
        } else if target.iter().all(|&v| v < 0.0) {
            Some(-1.0)
        } else {
            None
        };
        let Some(sign) = sign else {
            return plain;
        };
        let log_inputs = inputs.iter().map(|c| c.iter().all(|&v| v > 0.0)).collect();
        let logged = Self::fit_with(inputs, target, log_inputs, Some(sign), opts);
        match (plain, logged) {
            (Some(a), Some(b)) => Some(if b.holdout_nmse < a.holdout_nmse {
                b
            } else {
                a
            }),
            (a, b) => a.or(b),
        }
    }

    fn fit_with(
        inputs: &[Vec<f64>],
        target: &[f64],
        log_inputs: Vec<bool>,
        log_target: Option<f64>,
        (noisy, measure_noise): (bool, bool),
    ) -> Option<Surrogate> {
        let n_all = target.len();
        let d = inputs.len();
        if d == 0 || n_all < 20 {
            return None;
        }
        let pick: Vec<usize> = if n_all <= MAX_ROWS {
            (0..n_all).collect()
        } else {
            (0..MAX_ROWS).map(|i| i * n_all / MAX_ROWS).collect()
        };
        let n = pick.len();
        let tx = |j: usize, v: f64| if log_inputs[j] { v.ln() } else { v };
        let ty = |v: f64| {
            if log_target.is_some() {
                v.abs().ln()
            } else {
                v
            }
        };
        let stats = |v: &dyn Fn(usize) -> f64| {
            let m = pick.iter().map(|&i| v(i)).sum::<f64>() / n as f64;
            let var = pick.iter().map(|&i| (v(i) - m).powi(2)).sum::<f64>() / n as f64;
            (m, var.sqrt())
        };
        let (y_mean, y_scale) = stats(&|i| ty(target[i]));
        if !(y_scale > 0.0 && y_scale.is_finite()) {
            return None;
        }
        let mut x_mean = Vec::with_capacity(d);
        let mut x_scale = Vec::with_capacity(d);
        for (j, c) in inputs.iter().enumerate() {
            let (m, s) = stats(&|i| tx(j, c[i]));
            x_mean.push(m);
            x_scale.push(if s > 0.0 && s.is_finite() { s } else { 1.0 });
        }
        let mut rows = Vec::with_capacity(n * d);
        for &r in &pick {
            for j in 0..d {
                rows.push((tx(j, inputs[j][r]) - x_mean[j]) / x_scale[j]);
            }
        }
        let t: Vec<f64> = pick
            .iter()
            .map(|&i| (ty(target[i]) - y_mean) / y_scale)
            .collect();
        if rows.iter().chain(&t).any(|v| !v.is_finite()) {
            return None;
        }
        // Back to the target's own scale, to compare both kinds of model.
        let back = |v: f64| {
            let v = v * y_scale + y_mean;
            match log_target {
                Some(sign) => sign * v.exp(),
                None => v,
            }
        };
        let y_var = {
            let m = pick.iter().map(|&i| target[i]).sum::<f64>() / n as f64;
            pick.iter().map(|&i| (target[i] - m).powi(2)).sum::<f64>() / n as f64
        };
        if y_var.is_nan() || y_var <= 0.0 {
            return None;
        }

        // Every fifth row is held out to choose the width and the ridge.
        let held: Vec<usize> = (0..n).filter(|i| i % 5 == 4).collect();
        let kept: Vec<usize> = (0..n).filter(|i| i % 5 != 4).collect();
        let sub = |idx: &[usize]| -> Vec<f64> {
            idx.iter()
                .flat_map(|&i| rows[i * d..(i + 1) * d].iter().copied())
                .collect()
        };
        let (train, valid) = (sub(&kept), sub(&held));
        let t_train: Vec<f64> = kept.iter().map(|&i| t[i]).collect();
        let y_valid: Vec<f64> = held.iter().map(|&i| target[pick[i]]).collect();
        let base = (d as f64).sqrt() / 2.0;
        let grid: Vec<(f64, f64)> = WIDTHS
            .iter()
            .flat_map(|&w| {
                let strong: &[f64] = if noisy { &NOISY_RIDGES } else { &[] };
                RIDGES.iter().chain(strong).map(move |&r| (w * base, r))
            })
            .collect();
        let try_one = |&(width, ridge): &(f64, f64)| -> Option<(f64, f64, f64)> {
            let w = fit_weights(&train, &t_train, d, width, ridge)?;
            let mut sse = 0.0;
            for (k, yv) in y_valid.iter().enumerate() {
                let p = back(predict_std(
                    &train,
                    &w,
                    d,
                    width,
                    &valid[k * d..(k + 1) * d],
                ));
                sse += (p - yv).powi(2);
            }
            let e = sse / y_valid.len().max(1) as f64 / y_var;
            e.is_finite().then_some((e, width, ridge))
        };
        #[cfg(feature = "parallel")]
        let tried: Vec<Option<(f64, f64, f64)>> = {
            use rayon::prelude::*;
            grid.par_iter().map(try_one).collect()
        };
        #[cfg(not(feature = "parallel"))]
        let tried: Vec<Option<(f64, f64, f64)>> = grid.iter().map(try_one).collect();
        let (holdout_nmse, width, ridge) = tried
            .into_iter()
            .flatten()
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let weights = fit_weights(&rows, &t, d, width, ridge)?;
        // Five-fold errors with these settings, on all the training rows and
        // on half of them: see `Surrogate::noise_nmse`.
        let cross = |half: bool| -> f64 {
            let fold = |f: usize| -> Option<f64> {
                let train_idx: Vec<usize> = (0..n)
                    .filter(|i| i % 5 != f)
                    .enumerate()
                    .filter(|(k, _)| !half || k % 2 == 0)
                    .map(|(_, i)| i)
                    .collect();
                let valid_idx: Vec<usize> = (0..n).filter(|i| i % 5 == f).collect();
                let train = sub(&train_idx);
                let tt: Vec<f64> = train_idx.iter().map(|&i| t[i]).collect();
                let w = fit_weights(&train, &tt, d, width, ridge)?;
                Some(
                    valid_idx
                        .iter()
                        .map(|&i| {
                            let p =
                                back(predict_std(&train, &w, d, width, &rows[i * d..(i + 1) * d]));
                            (p - target[pick[i]]).powi(2)
                        })
                        .sum(),
                )
            };
            #[cfg(feature = "parallel")]
            let sums: Vec<Option<f64>> = {
                use rayon::prelude::*;
                (0..5).into_par_iter().map(fold).collect()
            };
            #[cfg(not(feature = "parallel"))]
            let sums: Vec<Option<f64>> = (0..5).map(fold).collect();
            let total: Option<f64> = sums.into_iter().sum();
            total.map_or(f64::INFINITY, |s| s / n as f64 / y_var)
        };
        let (cv_nmse, cv_half_nmse) = if measure_noise {
            (cross(false), cross(true))
        } else {
            (f64::NAN, f64::NAN)
        };
        Some(Surrogate {
            x_mean,
            x_scale,
            y_mean,
            y_scale,
            width,
            rows,
            weights,
            d,
            log_inputs,
            log_target,
            holdout_nmse,
            cv_nmse,
            cv_half_nmse,
            target_variance: y_var,
        })
    }

    /// The variance of the noise on the target, estimated from how the
    /// model's error changes with the number of rows it learns from; 0 when
    /// the data looks exact or the model is too rough to tell.
    ///
    /// The cross-validated error is the noise plus the model's own error,
    /// and only the latter shrinks with more rows: about halved when the
    /// rows are doubled (and much more on smooth exact data). So
    /// `2 * cv - cv_half` measures the noise. When the half-size error is
    /// more than 1.75 times the full one, the model's error dominates and
    /// nothing is claimed.
    pub fn noise_variance(&self) -> f64 {
        let (cv, half) = (self.cv_nmse, self.cv_half_nmse);
        if !(cv.is_finite() && half.is_finite()) || cv <= 0.0 || cv > NOISE_GATE {
            return 0.0;
        }
        let noise = 2.0 * cv - half;
        if noise < 0.25 * cv || noise < MIN_NOISE {
            return 0.0;
        }
        noise * self.target_variance
    }

    /// The model's value at one point (one value per input).
    pub fn predict(&self, x: &[f64]) -> f64 {
        let q: Vec<f64> = (0..self.d)
            .map(|j| {
                let v = if self.log_inputs[j] { x[j].ln() } else { x[j] };
                (v - self.x_mean[j]) / self.x_scale[j]
            })
            .collect();
        let v = predict_std(&self.rows, &self.weights, self.d, self.width, &q) * self.y_scale
            + self.y_mean;
        match self.log_target {
            Some(sign) => sign * v.exp(),
            None => v,
        }
    }
}

fn kernel(a: &[f64], b: &[f64], width: f64) -> f64 {
    let d2: f64 = a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum();
    (-d2 / (2.0 * width * width)).exp()
}

fn predict_std(rows: &[f64], weights: &[f64], d: usize, width: f64, q: &[f64]) -> f64 {
    weights
        .iter()
        .enumerate()
        .map(|(i, w)| w * kernel(&rows[i * d..(i + 1) * d], q, width))
        .sum()
}

/// Solves `(K + ridge·I) w = t` by Cholesky.
fn fit_weights(rows: &[f64], t: &[f64], d: usize, width: f64, ridge: f64) -> Option<Vec<f64>> {
    let n = t.len();
    let mut k = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let v = kernel(&rows[i * d..(i + 1) * d], &rows[j * d..(j + 1) * d], width);
            k[i * n + j] = v;
            k[j * n + i] = v;
        }
        k[i * n + i] += ridge;
    }
    cholesky(&mut k, n)?;
    Some(cholesky_solve(&k, n, t))
}

/// In-place Cholesky factorisation of a symmetric positive definite matrix
/// (lower triangle). Returns `None` if it is not positive definite.
fn cholesky(a: &mut [f64], n: usize) -> Option<()> {
    for j in 0..n {
        let rj: Vec<f64> = a[j * n..j * n + j].to_vec();
        let s = a[j * n + j] - rj.iter().map(|x| x * x).sum::<f64>();
        if s.is_nan() || s <= 0.0 {
            return None;
        }
        let diag = s.sqrt();
        a[j * n + j] = diag;
        // Below the diagonal: a[i][j] = (a[i][j] - Σ a[i][k] a[j][k]) / a[j][j].
        // Four rows at a time: each sum still adds its terms in order, so
        // the result is the same, but the four run side by side.
        let mut i = j + 1;
        while i + 4 <= n {
            let (r0, r1, r2, r3) = (
                &a[i * n..i * n + j],
                &a[(i + 1) * n..(i + 1) * n + j],
                &a[(i + 2) * n..(i + 2) * n + j],
                &a[(i + 3) * n..(i + 3) * n + j],
            );
            // From -0.0, as `Iterator::sum` starts.
            let (mut d0, mut d1, mut d2, mut d3) = (-0.0, -0.0, -0.0, -0.0);
            for k in 0..j {
                let y = rj[k];
                d0 += r0[k] * y;
                d1 += r1[k] * y;
                d2 += r2[k] * y;
                d3 += r3[k] * y;
            }
            for (o, d) in [d0, d1, d2, d3].into_iter().enumerate() {
                let at = (i + o) * n + j;
                a[at] = (a[at] - d) / diag;
            }
            i += 4;
        }
        for i in i..n {
            let row_i = &mut a[i * n..i * n + n];
            let dot: f64 = row_i[..j].iter().zip(&rj).map(|(x, y)| x * y).sum();
            row_i[j] = (row_i[j] - dot) / diag;
        }
    }
    Some(())
}

fn cholesky_solve(l: &[f64], n: usize, b: &[f64]) -> Vec<f64> {
    // L z = b
    let mut z = b.to_vec();
    for i in 0..n {
        let s: f64 = (0..i).map(|k| l[i * n + k] * z[k]).sum();
        z[i] = (z[i] - s) / l[i * n + i];
    }
    // Lᵀ x = z
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|k| l[k * n + i] * z[k]).sum();
        z[i] = (z[i] - s) / l[i * n + i];
    }
    z
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_a_smooth_function() {
        let n = 300;
        let x: Vec<f64> = (0..n)
            .map(|i| 1.0 + 4.0 * ((i * 37 % n) as f64) / n as f64)
            .collect();
        let z: Vec<f64> = (0..n)
            .map(|i| 1.0 + 4.0 * ((i * 91 % n) as f64) / n as f64)
            .collect();
        let y: Vec<f64> = x.iter().zip(&z).map(|(a, b)| a * b.sin()).collect();
        let s = Surrogate::fit(&[x, z], &y).unwrap();
        assert!(s.holdout_nmse < 1e-3, "{}", s.holdout_nmse);
        assert!((s.predict(&[2.5, 2.0]) - 2.5 * 2.0f64.sin()).abs() < 0.05);
    }
}
