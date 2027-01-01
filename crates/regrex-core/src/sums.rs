//! Sums of a few simple terms, found by sparse regression.
//!
//! Bottom-up enumeration reaches formulas of about five to seven nodes,
//! yet many real formulas are sums of small terms that together are too
//! large: `G * m1 * m2 * (1/r2 - 1/r1)`, `m/2 * (v^2 + u^2 + w^2)`, an
//! invoice total over several items. As in SINDy, the products of a few
//! inputs with small powers are taken as candidate terms, and orthogonal
//! matching pursuit picks the two to four whose linear combination gives
//! the column. Only a sum that reproduces the column within its rounding,
//! as any other formula must, is kept.
//!
//! A quotient of two such sums, `P / Q`, is linear in its constants once
//! multiplied out (`y * Q = P`), so it is found the same way.

use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::scan::{matching_rows, row_tolerance, ScanConfig};
use crate::Table;

/// Most terms in a sum.
const MAX_TERMS: usize = 4;
/// Powers of an input in a term.
const POWERS: [i32; 4] = [-2, -1, 1, 2];
/// Largest total degree of a term (`m1 * m2 * G / r2` is 4).
const MAX_DEGREE: i32 = 4;
/// Most inputs in one term (`G * m1 * m2 / r2` has four).
const MAX_FACTORS: usize = 4;
/// Rows the terms are picked on.
const FIT_ROWS: usize = 400;
/// Rows per term a sum needs, so that a few terms cannot fit anything.
const ROWS_PER_TERM: usize = 30;
/// Rows per term a sum that gives every row needs.
const EXACT_ROWS_PER_TERM: usize = 20;
/// Values an input needs to make terms.
const MIN_VALUES: usize = 8;
/// Values the column needs: a setting with a dozen values is a lookup,
/// not a sum.
const MIN_TARGET_VALUES: usize = 20;
/// A term may be at most this many times larger than the column: huge
/// terms that cancel out are a fit to rounding, not a formula.
const MAX_TERM_SIZE: f64 = 1e3;
/// Sets of terms kept at each size, and of them the best ones checked.
const BEAM: usize = 40;
const CHECKED: usize = 5;
/// Quotients are tried on the first inputs only, with two terms in `P`
/// and one besides `s0` in `Q`, and a narrower beam: one beam for each
/// term of `Q` costs the square of the number of terms.
const QUOTIENT_INPUTS: usize = 4;
const QUOTIENT_TERMS: usize = 3;
const QUOTIENT_BEAM: usize = 20;
/// Inputs whose cosines and sines make terms, and how far (in radians)
/// an angle must turn on the rows to make one.
const WAVE_INPUTS: usize = 4;
const MIN_TURN: f64 = 1.0;
/// Most inputs for [`sparse_scaled`], and the largest degree of a term
/// of the sum there. The equations it was built for have up to five
/// (`sqrt(2 * (E - U - L^2 / (2 * m * r^2)) / m)`); with six, each of its
/// up to six searches took 2.6 s on a table of stock prices with no formula
/// at all (#260).
const SCALED_INPUTS: usize = 5;
const SCALED_DEGREE: i32 = 6;
/// The largest tolerance, as a share of the column, on the middle row
/// for [`sparse_scaled`].
const SCALED_PRECISION: f64 = 1e-6;
/// The largest squared error, as a share of the column's, of the linear
/// fit of a quotient worth checking on the rows.
const NEAR_EXACT: f64 = 1e-4;

/// A product of inputs with small powers, as (column, power).
type Term = Vec<(usize, i32)>;

/// Every term of at most [`MAX_FACTORS`] of `inputs` with powers in
/// [`POWERS`] and degree at most [`MAX_DEGREE`], and the constant 1.
fn terms(inputs: &[usize]) -> Vec<Term> {
    terms_of_degree(inputs, MAX_DEGREE)
}

/// [`terms`] of degree at most `max_degree`.
fn terms_of_degree(inputs: &[usize], max_degree: i32) -> Vec<Term> {
    let mut out: Vec<Term> = vec![Vec::new()];
    fn go(inputs: &[usize], from: usize, max: i32, current: &mut Term, out: &mut Vec<Term>) {
        for i in from..inputs.len() {
            for &p in &POWERS {
                let degree: i32 = current.iter().map(|f| f.1.abs()).sum::<i32>() + p.abs();
                if degree > max {
                    continue;
                }
                current.push((inputs[i], p));
                out.push(current.clone());
                if current.len() < MAX_FACTORS {
                    go(inputs, i + 1, max, current, out);
                }
                current.pop();
            }
        }
    }
    go(inputs, 0, max_degree, &mut Vec::new(), &mut out);
    out
}

fn value(table: &Table, term: &[(usize, i32)], r: usize) -> f64 {
    term.iter()
        .map(|&(c, p)| table.columns[c][r].powi(p))
        .product()
}

/// The product of two terms, with powers that cancel dropped.
fn times(a: &[(usize, i32)], b: &[(usize, i32)]) -> Term {
    let mut out = a.to_vec();
    for &(c, p) in b {
        match out.iter_mut().find(|f| f.0 == c) {
            Some(f) => f.1 += p,
            None => out.push((c, p)),
        }
    }
    out.retain(|f| f.1 != 0);
    out
}

/// A wave (a column of `waves`) or its square, alone or times one input,
/// its square, or a product of two inputs: `U * cos(k * d)`, `x1 * x2 *
/// cos(theta1 - theta2)`, `alpha * x1 * cos(omega * t)^2`.
fn wave_terms(inputs: &[usize], waves: &[usize]) -> Vec<Term> {
    let mut factors: Vec<Term> = vec![Vec::new()];
    for (i, &a) in inputs.iter().enumerate() {
        factors.push(vec![(a, 1)]);
        factors.push(vec![(a, 2)]);
        for &b in &inputs[i + 1..] {
            factors.push(vec![(a, 1), (b, 1)]);
        }
    }
    let mut out = Vec::new();
    for &w in waves {
        for p in [1, 2] {
            for f in &factors {
                let mut t = f.clone();
                t.push((w, p));
                out.push(t);
            }
        }
    }
    out
}

/// Solves the least squares problem `a * x = y` for the few columns of
/// `a` (one per term), by the normal equations with pivoting.
pub(crate) fn least_squares(a: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let k = a.len();
    let mut m = vec![vec![0.0; k + 1]; k];
    for i in 0..k {
        for j in 0..k {
            m[i][j] = a[i].iter().zip(&a[j]).map(|(p, q)| p * q).sum();
        }
        m[i][k] = a[i].iter().zip(y).map(|(p, q)| p * q).sum();
    }
    for col in 0..k {
        let pivot = (col..k).max_by(|&p, &q| m[p][col].abs().total_cmp(&m[q][col].abs()))?;
        m.swap(col, pivot);
        let d = m[col][col];
        if d.abs() < 1e-300 {
            return None;
        }
        let pivot_row = m[col].clone();
        for (row, r) in m.iter_mut().enumerate() {
            if row != col {
                let f = r[col] / d;
                for (x, p) in r.iter_mut().zip(&pivot_row).skip(col) {
                    *x -= f * p;
                }
            }
        }
    }
    let x: Vec<f64> = (0..k).map(|i| m[i][k] / m[i][i]).collect();
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// The shortest writing of `c` (0, or the fewest significant digits) for
/// which `keeps` still holds.
pub(crate) fn round_nicely(c: f64, keeps: &dyn Fn(f64) -> bool) -> f64 {
    // A term that does nothing is dropped.
    if keeps(0.0) {
        return 0.0;
    }
    for digits in 1..=8 {
        let s = format!("{:.*e}", digits - 1, c);
        if let Ok(v) = s.parse::<f64>() {
            if keeps(v) {
                return v;
            }
        }
    }
    c
}

fn term_expr(term: &Term) -> Expr {
    let power = |c: usize, p: i32| match p.abs() {
        1 => Expr::Var(c),
        2 => Expr::unary(UnaryOp::Square, Expr::Var(c)),
        n => Expr::binary(BinaryOp::Pow, Expr::Var(c), Expr::Const(n as f64)),
    };
    let product = |fs: Vec<Expr>| {
        fs.into_iter()
            .reduce(|a, b| Expr::binary(BinaryOp::Mul, a, b))
    };
    let num = product(
        term.iter()
            .filter(|f| f.1 > 0)
            .map(|f| power(f.0, f.1))
            .collect(),
    );
    let den = product(
        term.iter()
            .filter(|f| f.1 < 0)
            .map(|f| power(f.0, f.1))
            .collect(),
    );
    match (num, den) {
        (None, None) => Expr::Const(1.0),
        (Some(n), None) => n,
        (None, Some(d)) => Expr::binary(BinaryOp::Div, Expr::Const(1.0), d),
        (Some(n), Some(d)) => Expr::binary(BinaryOp::Div, n, d),
    }
}

/// `c0 * t0 + c1 * t1 + ...`, with signs written as subtractions.
fn sum_expr(parts: &[(f64, Term)]) -> Expr {
    let scaled = |c: f64, t: &Term| -> Expr {
        let e = term_expr(t);
        if t.is_empty() {
            return Expr::Const(c.abs());
        }
        if c.abs() == 1.0 {
            e
        } else if let Expr::Binary(BinaryOp::Div, n, d) = &e {
            if matches!(**n, Expr::Const(one) if one == 1.0) {
                Expr::binary(BinaryOp::Div, Expr::Const(c.abs()), (**d).clone())
            } else {
                Expr::binary(BinaryOp::Mul, Expr::Const(c.abs()), e)
            }
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(c.abs()), e)
        }
    };
    // Positive terms first: `a / r2 - a / r1`, not `-(a / r1) + a / r2`.
    let mut ordered: Vec<&(f64, Term)> = parts.iter().collect();
    ordered.sort_by_key(|p| p.0 < 0.0);
    let mut out: Option<Expr> = None;
    for (c, t) in ordered {
        let e = scaled(*c, t);
        out = Some(match out {
            None if *c < 0.0 => Expr::unary(UnaryOp::Neg, e),
            None => e,
            Some(acc) if *c < 0.0 => Expr::binary(BinaryOp::Sub, acc, e),
            Some(acc) => Expr::binary(BinaryOp::Add, acc, e),
        });
    }
    out.unwrap_or(Expr::Const(0.0))
}

/// A sum of two to four terms of `inputs` that reproduces column
/// `target` on at least `config.min_match` of `rows`, with the rows it
/// matches. `None` when no such sum is found.
pub fn sparse_sum(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    sparse_sum_inside(table, inputs, target, rows, config, None, &[], &[])
}

/// A function of a sum of a few terms or of a quotient of two,
/// `sqrt(u^2 + 2 * G * M / r)`, `sqrt(m^2 * v^2 / (1 - v^2 / c^2))` or
/// `exp(...)`, that reproduces column `target` on at least
/// `config.min_match` of `rows`: the column is turned back by the inverse
/// (squared, or its logarithm taken) and the sum searched in that. The
/// function is checked on the column itself, within its rounding.
pub fn sparse_function_of_sum(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    sparse_function_of_sum_gated(table, inputs, target, rows, config, true)
}

/// [`sparse_function_of_sum`]; with `gate` false, also on a column not given precisely
/// (see [`given_precisely`]), for `regrex fit` on noisy data.
pub(crate) fn sparse_function_of_sum_gated(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    gate: bool,
) -> Option<(Expr, Vec<usize>)> {
    let y = &table.columns[target];
    let step = rows.len().div_ceil(FIT_ROWS).max(1);
    let fit: Vec<usize> = rows.iter().copied().step_by(step).collect();
    if gate && !given_precisely(table, target, &fit, config) {
        return None;
    }
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for outer in [UnaryOp::Sqrt, UnaryOp::Exp] {
        let fits = match outer {
            UnaryOp::Sqrt => rows.iter().all(|&r| y[r] >= 0.0),
            _ => rows.iter().all(|&r| y[r] > 0.0),
        };
        if !fits {
            continue;
        }
        let sum = sparse_sum_inside(table, inputs, target, rows, config, Some(outer), &[], &[]);
        // On noisy values a sum may hold on most rows and a quotient on
        // more (`sqrt(m^2 / (1 - v^2 / c^2))`): try both.
        let quotient = if sum.is_none() || config.noisy() {
            sparse_quotient_inside(table, inputs, target, rows, config, Some(outer), &[], &[])
        } else {
            None
        };
        let found = match (sum, quotient) {
            (Some(s), Some(q)) => Some(if q.1.len() > s.1.len() { q } else { s }),
            (s, q) => s.or(q),
        };
        if let Some(found) = found {
            if best.as_ref().is_none_or(|b| found.1.len() > b.1.len()) {
                best = Some(found);
            }
        }
    }
    best
}

/// A sum of terms with cosines and sines of an input, a product or a
/// difference of two (`2 * U - 2 * U * cos(k * d)`), or the square root of
/// one (`sqrt(x1^2 + x2^2 - 2 * x1 * x2 * cos(theta1 - theta2))`), that
/// reproduces column `target` on at least `config.min_match` of `rows`.
/// Only the first inputs are used, as the waves multiply the terms.
pub fn sparse_waves(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    sparse_waves_gated(table, inputs, target, rows, config, true)
}

/// [`sparse_waves`]; with `gate` false, also on a column not given precisely
/// (see [`given_precisely`]), for `regrex fit` on noisy data.
pub(crate) fn sparse_waves_gated(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    gate: bool,
) -> Option<(Expr, Vec<usize>)> {
    let inputs: Vec<usize> = inputs
        .iter()
        .copied()
        .filter(|&c| {
            let mut seen: Vec<f64> = Vec::new();
            rows.iter().any(|&r| {
                let v = table.columns[c][r];
                if !seen.contains(&v) {
                    seen.push(v);
                }
                seen.len() >= MIN_VALUES
            })
        })
        .take(WAVE_INPUTS)
        .collect();
    let step = rows.len().div_ceil(FIT_ROWS).max(1);
    let fit: Vec<usize> = rows.iter().copied().step_by(step).collect();
    if inputs.is_empty()
        || rows.len() < ROWS_PER_TERM * 3
        || gate && !given_precisely(table, target, &fit, config)
    {
        return None;
    }
    // The angles, as expressions of the inputs.
    let mut angles: Vec<Expr> = inputs.iter().map(|&a| Expr::Var(a)).collect();
    for (i, &a) in inputs.iter().enumerate() {
        for &b in &inputs[i + 1..] {
            angles.push(Expr::binary(BinaryOp::Mul, Expr::Var(a), Expr::Var(b)));
            angles.push(Expr::binary(BinaryOp::Sub, Expr::Var(a), Expr::Var(b)));
        }
    }
    angles.extend(tuned_angles(table, &inputs, target, &fit));
    let n = table.n_rows();
    let k = inputs.len();
    // A small table: the inputs, the column, then the waves.
    let mut small = Table {
        names: inputs.iter().map(|&c| table.names[c].clone()).collect(),
        columns: inputs.iter().map(|&c| table.columns[c].clone()).collect(),
        decimals: inputs
            .iter()
            .map(|&c| table.decimals.get(c).copied().flatten())
            .collect(),
        ..Table::default()
    };
    small.names.push(table.names[target].clone());
    small.columns.push(table.columns[target].clone());
    small
        .decimals
        .push(table.decimals.get(target).copied().flatten());
    small.timestamps = vec![false; k + 1];
    if let Some(t) = table.timestamps.get(target) {
        small.timestamps[k] = *t;
    }
    let mut waves_of: Vec<Expr> = Vec::new();
    let mut row = vec![0.0; table.columns.len()];
    for angle in &angles {
        let read = crate::scan::formula_inputs(angle);
        let values: Vec<f64> = (0..n)
            .map(|r| {
                for &c in &read {
                    row[c] = table.columns[c][r];
                }
                angle.eval_row(&row, &[])
            })
            .collect();
        // An angle that barely turns gives a wave the other terms make.
        let (lo, hi) = rows
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &r| {
                (lo.min(values[r]), hi.max(values[r]))
            });
        if !(hi - lo).is_finite() || hi - lo < MIN_TURN {
            continue;
        }
        for op in [UnaryOp::Cos, UnaryOp::Sin] {
            small.names.push(String::new());
            small
                .columns
                .push(values.iter().map(|&x| op.apply(x)).collect());
            small.decimals.push(None);
            small.timestamps.push(false);
            waves_of.push(Expr::unary(op, angle.clone()));
        }
    }
    if waves_of.is_empty() {
        return None;
    }
    let plain: Vec<usize> = (0..k).collect();
    let waves: Vec<usize> = (k + 1..small.columns.len()).collect();
    let found =
        sparse_sum_inside(&small, &plain, k, rows, config, None, &waves, &[]).or_else(|| {
            let y = &table.columns[target];
            rows.iter()
                .all(|&r| y[r] >= 0.0)
                .then(|| {
                    sparse_sum_inside(
                        &small,
                        &plain,
                        k,
                        rows,
                        config,
                        Some(UnaryOp::Sqrt),
                        &waves,
                        &[],
                    )
                })
                .flatten()
        });
    // A quotient of two such sums (`Int_0 * (1 - cos(n * theta)) / (1 -
    // cos(theta))`).
    let found = found
        .or_else(|| sparse_quotient_inside(&small, &plain, k, rows, config, None, &waves, &[]))?;
    // Back to the columns of the table, and checked there.
    let back = |c: usize| {
        if c < k {
            Expr::Var(inputs[c])
        } else {
            waves_of[c - k - 1].clone()
        }
    };
    let formula = crate::simplify::canonicalize(&map_vars(&found.0, &back));
    let tolerance = row_tolerance(table, target, config);
    let matched = matching_rows(&formula, table, rows, &table.columns[target], &tolerance);
    ((matched.len() as f64) >= config.min_match * rows.len() as f64).then_some((formula, matched))
}

/// Whether column `target` is given to many digits on `rows`: its median
/// tolerance is at most [`SCALED_PRECISION`] of its value. The searches
/// through many terms ([`sparse_function_of_sum`], [`sparse_waves`],
/// [`sparse_scaled`]) only run on such a column: one known to a few digits
/// can't tell a sum of four of their terms from a fit to its rounding, and
/// searching it was half the scan of a measured table such as mpg.
pub(crate) fn given_precisely(
    table: &Table,
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> bool {
    // Noisy values asked to be taken within a tolerance: the rows that
    // match, not the digits, tell a formula from a fit.
    if config.noisy() {
        return true;
    }
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let mut relative: Vec<f64> = rows
        .iter()
        .map(|&r| tolerance(r) / y[r].abs())
        .filter(|v| !v.is_nan())
        .collect();
    if relative.is_empty() {
        return false;
    }
    let middle = relative.len() / 2;
    let (_, median, _) = relative.select_nth_unstable_by(middle, f64::total_cmp);
    *median <= SCALED_PRECISION
}

/// A sum of a few terms or a quotient of two, or the square root of
/// one, times a product of inputs: `sqrt((2 * E - 2 * U - L^2 / (m *
/// r^2)) / m)`, `m * c^2 / sqrt(1 - v^2 / c^2)`. Such a product makes the
/// terms too large for [`sparse_sum`], but it is how the column grows
/// with the inputs: a fit of `log |y|` on the `log |x|` gives its powers,
/// rounded. The column divided by it, or by one input of it, is searched
/// like any other. Only on tables of few inputs, as each product is one
/// more search.
pub fn sparse_scaled(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    if inputs.is_empty() || inputs.len() > SCALED_INPUTS || rows.len() < ROWS_PER_TERM * 3 {
        return None;
    }
    let y = &table.columns[target];
    let step = rows.len().div_ceil(FIT_ROWS).max(1);
    let fit: Vec<usize> = rows.iter().copied().step_by(step).collect();
    // The terms here are many, and a sum of four of them can follow a
    // column known to a few digits: only a column given to many digits
    // can tell such a sum from a fit to its rounding.
    if !given_precisely(table, target, &fit, config) {
        return None;
    }
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for outer in [None, Some(UnaryOp::Sqrt)] {
        if outer.is_some() && !rows.iter().all(|&r| y[r] >= 0.0) {
            continue;
        }
        for scale in scales(table, inputs, &fit, &|r| inverse(outer, y[r])) {
            if config.search.stop.is_stopped() {
                return best;
            }
            let found = sparse_sum_inside(table, inputs, target, rows, config, outer, &[], &scale)
                .or_else(|| {
                    sparse_quotient_inside(table, inputs, target, rows, config, outer, &[], &scale)
                });
            if let Some(found) = found {
                if best.as_ref().is_none_or(|b| found.1.len() > b.1.len()) {
                    best = Some(found);
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    best
}

/// The products of inputs to divide `z` by, for [`sparse_scaled`]: the
/// powers of the fit of `log |z|` on the `log |x|`, rounded to whole
/// numbers, then each input of it alone. Empty when the fit gives none.
fn scales(table: &Table, inputs: &[usize], fit: &[usize], z: &dyn Fn(usize) -> f64) -> Vec<Term> {
    let used: Vec<usize> = fit
        .iter()
        .copied()
        .filter(|&r| {
            let ok = |v: f64| v.is_finite() && v != 0.0;
            ok(z(r)) && inputs.iter().all(|&c| ok(table.columns[c][r]))
        })
        .collect();
    if used.len() < ROWS_PER_TERM * (inputs.len() + 1) {
        return Vec::new();
    }
    let mut columns: Vec<Vec<f64>> = inputs
        .iter()
        .map(|&c| {
            used.iter()
                .map(|&r| table.columns[c][r].abs().ln())
                .collect()
        })
        .collect();
    columns.push(vec![1.0; used.len()]);
    let logs: Vec<f64> = used.iter().map(|&r| z(r).abs().ln()).collect();
    let Some(powers) = least_squares(&columns, &logs) else {
        return Vec::new();
    };
    let whole: Term = inputs
        .iter()
        .zip(&powers)
        .map(|(&c, p)| (c, p.round().clamp(-4.0, 4.0) as i32))
        .filter(|f| f.1 != 0)
        .collect();
    // A product of high powers of many inputs (`x1^-4 * x3^-2 * x8^4 *
    // x9^-4 * x10^4` for a stock price) says the column does not grow like
    // a product at all: the fit is only using the inputs' correlation.
    // Twice the degree of a term is left, since under a square root the
    // powers of the column itself are doubled.
    let degree: i32 = whole.iter().map(|f| f.1.abs()).sum();
    if degree > 2 * SCALED_DEGREE {
        return Vec::new();
    }
    let mut out: Vec<Term> = Vec::new();
    if !whole.is_empty() {
        out.push(whole.clone());
    }
    if whole.len() > 1 {
        out.extend(whole.iter().map(|&f| vec![f]));
    }
    out
}

/// `e` with each column `c` replaced by `to(c)`.
fn map_vars(e: &Expr, to: &dyn Fn(usize) -> Expr) -> Expr {
    match e {
        Expr::Var(c) => to(*c),
        Expr::Unary(op, a) => Expr::unary(*op, map_vars(a, to)),
        Expr::Binary(op, a, b) => Expr::binary(*op, map_vars(a, to), map_vars(b, to)),
        other => other.clone(),
    }
}

/// Fewest turns over the rows a tuned wave must make: fewer, and the
/// other terms of the sum make it.
const TUNED_TURNS: f64 = 2.0 * std::f64::consts::TAU;

/// Share of the column's variance a tuned wave must explain on its own.
const TUNED_SHARE: f64 = 0.99;

/// The angles `w * u` whose wave, with a constant, explains the column
/// nearly alone, where `u` is an input or a product or quotient of up to
/// three of them and the frequency `w` is not 1 (#225: `sin(2 * π * E_n * t
/// / h)^2`). The frequency is taken from a scan of frequencies, then
/// polished, and written as a multiple of π when it is one.
fn tuned_angles(table: &Table, inputs: &[usize], target: usize, rows: &[usize]) -> Vec<Expr> {
    use std::f64::consts::PI;
    let v = |c: usize| Expr::Var(c);
    let mul = |a: Expr, b: Expr| Expr::binary(BinaryOp::Mul, a, b);
    let div = |a: Expr, b: Expr| Expr::binary(BinaryOp::Div, a, b);
    let mut bases: Vec<Expr> = inputs.iter().map(|&a| v(a)).collect();
    for (i, &a) in inputs.iter().enumerate() {
        for &b in &inputs[i + 1..] {
            bases.push(mul(v(a), v(b)));
            bases.push(div(v(a), v(b)));
            bases.push(div(v(b), v(a)));
            for &c in inputs {
                if c != a && c != b {
                    bases.push(div(mul(v(a), v(b)), v(c)));
                    bases.push(div(v(c), mul(v(a), v(b))));
                }
            }
        }
    }
    let y: Vec<f64> = rows.iter().map(|&r| table.columns[target][r]).collect();
    let mean = y.iter().sum::<f64>() / y.len() as f64;
    let total: f64 = y.iter().map(|x| (x - mean).powi(2)).sum();
    if total.is_nan() || total <= 0.0 {
        return Vec::new();
    }
    // Share of the variance `c0 + c1 cos(w u) + c2 sin(w u)` leaves.
    let ones = vec![1.0; y.len()];
    let left = |u: &[f64], w: f64| -> f64 {
        let cos: Vec<f64> = u.iter().map(|x| (w * x).cos()).collect();
        let sin: Vec<f64> = u.iter().map(|x| (w * x).sin()).collect();
        let a = [ones.clone(), cos, sin];
        let Some(c) = least_squares(&a, &y) else {
            return 1.0;
        };
        let sse: f64 = (0..y.len())
            .map(|j| (y[j] - c[0] - c[1] * a[1][j] - c[2] * a[2][j]).powi(2))
            .sum();
        sse / total
    };
    let mut found = Vec::new();
    let mut row = vec![0.0; table.columns.len()];
    for base in bases {
        let u: Vec<f64> = rows
            .iter()
            .map(|&r| {
                for (c, x) in row.iter_mut().enumerate() {
                    *x = table.columns[c][r];
                }
                base.eval_row(&row, &[])
            })
            .collect();
        let (lo, hi) = u
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| {
                (lo.min(x), hi.max(x))
            });
        let span = hi - lo;
        if !span.is_finite() || span <= 0.0 {
            continue;
        }
        // Frequencies from a few turns to a turn every 8 rows' spread.
        let (w_lo, w_hi) = (
            TUNED_TURNS / span,
            std::f64::consts::TAU * y.len() as f64 / 8.0 / span,
        );
        let step = PI / span / 4.0;
        let mut best = (1.0, 0.0);
        let mut w = w_lo;
        while w <= w_hi.min(w_lo + 2000.0 * step) {
            let l = left(&u, w);
            if l < best.0 {
                best = (l, w);
            }
            w += step;
        }
        // Polish by golden section around the best frequency.
        let (mut a, mut b) = (best.1 - step, best.1 + step);
        for _ in 0..40 {
            let (m1, m2) = (b - 0.618 * (b - a), a + 0.618 * (b - a));
            if left(&u, m1) < left(&u, m2) {
                b = m2;
            } else {
                a = m1;
            }
        }
        let w = (a + b) / 2.0;
        if left(&u, w) > 1.0 - TUNED_SHARE || (w - 1.0).abs() < 1e-3 {
            continue;
        }
        let k = w / PI;
        let w = if (k - k.round()).abs() < 1e-3 * k.max(1.0) {
            mul(Expr::Const(k.round()), Expr::Const(PI))
        } else {
            Expr::Const(w)
        };
        found.push(mul(w, base));
    }
    found
}

/// Refits of a sum or quotient on the rows it is nearest, after a few
/// wrong cells pulled the first fit off.
const TRIM_ROUNDS: usize = 3;

/// Share of the rows such a refit is made on.
const TRIM_KEEP: f64 = 0.75;

/// The [`TRIM_KEEP`] share of `n` rows with the smallest `off`, or `None`
/// when that leaves too few rows.
fn nearest_rows(n: usize, off: &dyn Fn(usize) -> f64) -> Option<Vec<usize>> {
    let keep = (TRIM_KEEP * n as f64) as usize;
    if keep < ROWS_PER_TERM {
        return None;
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&p, &q| off(p).total_cmp(&off(q)));
    order.truncate(keep);
    Some(order)
}

/// The least-squares fit of `y` on the columns `a`, on the rows where the
/// fit `coef` is nearest, each row's distance taken in its tolerance.
fn trimmed_fit(a: &[Vec<f64>], y: &[f64], coef: &[f64], tolerance: &[f64]) -> Option<Vec<f64>> {
    let off = |j: usize| {
        let p: f64 = a.iter().zip(coef).map(|(col, c)| c * col[j]).sum();
        (p - y[j]).abs() / tolerance[j].max(f64::MIN_POSITIVE)
    };
    let keep = nearest_rows(y.len(), &off)?;
    let sub: Vec<Vec<f64>> = a
        .iter()
        .map(|col| keep.iter().map(|&j| col[j]).collect())
        .collect();
    let ys: Vec<f64> = keep.iter().map(|&j| y[j]).collect();
    least_squares(&sub, &ys)
}

/// How far a value of the sum inside `outer` may be off, per unit of the
/// column's own tolerance at value `v`.
fn slack(outer: Option<UnaryOp>, v: f64) -> f64 {
    match outer {
        Some(UnaryOp::Sqrt) => 2.0 * v.abs(),
        Some(UnaryOp::Exp) => 1.0 / v.abs(),
        _ => 1.0,
    }
}

/// `v` turned back by the inverse of `outer`.
fn inverse(outer: Option<UnaryOp>, v: f64) -> f64 {
    match outer {
        Some(UnaryOp::Sqrt) => v * v,
        Some(UnaryOp::Exp) => v.ln(),
        _ => v,
    }
}

fn wrap(outer: Option<UnaryOp>, e: Expr) -> Expr {
    match outer {
        Some(op) => Expr::unary(op, e),
        None => e,
    }
}

/// [`sparse_sum`] of the column seen through the inverse of `outer`. The
/// columns `waves` (cosines and sines) make more terms, each one of them,
/// or its square, times a small product of `inputs`. With a `scale`, the
/// sum is searched in the column divided by it and each term found is
/// multiplied back (`(2 * E - 2 * U - L^2 / (m * r^2)) / m`, whose last
/// term alone is too large for the terms).
#[allow(clippy::too_many_arguments)]
fn sparse_sum_inside(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    outer: Option<UnaryOp>,
    waves: &[usize],
    scale: &[(usize, i32)],
) -> Option<(Expr, Vec<usize>)> {
    if inputs.is_empty() || rows.len() < EXACT_ROWS_PER_TERM * 3 {
        return None;
    }
    let distinct = |c: usize, limit: usize| {
        let mut seen: Vec<f64> = Vec::new();
        for &r in rows {
            let v = table.columns[c][r];
            if !seen.contains(&v) {
                seen.push(v);
                if seen.len() >= limit {
                    return true;
                }
            }
        }
        false
    };
    if !distinct(target, MIN_TARGET_VALUES) {
        return None;
    }
    // An input with a handful of values (a time of 1, 15 or 30 minutes)
    // lets a few terms map each value to any number, which fits whatever
    // the column does there: such inputs make no terms.
    let inputs: Vec<usize> = inputs
        .iter()
        .copied()
        .filter(|&c| distinct(c, MIN_VALUES))
        .collect();
    if inputs.is_empty() {
        return None;
    }
    let inputs = inputs.as_slice();
    let y_all = &table.columns[target];
    let step = rows.len().div_ceil(FIT_ROWS).max(1);
    let fit: Vec<usize> = rows.iter().copied().step_by(step).collect();
    // The column turned back by the inverse of `outer`, and how far a
    // value of the sum may be off for the function of it to stay within
    // the column's tolerance.
    let slack = |v: f64| slack(outer, v);
    let wrap = |e: Expr| wrap(outer, e);
    let scaled = |parts: &[(f64, Term)]| -> Vec<(f64, Term)> {
        parts.iter().map(|(c, t)| (*c, times(t, scale))).collect()
    };
    let by: Vec<f64> = fit.iter().map(|&r| value(table, scale, r)).collect();
    let y: Vec<f64> = fit
        .iter()
        .zip(&by)
        .map(|(&r, m)| inverse(outer, y_all[r]) / m)
        .collect();
    if y.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut library: Vec<(Term, Vec<f64>, f64)> = Vec::new();
    // Divided by a product of inputs, the column's terms are the ratios of
    // its terms to that product, of a degree or two more
    // (`L^2 / (m * r^2)` in `(2 * E - 2 * U - L^2 / (m * r^2)) / m`).
    let degree = if scale.is_empty() {
        MAX_DEGREE
    } else {
        SCALED_DEGREE
    };
    for t in terms_of_degree(inputs, degree)
        .into_iter()
        .chain(wave_terms(inputs, waves))
    {
        let v: Vec<f64> = fit.iter().map(|&r| value(table, &t, r)).collect();
        if v.iter().any(|x| !x.is_finite()) {
            continue;
        }
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 0.0 {
            library.push((t, v, norm));
        }
    }
    let tolerance = row_tolerance(table, target, config);
    let fit_tolerance: Vec<f64> = fit
        .iter()
        .zip(&by)
        .map(|(&r, m)| tolerance(r) * slack(y_all[r]) / m.abs())
        .collect();
    let vectors: Vec<Vec<f64>> = library.iter().map(|l| l.1.clone()).collect();
    let max_terms = (2..=MAX_TERMS)
        .take_while(|&k| rows.len() >= ROWS_PER_TERM * (k + 1))
        .last()
        .unwrap_or(1);
    // A sum that gives every row exactly may have a term more: on 60 rows,
    // `x = v0 * t + 0.5 * a * t^2` (#494).
    let exact_terms = (2..=MAX_TERMS)
        .take_while(|&k| rows.len() >= EXACT_ROWS_PER_TERM * (k + 1))
        .last()
        .unwrap_or(1)
        .max(max_terms);
    // Fits a set of terms on the fit rows; when it gives the column there,
    // writes the constants as short as they stay right and checks every
    // row.
    let check = |set: &[usize]| -> Option<(Expr, Vec<usize>)> {
        let a: Vec<Vec<f64>> = set.iter().map(|&i| library[i].1.clone()).collect();
        let mut coef = least_squares(&a, &y)?;
        let near = |coef: &[f64]| -> Vec<usize> {
            (0..fit.len())
                .filter(|&j| {
                    let p: f64 = a.iter().zip(coef).map(|(col, c)| c * col[j]).sum();
                    (p - y[j]).abs() <= fit_tolerance[j]
                })
                .collect()
        };
        let mut close_rows = near(&coef);
        // A few wrong cells pull the fit off every row (#284): refit on the
        // rows it is nearest, and keep the refit while it holds on more.
        for _ in 0..TRIM_ROUNDS {
            // Only a fit already near on most rows can be a few cells off.
            if close_rows.len() == fit.len() || close_rows.len() * 2 < fit.len() {
                break;
            }
            let Some(refit) = trimmed_fit(&a, &y, &coef, &fit_tolerance) else {
                break;
            };
            let again = near(&refit);
            if again.len() <= close_rows.len() {
                break;
            }
            coef = refit;
            close_rows = again;
        }
        let close = close_rows.len();
        if (close as f64) < config.min_match * fit.len() as f64
            || set.len() > max_terms && close < fit.len()
        {
            return None;
        }
        let mut parts: Vec<(f64, Term)> = set
            .iter()
            .zip(&coef)
            .map(|(&i, &c)| (c, library[i].0.clone()))
            .collect();
        let count = |parts: &[(f64, Term)]| {
            matching_rows(
                &wrap(sum_expr(&scaled(parts))),
                table,
                &fit,
                y_all,
                &tolerance,
            )
            .len()
        };
        let before = count(&parts);
        for i in 0..parts.len() {
            let original = parts[i].0;
            let keeps = |v: f64| {
                let mut p = parts.clone();
                p[i].0 = v;
                count(&p) >= before
            };
            parts[i].0 = round_nicely(original, &keeps);
        }
        // A term with a coefficient of 0 at this precision is no term.
        parts.retain(|p| p.0 != 0.0);
        let largest_y = y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let sane = parts.iter().all(|(c, t)| {
            let i = library.iter().position(|l| &l.0 == t);
            let largest = i.map_or(0.0, |i| {
                library[i].1.iter().fold(0.0f64, |m, v| m.max(v.abs()))
            });
            (1e-12..=1e12).contains(&c.abs()) && (c * largest).abs() <= MAX_TERM_SIZE * largest_y
        });
        if !sane {
            return None;
        }
        if parts.len() < 2 {
            return None;
        }
        let formula = wrap(sum_expr(&scaled(&parts)));
        let matched = matching_rows(&formula, table, rows, y_all, &tolerance);
        ((matched.len() as f64) >= config.min_match * rows.len() as f64)
            .then_some((formula, matched))
    };
    beam_search(&vectors, &y, exact_terms, check)
}

/// A quotient of two sums of terms of `inputs`, `P / Q`, that reproduces
/// column `target` on at least `config.min_match` of `rows`, with the rows
/// it matches: `(u + v) / (1 + u * v / c^2)`, `(m1 * r1 + m2 * r2) / (m1 +
/// m2)`. With one term of `Q` scaled to 1, `y = P / Q` is linear in the
/// other constants, `y * s0 = P - b1 * y * s1 - ...`, so the same sparse
/// regression finds them. `s0` is 1. `None` when no such quotient is
/// found.
pub fn sparse_quotient(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    sparse_quotient_inside(table, inputs, target, rows, config, None, &[], &[])
}

/// [`sparse_quotient`] of the column seen through the inverse of `outer`.
#[allow(clippy::too_many_arguments)]
fn sparse_quotient_inside(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    outer: Option<UnaryOp>,
    waves: &[usize],
    scale: &[(usize, i32)],
) -> Option<(Expr, Vec<usize>)> {
    let enough = |inputs: usize| inputs >= 2 || inputs >= 1 && !waves.is_empty();
    if !enough(inputs.len()) || rows.len() < ROWS_PER_TERM * (QUOTIENT_TERMS + 1) {
        return None;
    }
    let distinct = |c: usize, limit: usize| {
        let mut seen: Vec<f64> = Vec::new();
        for &r in rows {
            let v = table.columns[c][r];
            if !seen.contains(&v) {
                seen.push(v);
                if seen.len() >= limit {
                    return true;
                }
            }
        }
        false
    };
    if !distinct(target, MIN_TARGET_VALUES) {
        return None;
    }
    let inputs: Vec<usize> = inputs
        .iter()
        .copied()
        .filter(|&c| distinct(c, MIN_VALUES))
        .take(QUOTIENT_INPUTS)
        .collect();
    if !enough(inputs.len()) {
        return None;
    }
    let y_all = &table.columns[target];
    let step = rows.len().div_ceil(FIT_ROWS).max(1);
    let fit: Vec<usize> = rows.iter().copied().step_by(step).collect();
    // With a `scale`, the quotient is searched in the column divided by
    // it, and the terms of `P` are multiplied back.
    let y: Vec<f64> = fit
        .iter()
        .map(|&r| inverse(outer, y_all[r]) / value(table, scale, r))
        .collect();
    if y.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let library: Vec<(Term, Vec<f64>)> = terms(&inputs)
        .into_iter()
        .chain(wave_terms(&inputs, waves))
        .filter_map(|t| {
            let v: Vec<f64> = fit.iter().map(|&r| value(table, &t, r)).collect();
            let finite = v.iter().all(|x| x.is_finite());
            (finite && v.iter().any(|x| *x != 0.0)).then_some((t, v))
        })
        .collect();
    let tolerance = row_tolerance(table, target, config);
    // Under a square root, the numerator may be the square of a sum of
    // two terms, which takes three: `(x - u * t)^2 / (1 - u^2 / c^2)`.
    let max_terms = if outer == Some(UnaryOp::Sqrt) {
        QUOTIENT_TERMS + 1
    } else {
        QUOTIENT_TERMS
    };
    // `Q = 1 + b * s`: any other denominator `a * s1 + b * s2` is that
    // one divided by `a * s1` (`(r1 + m2 * r2 / m1) / (1 + m2 / m1)`).
    let s0: &Term = &Vec::new();
    let z: Vec<f64> = fit
        .iter()
        .zip(&y)
        .map(|(&r, y)| y * value(table, s0, r))
        .collect();
    // Terms of `P`, then terms of `Q` as `-y * s`.
    let mut vectors: Vec<Vec<f64>> = library.iter().map(|l| l.1.clone()).collect();
    let mut of_q: Vec<Option<usize>> = vec![None; library.len()];
    // With waves, `Q` is `1 + b * w` for a wave `w` or its square alone
    // (`1 - cos(theta)`): any of the many products with waves would cost
    // a search each.
    let pure_wave = |t: &Term| t.len() == 1 && waves.contains(&t[0].0);
    for (i, (t, v)) in library.iter().enumerate() {
        if t == s0 || !waves.is_empty() && !pure_wave(t) {
            continue;
        }
        vectors.push(v.iter().zip(&y).map(|(s, y)| -s * y).collect());
        of_q.push(Some(i));
    }
    // On noisy values, each row is weighted by how far it may be off
    // (rows where the column is large would rule the fit otherwise), and a
    // fit is worth the check when it stays within that on average.
    let noisy = config.noisy();
    let (vectors, z) = if noisy {
        let weights: Vec<f64> = fit
            .iter()
            .map(|&r| {
                let allowed = tolerance(r) * slack(outer, y_all[r]) / value(table, scale, r).abs();
                if allowed > 0.0 && allowed.is_finite() {
                    1.0 / allowed
                } else {
                    0.0
                }
            })
            .collect();
        let weigh =
            |v: &[f64]| -> Vec<f64> { v.iter().zip(&weights).map(|(a, w)| a * w).collect() };
        (vectors.iter().map(|v| weigh(v)).collect(), weigh(&z))
    } else {
        (vectors, z)
    };
    let zz: f64 = z.iter().map(|x| x * x).sum();
    let mut check = |set: &[usize]| -> Option<(Expr, Vec<usize>, bool)> {
        let a: Vec<Vec<f64>> = set.iter().map(|&i| vectors[i].clone()).collect();
        let mut coef = least_squares(&a, &z)?;
        // Only a near-exact fit is worth the check on the rows.
        let residual =
            |coef: &[f64], r: usize| z[r] - a.iter().zip(coef).map(|(v, c)| v[r] * c).sum::<f64>();
        let sse: f64 = (0..z.len()).map(|r| residual(&coef, r).powi(2)).sum();
        let near = if noisy {
            sse <= z.len() as f64
        } else {
            sse <= NEAR_EXACT * zz
        };
        if !near {
            // A few wrong cells spoil the fit (#284): refit on the rows it
            // is nearest, and take it when it is near exact there. Only a
            // fit that is already near on half the rows can be that.
            let mut squares: Vec<f64> = (0..z.len()).map(|r| residual(&coef, r).powi(2)).collect();
            let middle = squares.len() / 2;
            let (_, median, _) = squares.select_nth_unstable_by(middle, f64::total_cmp);
            let limit = if noisy {
                1.0
            } else {
                NEAR_EXACT * zz / z.len() as f64
            };
            if *median > limit {
                return None;
            }
            let mut ok = false;
            for _ in 0..TRIM_ROUNDS {
                let Some(keep) = nearest_rows(z.len(), &|r| residual(&coef, r).abs()) else {
                    break;
                };
                let sub: Vec<Vec<f64>> = a
                    .iter()
                    .map(|v| keep.iter().map(|&r| v[r]).collect())
                    .collect();
                let zs: Vec<f64> = keep.iter().map(|&r| z[r]).collect();
                let Some(refit) = least_squares(&sub, &zs) else {
                    break;
                };
                coef = refit;
                let sse: f64 = keep.iter().map(|&r| residual(&coef, r).powi(2)).sum();
                let zz: f64 = zs.iter().map(|x| x * x).sum();
                if noisy && sse <= keep.len() as f64 || !noisy && sse <= NEAR_EXACT * zz {
                    ok = true;
                    break;
                }
            }
            if !ok {
                return None;
            }
        }
        if !coef.iter().all(|c| (1e-12..=1e12).contains(&c.abs())) {
            return None;
        }
        // (constant, term, in Q)
        let mut parts: Vec<(f64, Term, bool)> = set
            .iter()
            .zip(&coef)
            .map(|(&i, &c)| match of_q[i] {
                Some(j) => (c, library[j].0.clone(), true),
                None => (c, library[i].0.clone(), false),
            })
            .collect();
        let build = |parts: &[(f64, Term, bool)]| {
            let p: Vec<(f64, Term)> = parts
                .iter()
                .filter(|x| !x.2)
                .map(|x| (x.0, times(&x.1, scale)))
                .collect();
            let q: Vec<(f64, Term)> = std::iter::once((1.0, s0.clone()))
                .chain(parts.iter().filter(|x| x.2).map(|x| (x.0, x.1.clone())))
                .collect();
            Expr::binary(BinaryOp::Div, sum_expr(&p), sum_expr(&q))
        };
        let count = |parts: &[(f64, Term, bool)]| {
            matching_rows(&wrap(outer, build(parts)), table, &fit, y_all, &tolerance).len()
        };
        let before = count(&parts);
        if (before as f64) < config.min_match * fit.len() as f64 {
            return None;
        }
        for i in 0..parts.len() {
            let original = parts[i].0;
            let keeps = |v: f64| {
                let mut p = parts.clone();
                p[i].0 = v;
                count(&p) >= before
            };
            parts[i].0 = round_nicely(original, &keeps);
        }
        parts.retain(|p| p.0 != 0.0);
        if !parts.iter().any(|p| p.2) || !parts.iter().any(|p| !p.2) {
            return None;
        }
        // Under a square root, a numerator that is one square comes out
        // of it: `m * v / sqrt(1 - v^2 / c^2)`, not `sqrt(m^2 * v^2 / ...)`.
        let numerator: Vec<(f64, Term, bool)> = parts
            .iter()
            .filter(|p| !p.2)
            .map(|p| (p.0, times(&p.1, scale), false))
            .collect();
        let numerator: Vec<&(f64, Term, bool)> = numerator.iter().collect();
        let square = outer == Some(UnaryOp::Sqrt)
            && numerator.len() == 1
            && numerator[0].0 > 0.0
            && numerator[0].1.iter().all(|f| f.1 % 2 == 0);
        let binomial = (outer == Some(UnaryOp::Sqrt) && !square)
            .then(|| square_of_two(&numerator))
            .flatten();
        let found_binomial = binomial.is_some();
        let formula = if let Some((a, b)) = binomial {
            let q: Vec<(f64, Term)> = std::iter::once((1.0, s0.clone()))
                .chain(parts.iter().filter(|x| x.2).map(|x| (x.0, x.1.clone())))
                .collect();
            // The sign of the sum is the column's: try it both ways round.
            let root = Expr::unary(UnaryOp::Sqrt, sum_expr(&q));
            let one = Expr::binary(
                BinaryOp::Div,
                sum_expr(&[a.clone(), b.clone()]),
                root.clone(),
            );
            let other = Expr::binary(
                BinaryOp::Div,
                sum_expr(&[(-a.0, a.1.clone()), (-b.0, b.1.clone())]),
                root,
            );
            let count = |f: &Expr| matching_rows(f, table, &fit, y_all, &tolerance).len();
            if count(&one) >= count(&other) {
                one
            } else {
                other
            }
        } else if square {
            let half: Term = numerator[0].1.iter().map(|&(c, p)| (c, p / 2)).collect();
            let q: Vec<(f64, Term)> = std::iter::once((1.0, s0.clone()))
                .chain(parts.iter().filter(|x| x.2).map(|x| (x.0, x.1.clone())))
                .collect();
            Expr::binary(
                BinaryOp::Div,
                sum_expr(&[(numerator[0].0.sqrt(), half)]),
                Expr::unary(UnaryOp::Sqrt, sum_expr(&q)),
            )
        } else {
            wrap(outer, build(&parts))
        };
        let formula = crate::simplify::canonicalize(&formula);
        let matched = matching_rows(&formula, table, rows, y_all, &tolerance);
        ((matched.len() as f64) >= config.min_match * rows.len() as f64).then_some((
            formula,
            matched,
            square || found_binomial,
        ))
    };
    // One term of `Q` besides `s0`, tried in turn: with two, they can
    // nearly cancel `s0` and make `Q`, and so `y * Q - P`, close to 0
    // on every row; and a single beam over all of them loses the right
    // one among sums that fit `y` alone.
    let normal = Normal::new(&vectors, &z);
    let numerators: Vec<usize> = (0..library.len()).collect();
    let mut first = None;
    for q in library.len()..vectors.len() {
        let seeds = numerators.iter().map(|&p| vec![p, q]).collect();
        if let Some((formula, matched, square)) =
            normal.beam(seeds, &numerators, max_terms, QUOTIENT_BEAM, &mut check)
        {
            // Under a square root, the same quotient may also be found
            // with its numerator a square (`v^2 / c^2` in `Q` rather than
            // `c^2 / v^2`): that form is looked for before giving this one.
            // On noisy values, the first `Q` that holds may be an
            // approximation of a later one (`1 - 0.58 * v / c` for `1 -
            // v^2 / c^2`): keep the one that holds on most rows.
            if noisy {
                if first
                    .as_ref()
                    .is_none_or(|f: &(Expr, Vec<usize>)| matched.len() > f.1.len())
                {
                    first = Some((formula, matched));
                }
                continue;
            }
            if square || outer != Some(UnaryOp::Sqrt) {
                return Some((formula, matched));
            }
            first.get_or_insert((formula, matched));
        }
    }
    first
}

/// The two terms `(a, s)`, `(b, t)` of a numerator `c1 * s^2 + c2 * s * t +
/// c3 * t^2` that is the square `(a * s + b * t)^2`, when it is one (`c2` is
/// `2 * a * b` within a millionth; the signs of `a` and `b` are left to the
/// caller to pick).
fn square_of_two(numerator: &[&(f64, Term, bool)]) -> Option<((f64, Term), (f64, Term))> {
    if numerator.len() != 3 {
        return None;
    }
    let half = |t: &Term| -> Option<Term> {
        t.iter()
            .all(|f| f.1 % 2 == 0)
            .then(|| t.iter().map(|&(c, p)| (c, p / 2)).collect())
    };
    let canonical = |t: &Term| {
        let mut t = t.clone();
        t.retain(|f| f.1 != 0);
        t.sort_unstable();
        t
    };
    for i in 0..3 {
        for j in i + 1..3 {
            let k = 3 - i - j;
            let (p, q, m) = (numerator[i], numerator[j], numerator[k]);
            if p.0 <= 0.0 || q.0 <= 0.0 {
                continue;
            }
            let (Some(s), Some(t)) = (half(&p.1), half(&q.1)) else {
                continue;
            };
            // s * t, as a term.
            let mut st: Term = s.clone();
            for &(c, e) in &t {
                match st.iter_mut().find(|f| f.0 == c) {
                    Some(f) => f.1 += e,
                    None => st.push((c, e)),
                }
            }
            if canonical(&st) != canonical(&m.1) {
                continue;
            }
            let (a, b) = (p.0.sqrt(), q.0.sqrt());
            let cross = 2.0 * a * b;
            if (m.0.abs() - cross).abs() > 1e-6 * cross {
                continue;
            }
            let b = if m.0 < 0.0 { -b } else { b };
            return Some(((a, s), (b, t)));
        }
    }
    None
}

/// The unit-length `vectors`, their Gram matrix and their products with
/// `y`: the squared error of the best fit of `y` on any subset is then
/// found in k^3 steps.
/// A set of columns for [`Normal::beam`]: its sorted columns, with its size.
type Set = ([usize; MAX_TERMS], usize);

struct Normal {
    gram: Vec<Vec<f64>>,
    ty: Vec<f64>,
    yy: f64,
}

/// The dot products of `a` with four vectors, each summed in order.
fn dot4(a: &[f64], b: [&[f64]; 4]) -> [f64; 4] {
    let n = a.len().min(b.iter().map(|v| v.len()).min().unwrap_or(0));
    let mut s = [0.0; 4];
    for i in 0..n {
        let x = a[i];
        s[0] += x * b[0][i];
        s[1] += x * b[1][i];
        s[2] += x * b[2][i];
        s[3] += x * b[3][i];
    }
    s
}

impl Normal {
    fn new(vectors: &[Vec<f64>], y: &[f64]) -> Normal {
        let l = vectors.len();
        let unit: Vec<Vec<f64>> = vectors
            .iter()
            .map(|v| {
                let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
                v.iter().map(|x| x / n).collect()
            })
            .collect();
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(p, q)| p * q).sum::<f64>();
        let mut gram = vec![vec![0.0; l]; l];
        // In tiles of columns that stay in the cache together (#260): a
        // library of 1,700 terms of 400 rows is too large for it.
        const TILE: usize = 64;
        for a0 in (0..l).step_by(TILE) {
            for b0 in (a0..l).step_by(TILE) {
                for a in a0..(a0 + TILE).min(l) {
                    // Four sums at a time, each added up in the same order
                    // as one alone, so the values are the same but the
                    // processor works on four at once instead of waiting
                    // for each addition (#75).
                    let mut b = a.max(b0);
                    let end = (b0 + TILE).min(l);
                    while b + 4 <= end {
                        let g = dot4(
                            &unit[a],
                            [&unit[b], &unit[b + 1], &unit[b + 2], &unit[b + 3]],
                        );
                        for (i, g) in g.into_iter().enumerate() {
                            gram[a][b + i] = g;
                            gram[b + i][a] = g;
                        }
                        b += 4;
                    }
                    for b in b..end {
                        let g = dot(&unit[a], &unit[b]);
                        gram[a][b] = g;
                        gram[b][a] = g;
                    }
                }
            }
        }
        let ty = unit.iter().map(|u| dot(u, y)).collect();
        Normal {
            gram,
            ty,
            yy: dot(y, y),
        }
    }

    /// The squared error of the best fit on `set` (at most `MAX_TERMS`
    /// columns), by the normal equations.
    fn sse(&self, set: &[usize]) -> Option<f64> {
        let k = set.len();
        let mut m = [[0.0; MAX_TERMS + 1]; MAX_TERMS];
        for i in 0..k {
            let row = &self.gram[set[i]];
            for j in 0..k {
                m[i][j] = row[set[j]];
            }
            m[i][k] = self.ty[set[i]];
        }
        for col in 0..k {
            // The last of the largest, as `max_by` picks.
            let mut pivot = col;
            for p in col + 1..k {
                if m[p][col].abs().total_cmp(&m[pivot][col].abs()).is_ge() {
                    pivot = p;
                }
            }
            m.swap(col, pivot);
            let d = m[col][col];
            if d.abs() < 1e-12 {
                return None;
            }
            let pivot_row = m[col];
            for (row, r) in m.iter_mut().enumerate().take(k) {
                if row != col {
                    let f = r[col] / d;
                    for x in col..=k {
                        r[x] -= f * pivot_row[x];
                    }
                }
            }
        }
        let mut explained = 0.0;
        for i in 0..k {
            explained += m[i][k] / m[i][i] * self.ty[set[i]];
        }
        Some(self.yy - explained)
    }

    /// Sets of up to `max_terms` columns grown from `seeds` whose fit is
    /// closest, best first at each size, given to `check` until it accepts
    /// one. Beam search: the best `width` sets of each size, grown one
    /// column of `from` at a time. Greedy picking alone fails on positive
    /// inputs, where every term looks like the column.
    fn beam<R>(
        &self,
        seeds: Vec<Vec<usize>>,
        from: &[usize],
        max_terms: usize,
        width: usize,
        check: impl FnMut(&[usize]) -> Option<R>,
    ) -> Option<R> {
        let beam: Vec<(f64, Set)> = seeds
            .into_iter()
            .filter_map(|seed| {
                let mut set = [0; MAX_TERMS];
                set[..seed.len()].copy_from_slice(&seed);
                Some((self.sse(&seed)?, (set, seed.len())))
            })
            .collect();
        self.beam_from(beam, from, max_terms, width, check)
    }

    /// Every pair of the `l` columns with its error, as seeds for
    /// [`Normal::beam_from`]: only the best `keep`, by error and then in
    /// the order of the pairs, which is what the beam keeps of them all.
    /// A library of 1,700 terms has 1.4 million pairs (#260).
    fn best_pairs(&self, l: usize, keep: usize) -> Vec<(f64, Set)> {
        let by =
            |a: &(f64, usize, Set), b: &(f64, usize, Set)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
        let mut best: Vec<(f64, usize, Set)> = Vec::with_capacity(2 * keep + 1);
        let mut order = 0;
        for a in 0..l {
            for b in a + 1..l {
                let mut set = [0; MAX_TERMS];
                set[0] = a;
                set[1] = b;
                if let Some(e) = self.sse(&set[..2]) {
                    best.push((e, order, (set, 2)));
                    order += 1;
                    if keep > 0 && best.len() >= 2 * keep {
                        best.select_nth_unstable_by(keep - 1, by);
                        best.truncate(keep);
                    }
                }
            }
        }
        if keep > 0 && best.len() > keep {
            best.select_nth_unstable_by(keep - 1, by);
            best.truncate(keep);
        }
        best.sort_unstable_by_key(|p| p.1);
        best.into_iter().map(|(e, _, set)| (e, set)).collect()
    }

    /// [`Normal::beam`] from seeds whose errors are known.
    fn beam_from<R>(
        &self,
        mut beam: Vec<(f64, Set)>,
        from: &[usize],
        max_terms: usize,
        width: usize,
        mut check: impl FnMut(&[usize]) -> Option<R>,
    ) -> Option<R> {
        let max_terms = max_terms.min(MAX_TERMS);
        loop {
            if beam.is_empty() {
                return None;
            }
            // Only the best `width` distinct sets are kept, and a set comes
            // from at most `MAX_TERMS` parents: the best `width *
            // MAX_TERMS` are picked out first, then sorted (by error, then
            // by the order they came in, as a stable sort would).
            let keep = beam.len().min(width * MAX_TERMS);
            if keep < beam.len() {
                let by =
                    |a: &(f64, usize), b: &(f64, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
                let mut order: Vec<(f64, usize)> =
                    beam.iter().enumerate().map(|(i, b)| (b.0, i)).collect();
                order.select_nth_unstable_by(keep - 1, by);
                order.truncate(keep);
                order.sort_unstable_by(by);
                beam = order.iter().map(|&(_, i)| beam[i]).collect();
            } else {
                beam.sort_by(|p, q| p.0.total_cmp(&q.0));
            }
            beam.dedup_by(|p, q| p.1 == q.1);
            beam.truncate(width);
            for (_, (set, len)) in beam.iter().take(CHECKED) {
                if let Some(found) = check(&set[..*len]) {
                    return Some(found);
                }
            }
            if beam[0].1 .1 >= max_terms {
                return None;
            }
            let mut next = Vec::with_capacity(beam.len() * from.len());
            for (_, (set, len)) in &beam {
                let set = &set[..*len];
                for &c in from {
                    if set.contains(&c) {
                        continue;
                    }
                    let mut grown = [0; MAX_TERMS];
                    let at = set.partition_point(|&x| x < c);
                    grown[..at].copy_from_slice(&set[..at]);
                    grown[at] = c;
                    grown[at + 1..=set.len()].copy_from_slice(&set[at..]);
                    if let Some(e) = self.sse(&grown[..=set.len()]) {
                        next.push((e, (grown, set.len() + 1)));
                    }
                }
            }
            beam = next;
        }
    }
}

/// Sets of two to `max_terms` of `vectors` whose linear combination is
/// closest to `y`, starting from every pair.
fn beam_search<R>(
    vectors: &[Vec<f64>],
    y: &[f64],
    max_terms: usize,
    check: impl FnMut(&[usize]) -> Option<R>,
) -> Option<R> {
    let l = vectors.len();
    let all: Vec<usize> = (0..l).collect();
    let normal = Normal::new(vectors, y);
    let pairs = normal.best_pairs(l, BEAM * MAX_TERMS);
    normal.beam_from(pairs, &all, max_terms, BEAM, check)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_numerator_that_is_the_square_of_two_terms() {
        // x^2 - 2 * x * u * t + u^2 * t^2 = (x - u * t)^2, columns 0..3.
        let parts = [
            (1.0, vec![(0, 2)], false),
            (-2.0, vec![(0, 1), (1, 1), (3, 1)], false),
            (1.0, vec![(1, 2), (3, 2)], false),
        ];
        let refs: Vec<&(f64, Term, bool)> = parts.iter().collect();
        let ((a, s), (b, t)) = square_of_two(&refs).expect("a square");
        assert_eq!((a, s), (1.0, vec![(0, 1)]));
        assert_eq!((b, t), (-1.0, vec![(1, 1), (3, 1)]));
        // 2.5 times the cross term is no square.
        let mut wrong = parts.clone();
        wrong[1].0 = -2.5;
        let refs: Vec<&(f64, Term, bool)> = wrong.iter().collect();
        assert!(square_of_two(&refs).is_none());
    }

    use super::*;

    fn table(names: &[&str], columns: Vec<Vec<f64>>, decimals: Vec<Option<u32>>) -> Table {
        Table {
            names: names.iter().map(|s| s.to_string()).collect(),
            columns,
            decimals,
            ..Table::default()
        }
    }

    fn noise(i: usize, k: usize) -> f64 {
        // Deterministic values in [1, 5).
        1.0 + 4.0 * (((i * 7919 + k * 104729) % 1000) as f64 / 1000.0)
    }

    #[test]
    fn finds_a_difference_of_two_products() {
        let n = 200;
        let cols: Vec<Vec<f64>> = (0..5)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let target: Vec<f64> = (0..n)
            .map(|i| {
                let (m1, m2, r1, r2, g) =
                    (cols[0][i], cols[1][i], cols[2][i], cols[3][i], cols[4][i]);
                g * m1 * m2 * (1.0 / r2 - 1.0 / r1)
            })
            .collect();
        let mut columns = cols;
        columns.push(target);
        let t = table(&["m1", "m2", "r1", "r2", "G", "F"], columns, vec![None; 6]);
        let rows: Vec<usize> = (0..n).collect();
        let (f, matched) =
            sparse_sum(&t, &[0, 1, 2, 3, 4], 5, &rows, &ScanConfig::default()).expect("a sum");
        assert_eq!(matched.len(), n);
        let text = f.display_with(&t.names).to_string();
        assert!(
            text.contains("m1") && text.contains("r1") && text.contains("r2"),
            "{text}"
        );
    }

    #[test]
    fn finds_kinetic_energy_in_three_directions() {
        let n = 200;
        let cols: Vec<Vec<f64>> = (0..4)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let target: Vec<f64> = (0..n)
            .map(|i| {
                0.5 * cols[0][i] * (cols[1][i].powi(2) + cols[2][i].powi(2) + cols[3][i].powi(2))
            })
            .collect();
        let mut columns = cols;
        columns.push(target);
        let t = table(&["m", "v", "u", "w", "E"], columns, vec![None; 5]);
        let rows: Vec<usize> = (0..n).collect();
        let (f, matched) =
            sparse_sum(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).expect("a sum");
        assert_eq!(matched.len(), n);
        assert_eq!(
            f.display_with(&t.names).to_string().matches("0.5").count(),
            3,
            "{}",
            f.display_with(&t.names)
        );
    }

    #[test]
    fn finds_quotients_of_sums() {
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..4)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        // Relativistic addition of velocities, and a centre of mass.
        let add: Vec<f64> = (0..n)
            .map(|i| {
                let (u, v, c) = (cols[0][i], cols[1][i], 3.0 * cols[2][i]);
                (u + v) / (1.0 + u * v / (c * c))
            })
            .collect();
        let mass: Vec<f64> = (0..n)
            .map(|i| {
                let (m1, m2, r1, r2) = (cols[0][i], cols[1][i], cols[2][i], cols[3][i]);
                (m1 * r1 + m2 * r2) / (m1 + m2)
            })
            .collect();
        let rows: Vec<usize> = (0..n).collect();
        let mut columns = cols.clone();
        columns[2] = cols[2].iter().map(|c| 3.0 * c).collect();
        columns.push(add);
        let t = table(&["u", "v", "c", "w", "y"], columns, vec![None; 5]);
        let (f, matched) =
            sparse_quotient(&t, &[0, 1, 2], 4, &rows, &ScanConfig::default()).expect("a quotient");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
        let mut columns = cols;
        columns.push(mass);
        let t = table(&["m1", "m2", "r1", "r2", "x"], columns, vec![None; 5]);
        let (f, matched) = sparse_quotient(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default())
            .expect("a quotient");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
    }

    #[test]
    fn finds_roots_of_sums_and_quotients() {
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..3)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let rows: Vec<usize> = (0..n).collect();
        // `sqrt(u^2 + 2 * g * h)`, and `m * v / sqrt(1 - v^2 / c^2)` with
        // `c` above `v`.
        let root: Vec<f64> = (0..n)
            .map(|i| (cols[0][i].powi(2) + 2.0 * cols[1][i] * cols[2][i]).sqrt())
            .collect();
        let mut columns = cols.clone();
        columns.push(root);
        let t = table(&["u", "g", "h", "y"], columns, vec![None; 4]);
        let (f, matched) = sparse_function_of_sum(&t, &[0, 1, 2], 3, &rows, &ScanConfig::default())
            .expect("a root");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
        let mut columns = cols;
        columns[2] = columns[2].iter().map(|c| c + 5.0).collect();
        let moving: Vec<f64> = (0..n)
            .map(|i| {
                let (m, v, c) = (columns[0][i], columns[1][i], columns[2][i]);
                m * v / (1.0 - v * v / (c * c)).sqrt()
            })
            .collect();
        columns.push(moving);
        let t = table(&["m", "v", "c", "p"], columns, vec![None; 4]);
        let (f, matched) = sparse_function_of_sum(&t, &[0, 1, 2], 3, &rows, &ScanConfig::default())
            .expect("a root of a quotient");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
        assert_eq!(
            f.display_with(&t.names).to_string(),
            "m * v / sqrt(1 - v^2 / c^2)"
        );
    }

    #[test]
    fn finds_cosines_of_products_and_differences() {
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..4)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let rows: Vec<usize> = (0..n).collect();
        // `2 * U * (1 - cos(k * d))`, and the law of cosines.
        let energy: Vec<f64> = (0..n)
            .map(|i| 2.0 * cols[0][i] * (1.0 - (cols[1][i] * cols[2][i]).cos()))
            .collect();
        let mut columns = cols.clone();
        columns.push(energy);
        let t = table(&["U", "k", "d", "w", "E"], columns, vec![None; 5]);
        let (f, matched) =
            sparse_waves(&t, &[0, 1, 2], 4, &rows, &ScanConfig::default()).expect("waves");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
        // Independent values in [1, 5), from a linear congruential generator.
        let mut seed: u64 = 12345;
        let mut uniform = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            1.0 + 4.0 * ((seed >> 11) as f64 / (1u64 << 53) as f64)
        };
        let cols: Vec<Vec<f64>> = (0..4)
            .map(|_| (0..n).map(|_| uniform()).collect())
            .collect();
        let side: Vec<f64> = (0..n)
            .map(|i| {
                let (a, b) = (cols[0][i], cols[1][i]);
                (a * a + b * b - 2.0 * a * b * (cols[2][i] - cols[3][i]).cos()).sqrt()
            })
            .collect();
        let mut columns = cols;
        columns.push(side);
        let t = table(&["a", "b", "t1", "t2", "c"], columns, vec![None; 5]);
        let (f, matched) =
            sparse_waves(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).expect("a root");
        assert_eq!(matched.len(), n, "{}", f.display_with(&t.names));
    }

    #[test]
    fn noise_is_no_sum() {
        let n = 200;
        let cols: Vec<Vec<f64>> = (0..4)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let y: Vec<f64> = (0..n).map(|i| ((i * 31337) % 997) as f64 / 10.0).collect();
        let mut columns = cols;
        columns.push(y);
        let t = table(
            &["a", "b", "c", "d", "y"],
            columns,
            vec![Some(3), Some(3), Some(3), Some(3), Some(1)],
        );
        let rows: Vec<usize> = (0..n).collect();
        assert!(sparse_sum(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).is_none());
        assert!(sparse_quotient(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).is_none());
        assert!(
            sparse_function_of_sum(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).is_none()
        );
        assert!(sparse_waves(&t, &[0, 1, 2, 3], 4, &rows, &ScanConfig::default()).is_none());
    }

    #[test]
    fn finds_a_sum_times_a_product_of_inputs() {
        // sqrt((2 * E - 2 * U - L^2 / (m * r^2)) / m): the last term has
        // degree 6 in the column, too large for the terms alone.
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..5)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let target: Vec<f64> = (0..n)
            .map(|i| {
                let (m, e, u, l, r) = (
                    cols[0][i],
                    cols[1][i] + 8.0,
                    cols[2][i],
                    cols[3][i],
                    cols[4][i],
                );
                ((2.0 * e - 2.0 * u - l * l / (m * r * r)) / m).sqrt()
            })
            .collect();
        let mut columns = cols;
        columns[1] = columns[1].iter().map(|e| e + 8.0).collect();
        columns.push(target);
        let t = table(&["m", "E", "U", "L", "r", "v"], columns, vec![None; 6]);
        let rows: Vec<usize> = (0..n).collect();
        let config = ScanConfig::default();
        assert!(sparse_sum(&t, &[0, 1, 2, 3, 4], 5, &rows, &config).is_none());
        let (f, matched) =
            sparse_scaled(&t, &[0, 1, 2, 3, 4], 5, &rows, &config).expect("a scaled sum");
        assert_eq!(matched.len(), n);
        let text = f.display_with(&t.names).to_string();
        assert!(text.starts_with("sqrt(") && text.contains("L^2"), "{text}");
    }

    #[test]
    fn a_column_known_to_few_digits_gets_no_scaled_sum() {
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..3)
            .map(|k| (0..n).map(|i| noise(i, k)).collect())
            .collect();
        let target: Vec<f64> = (0..n)
            .map(|i| (cols[0][i] * cols[1][i].powi(3) / (1.0 + cols[2][i])).round())
            .collect();
        let mut columns = cols;
        columns.push(target);
        let t = table(
            &["a", "b", "c", "y"],
            columns,
            vec![None, None, None, Some(0)],
        );
        let rows: Vec<usize> = (0..n).collect();
        assert!(sparse_scaled(&t, &[0, 1, 2], 3, &rows, &ScanConfig::default()).is_none());
    }

    #[test]
    fn finds_a_quotient_of_waves() {
        // Int_0 * sin(n * theta / 2)^2 / sin(theta / 2)^2, which is
        // Int_0 * (1 - cos(n * theta)) / (1 - cos(theta)).
        let n = 300;
        // Values in [1, 5) that do not follow one another.
        let random = |i: usize, k: usize| {
            let h = ((i * 3 + k) as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 11;
            1.0 + 4.0 * (h as f64 / (1u64 << 53) as f64)
        };
        let i0: Vec<f64> = (0..n).map(|i| random(i, 0)).collect();
        let theta: Vec<f64> = (0..n).map(|i| random(i, 1)).collect();
        let k: Vec<f64> = (0..n).map(|i| random(i, 2)).collect();
        let target: Vec<f64> = (0..n)
            .map(|i| {
                let (s, h) = ((k[i] * theta[i] / 2.0).sin(), (theta[i] / 2.0).sin());
                i0[i] * s * s / (h * h)
            })
            .collect();
        let t = table(
            &["Int_0", "theta", "n", "I"],
            vec![i0, theta, k, target],
            vec![None; 4],
        );
        let rows: Vec<usize> = (0..n).collect();
        let (f, matched) =
            sparse_waves(&t, &[0, 1, 2], 3, &rows, &ScanConfig::default()).expect("a quotient");
        assert_eq!(matched.len(), n);
        let text = f.display_with(&t.names).to_string();
        assert!(
            text.contains("cos(theta)") && text.contains(" / "),
            "{text}"
        );
    }
}
