//! Approximate trends for columns with no formula (#195).
//!
//! Most measured tables have no computed column: their columns are related
//! by nature, not by a calculation (a penguin's mass and its flipper
//! length). A scan then finds no formula, yet a strong simple relation is
//! worth telling. A trend is the best of a few simple shapes (a line in
//! one or two inputs, a power law, a logarithm), judged by 4-fold
//! cross-validation (each row predicted by a fit on the other three
//! quarters), and reported only when it explains much of the column there. It is never a formula: it is said apart, with how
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
    /// Share of the column's variation it explains on rows held out of the
    /// fit (cross-validated R², from 0 to 1).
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
    trends_with_profile(table, derived, &crate::profile::profile(table))
}

/// [`trends`] with the profile of `table` already made.
pub fn trends_with_profile(
    table: &Table,
    derived: &[DerivedColumn],
    profile: &crate::profile::Profile,
) -> Vec<Trend> {
    // Identifiers, orders (a row number, a timestamp) and group keys grow
    // with the rows, not with what is measured.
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
    // An order whose values repeat (the year of a panel of countries) is
    // the time a measurement follows: an input, never a target. A unique
    // row counter is left out, since in a file sorted by value it would
    // give a fake trend.
    let times: Vec<usize> = (0..table.columns.len())
        .filter(|&c| profile.role(c) == Some(crate::profile::Role::Order))
        .filter(|&c| is_measurement(table, c) && repeats(table, c))
        .collect();
    let targets: Vec<usize> = measurements
        .iter()
        .copied()
        .filter(|&t| !derived.iter().any(|d| d.target == t))
        .collect();
    let trend_of = |&t: &usize| {
        // A column computed from the target is related to it by that
        // formula already (`vat = 0.21 * net` is no trend of net).
        let inputs: Vec<usize> = measurements
            .iter()
            .chain(&times)
            .copied()
            .filter(|&c| {
                !derived
                    .iter()
                    .any(|d| d.target == c && d.inputs.contains(&t))
            })
            .collect();
        best_trend(table, t, &inputs)
    };
    // On a wide table each column takes a fraction of a second: on all
    // cores, the order of the columns is kept.
    #[cfg(feature = "parallel")]
    let all: Vec<Trend> = {
        use rayon::prelude::*;
        targets.par_iter().filter_map(trend_of).collect()
    };
    #[cfg(not(feature = "parallel"))]
    let all: Vec<Trend> = targets.iter().filter_map(trend_of).collect();
    once_per_pair(all)
}

/// Whether some value of column `c` is on more than one row.
fn repeats(table: &Table, c: usize) -> bool {
    let mut values: Vec<f64> = table.columns[c]
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .take(MAX_ROWS)
        .collect();
    let n = values.len();
    values.sort_by(f64::total_cmp);
    values.dedup();
    values.len() < n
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

/// Rounds of cross-validation: each row is held out in one of them.
const FOLDS: usize = 4;

/// The round in which row `i` is held out: one row in each block of four,
/// at a place that a hash of the block picks. Always holding out the fourth
/// row would line up with a period in the rows (6 interleaved groups put
/// rows 3, 7, 11... in only 3 of them).
fn fold(i: usize) -> usize {
    let block = (i / FOLDS) as u64;
    let shift = (block.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 62) as usize;
    (i + shift) % FOLDS
}

/// Least squares `y ≈ a + Σ b_k x_k` on the rows not held out in round
/// `skip` (on every row when `None`). `None` when the inputs are collinear.
fn fit_linear(xs: &[&[f64]], y: &[f64], skip: Option<usize>) -> Option<Vec<f64>> {
    let k = xs.len() + 1;
    let mut m = vec![vec![0.0; k + 1]; k];
    let mut row = vec![0.0; k];
    for i in (0..y.len()).filter(|&i| skip != Some(fold(i))) {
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

/// A linear fit of `fitted` (the column, or its log) in `xs`, mapped back
/// to the column by `back`: its constants on every row, with the R² and
/// median absolute error of the column's values predicted for each row by
/// the fit of the round that held that row out.
fn cross_validated(
    xs: &[&[f64]],
    fitted: &[f64],
    back: fn(f64) -> f64,
    y: &[f64],
) -> Option<(Vec<f64>, f64, f64)> {
    let n = y.len();
    if n < MIN_ROWS {
        return None;
    }
    let mut predicted = vec![f64::NAN; n];
    for round in 0..FOLDS {
        let c = fit_linear(xs, fitted, Some(round))?;
        for i in (0..n).filter(|&i| fold(i) == round) {
            let v = c[0] + xs.iter().zip(&c[1..]).map(|(x, b)| b * x[i]).sum::<f64>();
            predicted[i] = back(v);
        }
    }
    if predicted.iter().any(|p| !p.is_finite()) {
        return None;
    }
    let mean = y.iter().sum::<f64>() / n as f64;
    let sst: f64 = y.iter().map(|v| (v - mean).powi(2)).sum();
    if sst <= 0.0 {
        return None;
    }
    let sse: f64 = y.iter().zip(&predicted).map(|(v, p)| (v - p).powi(2)).sum();
    let mut errors: Vec<f64> = y
        .iter()
        .zip(&predicted)
        .map(|(v, p)| (v - p).abs())
        .collect();
    errors.sort_by(f64::total_cmp);
    let constants = fit_linear(xs, fitted, None)?;
    Some((constants, 1.0 - sse / sst, errors[n / 2]))
}

/// The best single-input shape of `y` in `x`.
fn best_single(x: &[f64], y: &[f64]) -> Option<(Shape, f64, f64)> {
    let mut best: Option<(Shape, f64, f64)> = None;
    let mut consider = |shape: Shape, r2: f64, err: f64| {
        if best.as_ref().is_none_or(|b| r2 > b.1) {
            best = Some((shape, r2, err));
        }
    };
    let same = |v: f64| v;
    if let Some((c, r2, err)) = cross_validated(&[x], y, same, y) {
        consider(Shape::Line { a: c[0], b: c[1] }, r2, err);
    }
    if x.iter().all(|&v| v > 0.0) {
        let lx: Vec<f64> = x.iter().map(|v| v.ln()).collect();
        if let Some((c, r2, err)) = cross_validated(&[&lx], y, same, y) {
            consider(Shape::Log { a: c[0], b: c[1] }, r2, err);
        }
        if y.iter().all(|&v| v > 0.0) {
            let ly: Vec<f64> = y.iter().map(|v| v.ln()).collect();
            if let Some((c, r2, err)) = cross_validated(&[&lx], &ly, f64::exp, y) {
                let shape = Shape::Power {
                    a: c[0].exp(),
                    b: c[1],
                };
                consider(shape, r2, err);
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
        if let Some((k, r2, err)) = cross_validated(&[&x, &z], &y, |v| v, &y) {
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

    /// A panel: 6 countries, one row each per year (as in healthexp),
    /// with a life expectancy that rises with the year from a level of its
    /// own in each country, and a spending unrelated to it.
    fn panel() -> Table {
        let (mut year, mut country, mut life, mut spending) = (vec![], vec![], vec![], vec![]);
        for y in 0..45 {
            for c in 0..6 {
                year.push(1970.0 + y as f64);
                country.push(c as f64);
                let level = [70.0, 72.0, 71.0, 73.5, 69.0, 72.5][c];
                life.push(level + 0.2 * y as f64 + 0.3 * noise(y * 6 + c));
                spending.push(spread(y * 6 + c, 100.0, 5000.0));
            }
        }
        let mut t = table(
            &["year", "country", "life", "spending"],
            vec![year, country, life, spending],
        );
        t.labels = vec![
            None,
            Some((0..6).map(|c| format!("C{c}")).collect()),
            None,
            None,
        ];
        t
    }

    #[test]
    fn a_panel_year_is_an_input_never_a_target() {
        let t = panel();
        let p = crate::profile::profile(&t);
        assert_eq!(p.role(0), Some(crate::profile::Role::Order), "{p:?}");
        let found = trends(&t, &[]);
        assert!(found.iter().all(|f| f.target != 0), "{found:?}");
        let life = found
            .iter()
            .find(|f| f.target == 2)
            .expect("a trend of life");
        assert_eq!(life.inputs, vec![0], "{found:?}");
        assert!(life.r2 > 0.6, "{life:?}");
    }

    #[test]
    fn rows_held_out_cover_every_group() {
        // Every fourth row would only ever hold out countries 1, 3 and 5.
        let held: std::collections::BTreeSet<usize> =
            (0..270).filter(|&i| fold(i) == 0).map(|i| i % 6).collect();
        assert_eq!(held.len(), 6, "{held:?}");
        for round in 0..FOLDS {
            let count = (0..400).filter(|&i| fold(i) == round).count();
            assert_eq!(count, 100, "each round holds out a quarter");
        }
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
