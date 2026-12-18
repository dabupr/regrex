//! Approximate trends for columns with no formula (#195).
//!
//! Most measured tables have no computed column: their columns are related
//! by nature, not by a calculation (a penguin's mass and its flipper
//! length). A scan then finds no formula, yet a strong simple relation is
//! worth telling. A trend is the best of a few simple shapes (a line in
//! one or two inputs, a power law, a logarithm), fitted on three rows in
//! four and judged on the fourth, and reported only when it explains much
//! of the column there. It is never a formula: it is said apart, with how
//! much it explains and its typical error.

use crate::scan::{DerivedColumn, Table};

/// A simple approximate relation of one column with one or two others.
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    /// The column.
    pub target: usize,
    /// The columns it follows, in the order of the formula.
    pub inputs: Vec<usize>,
    /// The shape and its constants.
    pub shape: Shape,
    /// Share of the column's variation it explains on the held-out rows
    /// (R², from 0 to 1).
    pub r2: f64,
    /// Median absolute error on the held-out rows, in the column's units.
    pub typical_error: f64,
    /// Rows it was fitted and judged on.
    pub rows: usize,
}

/// The shapes a trend may take, with their constants `a`, `b`, `c`.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum Shape {
    /// `a + b * x`
    Line { a: f64, b: f64 },
    /// `a + b * x + c * z`
    Plane { a: f64, b: f64, c: f64 },
    /// `a * x^b`, for positive values.
    Power { a: f64, b: f64 },
    /// `a + b * log(x)`, for positive inputs.
    Log { a: f64, b: f64 },
}

/// Share of the variation a trend must explain on the held-out rows.
pub const MIN_R2: f64 = 0.4;
/// How much more a second input must explain to be added.
const MIN_GAIN: f64 = 0.05;
/// Rows (with no missing value) a trend needs.
const MIN_ROWS: usize = 30;
/// Different values a column needs to be a measurement rather than a code
/// or a category.
const MIN_DISTINCT: usize = 10;
/// Rows used at most, spread over the file, so a large file stays fast.
const MAX_ROWS: usize = 20_000;
/// Inputs tried per column, the most correlated first.
const MAX_INPUTS: usize = 6;

impl Trend {
    /// The trend written with column names and 3 significant digits:
    /// `body_mass_g ≈ 49.7 * flipper_length_mm - 5780`.
    pub fn text(&self, names: &[String]) -> String {
        format!("{} ≈ {}", names[self.target], self.formula(names))
    }

    /// The right-hand side alone.
    pub fn formula(&self, names: &[String]) -> String {
        let x = &names[self.inputs[0]];
        match self.shape {
            Shape::Line { a, b } => format!("{}{}", term(b, x, true), constant(a)),
            Shape::Plane { a, b, c } => format!(
                "{}{}{}",
                term(b, x, true),
                term(c, &names[self.inputs[1]], false),
                constant(a)
            ),
            Shape::Power { a, b } => format!("{} * {x}^{}", sig(a), sig(b)),
            Shape::Log { a, b } => {
                format!("{}{}", term(b, &format!("log({x})"), true), constant(a))
            }
        }
    }

    /// The trend's value for one row of input values.
    pub fn eval(&self, x: f64, z: f64) -> f64 {
        match self.shape {
            Shape::Line { a, b } => a + b * x,
            Shape::Plane { a, b, c } => a + b * x + c * z,
            Shape::Power { a, b } => a * x.powf(b),
            Shape::Log { a, b } => a + b * x.ln(),
        }
    }
}

fn sig(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return crate::expr::format_number(v);
    }
    let digits = 3 - 1 - v.abs().log10().floor() as i32;
    let scale = 10f64.powi(digits);
    crate::expr::format_number((v * scale).round() / scale)
}

fn term(coefficient: f64, x: &str, first: bool) -> String {
    let c = sig(coefficient.abs());
    let sign = match (first, coefficient < 0.0) {
        (true, false) => String::new(),
        (true, true) => "-".to_string(),
        (false, false) => " + ".to_string(),
        (false, true) => " - ".to_string(),
    };
    if c == "1" {
        format!("{sign}{x}")
    } else {
        format!("{sign}{c} * {x}")
    }
}

fn constant(a: f64) -> String {
    let s = sig(a.abs());
    if s == "0" {
        String::new()
    } else if a < 0.0 {
        format!(" - {s}")
    } else {
        format!(" + {s}")
    }
}

/// Whether a column holds measurements: numbers that are not labels, dates
/// or a handful of codes.
fn is_measurement(table: &Table, c: usize) -> bool {
    if table.labels.get(c).is_some_and(Option::is_some)
        || table.timestamps.get(c).copied().unwrap_or(false)
    {
        return false;
    }
    let mut values: Vec<f64> = table.columns[c]
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .take(MAX_ROWS)
        .collect();
    values.sort_by(f64::total_cmp);
    values.dedup();
    values.len() >= MIN_DISTINCT
}

/// The trends of the measurement columns that have no formula in
/// `derived`, at most one per column, in column order.
pub fn trends(table: &Table, derived: &[DerivedColumn]) -> Vec<Trend> {
    // Identifiers, orders (a row number, a timestamp) and group keys grow
    // with the rows, not with what is measured.
    let profile = crate::profile::profile(table);
    let measured = |c: usize| profile.role(c) == Some(crate::profile::Role::Measurement);
    // A column computed from a row number or an identifier is one too
    // (`id = 1 + row div 3`).
    let counter = |c: usize| {
        derived
            .iter()
            .any(|d| d.target == c && d.inputs.iter().any(|&i| !measured(i)))
    };
    let measurements: Vec<usize> = (0..table.columns.len())
        .filter(|&c| measured(c) && !counter(c))
        .filter(|&c| is_measurement(table, c))
        .collect();
    let all = measurements
        .iter()
        .copied()
        .filter(|&t| !derived.iter().any(|d| d.target == t))
        .filter_map(|t| {
            // A column computed from the target is related to it by that
            // formula already (`vat = 0.21 * net` is no trend of net).
            let inputs: Vec<usize> = measurements
                .iter()
                .copied()
                .filter(|&c| {
                    !derived
                        .iter()
                        .any(|d| d.target == c && d.inputs.contains(&t))
                })
                .collect();
            best_trend(table, t, &inputs)
        })
        .collect();
    once_per_pair(all)
}

/// Says each relation once: of `x ≈ f(y)` and `y ≈ g(x)`, keeps the one
/// that explains more (the first on a tie).
fn once_per_pair(all: Vec<Trend>) -> Vec<Trend> {
    let reversed = |a: &Trend, b: &Trend| {
        a.inputs.len() == 1
            && b.inputs.len() == 1
            && a.inputs[0] == b.target
            && b.inputs[0] == a.target
    };
    all.iter()
        .filter(|a| {
            !all.iter()
                .any(|b| reversed(a, b) && (b.r2 > a.r2 || (b.r2 == a.r2 && b.target < a.target)))
        })
        .cloned()
        .collect()
}

/// Rows with every value of `columns` present, spread over the file.
fn rows_with(table: &Table, columns: &[usize]) -> Vec<usize> {
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| columns.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    if rows.len() <= MAX_ROWS {
        return rows;
    }
    (0..MAX_ROWS)
        .map(|i| rows[i * rows.len() / MAX_ROWS])
        .collect()
}

fn correlation(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        sxy += (a - mx) * (b - my);
        sxx += (a - mx) * (a - mx);
        syy += (b - my) * (b - my);
    }
    if sxx <= 0.0 || syy <= 0.0 {
        0.0
    } else {
        sxy / (sxx * syy).sqrt()
    }
}

/// Held-out rows: every fourth one.
fn held_out(i: usize) -> bool {
    i % 4 == 3
}

/// Least squares `y ≈ a + Σ b_k x_k` on the training rows. `None` when the
/// inputs are collinear.
fn fit_linear(xs: &[&[f64]], y: &[f64]) -> Option<Vec<f64>> {
    let k = xs.len() + 1;
    let mut m = vec![vec![0.0; k + 1]; k];
    let mut row = vec![0.0; k];
    for i in (0..y.len()).filter(|&i| !held_out(i)) {
        row[0] = 1.0;
        for (j, x) in xs.iter().enumerate() {
            row[j + 1] = x[i];
        }
        for p in 0..k {
            for q in 0..k {
                m[p][q] += row[p] * row[q];
            }
            m[p][k] += row[p] * y[i];
        }
    }
    // Gauss-Jordan with partial pivoting on this tiny system.
    for col in 0..k {
        let pivot = (col..k).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))?;
        if m[pivot][col].abs() < 1e-300 {
            return None;
        }
        m.swap(col, pivot);
        let pivot_row = m[col].clone();
        for (r, row) in m.iter_mut().enumerate() {
            if r != col {
                let f = row[col] / pivot_row[col];
                for (v, p) in row.iter_mut().zip(&pivot_row).skip(col) {
                    *v -= f * p;
                }
            }
        }
    }
    let coefficients: Vec<f64> = (0..k).map(|p| m[p][k] / m[p][p]).collect();
    coefficients
        .iter()
        .all(|c| c.is_finite())
        .then_some(coefficients)
}

/// R² and median absolute error of `predicted` on the held-out rows.
fn judge(predicted: &[f64], y: &[f64]) -> Option<(f64, f64)> {
    let test: Vec<usize> = (0..y.len()).filter(|&i| held_out(i)).collect();
    if test.len() < MIN_ROWS / 4 || test.iter().any(|&i| !predicted[i].is_finite()) {
        return None;
    }
    let mean = test.iter().map(|&i| y[i]).sum::<f64>() / test.len() as f64;
    let sst: f64 = test.iter().map(|&i| (y[i] - mean).powi(2)).sum();
    if sst <= 0.0 {
        return None;
    }
    let sse: f64 = test.iter().map(|&i| (y[i] - predicted[i]).powi(2)).sum();
    let mut errors: Vec<f64> = test.iter().map(|&i| (y[i] - predicted[i]).abs()).collect();
    errors.sort_by(f64::total_cmp);
    Some((1.0 - sse / sst, errors[errors.len() / 2]))
}

/// The best single-input shape of `y` in `x`.
fn best_single(x: &[f64], y: &[f64]) -> Option<(Shape, f64, f64)> {
    let mut best: Option<(Shape, f64, f64)> = None;
    let mut consider = |shape: Shape, predicted: Vec<f64>| {
        if let Some((r2, err)) = judge(&predicted, y) {
            if best.as_ref().is_none_or(|b| r2 > b.1) {
                best = Some((shape, r2, err));
            }
        }
    };
    if let Some(c) = fit_linear(&[x], y) {
        let shape = Shape::Line { a: c[0], b: c[1] };
        consider(shape, x.iter().map(|v| c[0] + c[1] * v).collect());
    }
    if x.iter().all(|&v| v > 0.0) {
        let lx: Vec<f64> = x.iter().map(|v| v.ln()).collect();
        if let Some(c) = fit_linear(&[&lx], y) {
            let shape = Shape::Log { a: c[0], b: c[1] };
            consider(shape, lx.iter().map(|v| c[0] + c[1] * v).collect());
        }
        if y.iter().all(|&v| v > 0.0) {
            let ly: Vec<f64> = y.iter().map(|v| v.ln()).collect();
            if let Some(c) = fit_linear(&[&lx], &ly) {
                let shape = Shape::Power {
                    a: c[0].exp(),
                    b: c[1],
                };
                consider(shape, x.iter().map(|v| c[0].exp() * v.powf(c[1])).collect());
            }
        }
    }
    best
}

fn best_trend(table: &Table, target: usize, measurements: &[usize]) -> Option<Trend> {
    // The inputs most correlated with the target, on their shared rows.
    let mut ranked: Vec<(usize, f64)> = measurements
        .iter()
        .copied()
        .filter(|&c| c != target)
        .filter_map(|c| {
            let rows = rows_with(table, &[target, c]);
            if rows.len() < MIN_ROWS {
                return None;
            }
            let x: Vec<f64> = rows.iter().map(|&r| table.columns[c][r]).collect();
            let y: Vec<f64> = rows.iter().map(|&r| table.columns[target][r]).collect();
            Some((c, correlation(&x, &y).abs()))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.truncate(MAX_INPUTS);

    let mut best: Option<Trend> = None;
    for &(c, _) in &ranked {
        let rows = rows_with(table, &[target, c]);
        let x: Vec<f64> = rows.iter().map(|&r| table.columns[c][r]).collect();
        let y: Vec<f64> = rows.iter().map(|&r| table.columns[target][r]).collect();
        if let Some((shape, r2, err)) = best_single(&x, &y) {
            if best.as_ref().is_none_or(|b| r2 > b.r2) {
                best = Some(Trend {
                    target,
                    inputs: vec![c],
                    shape,
                    r2,
                    typical_error: err,
                    rows: rows.len(),
                });
            }
        }
    }
    let single = best.clone()?;
    // A second input, in a plane, when it adds clearly.
    let first = single.inputs[0];
    let base_r2 = single.r2;
    for &(c, _) in &ranked {
        if c == first {
            continue;
        }
        let rows = rows_with(table, &[target, first, c]);
        if rows.len() < MIN_ROWS {
            continue;
        }
        let x: Vec<f64> = rows.iter().map(|&r| table.columns[first][r]).collect();
        let z: Vec<f64> = rows.iter().map(|&r| table.columns[c][r]).collect();
        let y: Vec<f64> = rows.iter().map(|&r| table.columns[target][r]).collect();
        let Some(k) = fit_linear(&[&x, &z], &y) else {
            continue;
        };
        let predicted: Vec<f64> = (0..y.len())
            .map(|i| k[0] + k[1] * x[i] + k[2] * z[i])
            .collect();
        if let Some((r2, err)) = judge(&predicted, &y) {
            if r2 >= base_r2 + MIN_GAIN && best.as_ref().is_some_and(|b| r2 > b.r2) {
                best = Some(Trend {
                    target,
                    inputs: vec![first, c],
                    shape: Shape::Plane {
                        a: k[0],
                        b: k[1],
                        c: k[2],
                    },
                    r2,
                    typical_error: err,
                    rows: rows.len(),
                });
            }
        }
    }
    best.filter(|t| t.r2 >= MIN_R2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(names: &[&str], columns: Vec<Vec<f64>>) -> Table {
        let n = names.len();
        Table {
            names: names.iter().map(|s| s.to_string()).collect(),
            columns,
            decimals: vec![None; n],
            units: vec![None; n],
            timestamps: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// A deterministic wobble in [-1, 1].
    fn noise(i: usize) -> f64 {
        ((i * 7919 % 1000) as f64 / 500.0) - 1.0
    }

    /// Values spread with no regular step, so they read as measurements.
    fn spread(i: usize, low: f64, width: f64) -> f64 {
        low + width * ((i * i * 7919 + 13) % 997) as f64 / 997.0
    }

    #[test]
    fn a_noisy_line_is_a_trend_with_its_error() {
        let x: Vec<f64> = (0..200).map(|i| spread(i, 170.0, 60.0)).collect();
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, v)| 50.0 * v - 5800.0 + 300.0 * noise(i))
            .collect();
        let t = table(&["flipper", "mass"], vec![x, y]);
        let found = trends(&t, &[]);
        assert_eq!(
            found.len(),
            1,
            "said once, not as mass from flipper and back: {found:?}"
        );
        let mass = &found[0];
        assert!(mass.r2 > 0.6, "{mass:?}");
        let text = mass.text(&t.names);
        assert!(
            text.starts_with("mass ≈ 49.")
                || text.starts_with("mass ≈ 50")
                || text.starts_with("flipper ≈ 0.0"),
            "{text}"
        );
    }

    #[test]
    fn unrelated_columns_give_no_trend() {
        let x: Vec<f64> = (0..200).map(|i| spread(i, 0.0, 100.0)).collect();
        let y: Vec<f64> = (0..200).map(|i| spread(i * 31 + 5, 0.0, 100.0)).collect();
        assert!(trends(&table(&["a", "b"], vec![x, y]), &[]).is_empty());
    }

    #[test]
    fn a_power_law_is_found_as_one() {
        let x: Vec<f64> = (0..120).map(|i| spread(i, 1.0, 50.0)).collect();
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, v)| 3.0 * v.powf(1.5) * (1.0 + 0.05 * noise(i)))
            .collect();
        let t = table(&["a", "p"], vec![x, y]);
        let found = trends(&t, &[]);
        // Said once, either way round: p ≈ 3 * a^1.5 or a ≈ 0.48 * p^0.667.
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(matches!(found[0].shape, Shape::Power { .. }), "{found:?}");
        let text = found[0].text(&t.names);
        assert!(
            text.ends_with(" * a^1.5") || text.contains(" * p^0.66"),
            "{text}"
        );
    }

    #[test]
    fn codes_and_few_valued_columns_are_left_out() {
        let x: Vec<f64> = (0..100).map(|i| (i % 3) as f64).collect();
        let y: Vec<f64> = x.iter().map(|v| 2.0 * v + 1.0).collect();
        assert!(trends(&table(&["k", "y"], vec![x, y]), &[]).is_empty());
    }
}
