//! Linear maps of two inputs, `y = a * x1 + b * x2 + c`, and inputs that
//! barely vary.
//!
//! A change of coordinates (a shift with a tiny rotation), a weighted score
//! or a sum with fitted weights is a plain linear combination of two
//! columns. The enumeration fits at most one constant per formula, so it
//! cannot write it; it then finds look-alikes that use a third column which
//! barely varies (a latitude, a year, a temperature in kelvin) to soak up
//! the part of the offset a single constant cannot. Fitting the linear map
//! directly finds the real relation, with a much smaller error.
//!
//! `near_constant_inputs` names the inputs of a formula that barely vary,
//! so the confidence can say that they may stand in for a constant.

use crate::expr::{BinaryOp, Expr};
use crate::scan::{matching_rows, Table};

/// Rows the linear map is fitted on: enough to pin three constants on a
/// large table, few enough to stay quick.
const FIT_ROWS: usize = 4000;
/// Inputs, most related first, paired with each other.
const MAX_INPUTS: usize = 6;
/// Fewer rows than this and three fitted constants could fit by chance.
pub(crate) const MIN_ROWS: usize = 30;
/// An input that changes the value by less than this many tolerances over
/// its whole range adds nothing: the map is then one of a single input,
/// which the enumeration writes better.
const MIN_EFFECT: f64 = 4.0;

/// A map with its rows, median error, scale gap, constants and inputs.
type Candidate = (Expr, Vec<usize>, f64, f64, [f64; 3], usize, usize);

/// The best linear map `a * x1 + b * x2 + c` of two of `inputs` for column
/// `target` on `rows`, with the rows it matches within `tolerance`.
pub(crate) fn linear_map(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    tolerance: &dyn Fn(usize) -> f64,
) -> Option<(Expr, Vec<usize>)> {
    if rows.len() < MIN_ROWS {
        return None;
    }
    let y = &table.columns[target];
    let sample = spread(rows, FIT_ROWS);
    let typical_tol = {
        let mut t: Vec<f64> = sample.iter().map(|&r| tolerance(r)).collect();
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    };
    let inputs: Vec<usize> = inputs
        .iter()
        .copied()
        .filter(|&c| c != target && !table.is_category(c))
        .take(MAX_INPUTS)
        .collect();
    let mut best: Option<Candidate> = None;
    for (i, &x1) in inputs.iter().enumerate() {
        for &x2 in &inputs[i + 1..] {
            let Some((a, b, c)) = fit(table, x1, x2, y, &sample) else {
                continue;
            };
            // Refit on the rows the first fit gets right, so a few wrong
            // rows do not pull the constants.
            let close: Vec<usize> = sample
                .iter()
                .copied()
                .filter(|&r| {
                    let p = a * table.columns[x1][r] + b * table.columns[x2][r] + c;
                    (p - y[r]).abs() <= 10.0 * tolerance(r)
                })
                .collect();
            let (a, b, c) = if close.len() >= MIN_ROWS && close.len() < sample.len() {
                fit(table, x1, x2, y, &close).unwrap_or((a, b, c))
            } else {
                (a, b, c)
            };
            let close: Vec<usize> = sample
                .iter()
                .copied()
                .filter(|&r| {
                    let p = a * table.columns[x1][r] + b * table.columns[x2][r] + c;
                    (p - y[r]).abs() <= 2.0 * tolerance(r)
                })
                .collect();
            let (a, b, c) = if close.len() >= MIN_ROWS {
                let tight = minimax(table, x1, x2, y, &close, (a, b, c));
                let hits = |(a, b, c): (f64, f64, f64)| {
                    close
                        .iter()
                        .filter(|&&r| {
                            let p = a * table.columns[x1][r] + b * table.columns[x2][r] + c;
                            (p - y[r]).abs() <= tolerance(r)
                        })
                        .count()
                };
                if hits(tight) >= hits((a, b, c)) {
                    tight
                } else {
                    (a, b, c)
                }
            } else {
                (a, b, c)
            };
            let effect = |coef: f64, x: usize| coef.abs() * range(&table.columns[x], &sample);
            if effect(a, x1) < MIN_EFFECT * typical_tol || effect(b, x2) < MIN_EFFECT * typical_tol
            {
                continue;
            }
            let formula = map(a, x1, b, x2, c);
            let matched = matching_rows(&formula, table, rows, y, tolerance);
            let err = median_error(&formula, table, &sample, y);
            // Between maps about as good (a latitude follows the northing
            // closely), the one whose inputs are of the target's size is the
            // same kind of quantity: metres from metres, not from degrees.
            let kind = scale_gap(table, &[x1, x2], y, &sample);
            let better = match &best {
                None => true,
                Some((_, m, e, k, ..)) => {
                    matched.len() > m.len()
                        || matched.len() == m.len()
                            && if err < 0.8 * *e || *e < 0.8 * err {
                                err < *e
                            } else {
                                kind < *k
                            }
                }
            };
            if better {
                best = Some((formula, matched, err, kind, [a, b, c], x1, x2));
            }
        }
    }
    let (formula, matched, _, _, coefs, x1, x2) = best?;
    Some(snapped(table, y, rows, tolerance, coefs, x1, x2, &matched).unwrap_or((formula, matched)))
}

/// The map with its constants written short, `total - bill` for
/// `1.0000002 * total - bill - 1e-07` when two inputs follow each other
/// (#568), when it still matches as many rows. A change of coordinates
/// keeps its long constants.
#[allow(clippy::too_many_arguments)]
fn snapped(
    table: &Table,
    y: &[f64],
    rows: &[usize],
    tolerance: &dyn Fn(usize) -> f64,
    mut coefs: [f64; 3],
    x1: usize,
    x2: usize,
    matched: &[usize],
) -> Option<(Expr, Vec<usize>)> {
    let holds = |k: &[f64; 3]| {
        matching_rows(
            &short_map(k[0], x1, k[1], x2, k[2]),
            table,
            matched,
            y,
            tolerance,
        )
        .len()
            == matched.len()
    };
    let before = coefs;
    for i in [2, 0, 1] {
        let keeps = |v: f64| {
            let mut k = coefs;
            k[i] = v;
            holds(&k)
        };
        coefs[i] = crate::sums::round_nicely(coefs[i], &keeps);
    }
    if coefs == before || coefs[0] == 0.0 || coefs[1] == 0.0 {
        return None;
    }
    let formula = short_map(coefs[0], x1, coefs[1], x2, coefs[2]);
    let m = matching_rows(&formula, table, rows, y, tolerance);
    (m.len() >= matched.len()).then_some((formula, m))
}

/// `a * x1 + b * x2 + c` with a unit factor and a zero shift left out.
fn short_map(a: f64, x1: usize, b: f64, x2: usize, c: f64) -> Expr {
    let term = |k: f64, x: usize| {
        if k == 1.0 {
            Expr::Var(x)
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(k), Expr::Var(x))
        }
    };
    let (first, second) = if a < 0.0 && b > 0.0 {
        ((b, x2), (a, x1))
    } else {
        ((a, x1), (b, x2))
    };
    let sum = if second.0 < 0.0 {
        Expr::binary(
            BinaryOp::Sub,
            term(first.0, first.1),
            term(-second.0, second.1),
        )
    } else {
        Expr::binary(
            BinaryOp::Add,
            term(first.0, first.1),
            term(second.0, second.1),
        )
    };
    match c {
        0.0 => sum,
        c if c < 0.0 => Expr::binary(BinaryOp::Sub, sum, Expr::Const(-c)),
        c => Expr::binary(BinaryOp::Add, sum, Expr::Const(c)),
    }
}

/// Least squares `y = a * x1 + b * x2 + c` on `rows`, centred so that
/// coordinates in the millions keep their precision.
fn fit(table: &Table, x1: usize, x2: usize, y: &[f64], rows: &[usize]) -> Option<(f64, f64, f64)> {
    fit_weighted(table, x1, x2, y, rows, &vec![1.0; rows.len()])
}

/// Weighted least squares, `weights` aligned with `rows`.
fn fit_weighted(
    table: &Table,
    x1: usize,
    x2: usize,
    y: &[f64],
    rows: &[usize],
    weights: &[f64],
) -> Option<(f64, f64, f64)> {
    let (c1, c2) = (&table.columns[x1], &table.columns[x2]);
    let pairs: Vec<(usize, f64)> = rows
        .iter()
        .copied()
        .zip(weights.iter().copied())
        .filter(|&(r, w)| c1[r].is_finite() && c2[r].is_finite() && y[r].is_finite() && w > 0.0)
        .collect();
    if pairs.len() < MIN_ROWS {
        return None;
    }
    let total: f64 = pairs.iter().map(|p| p.1).sum();
    let mean = |v: &[f64]| pairs.iter().map(|&(r, w)| w * v[r]).sum::<f64>() / total;
    let (m1, m2, my) = (mean(c1), mean(c2), mean(y));
    let (mut s11, mut s12, mut s22, mut s1y, mut s2y) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &(r, w) in &pairs {
        let (u, v, t) = (c1[r] - m1, c2[r] - m2, y[r] - my);
        s11 += w * u * u;
        s12 += w * u * v;
        s22 += w * v * v;
        s1y += w * u * t;
        s2y += w * v * t;
    }
    let det = s11 * s22 - s12 * s12;
    // Two inputs that move together cannot be told apart.
    if det.is_nan() || det.abs() <= 1e-9 * s11 * s22 {
        return None;
    }
    let a = (s1y * s22 - s2y * s12) / det;
    let b = (s2y * s11 - s1y * s12) / det;
    let c = my - a * m1 - b * m2;
    (a.is_finite() && b.is_finite() && c.is_finite()).then_some((a, b, c))
}

/// Rounds of reweighting towards the smallest largest error.
const MINIMAX_ROUNDS: usize = 40;

/// The map with the smallest largest error on `rows` (Lawson's
/// reweighting): a column computed exactly and then rounded is within half
/// a unit everywhere, which least squares, pulled by the rounding noise,
/// misses on a few percent of the rows.
fn minimax(
    table: &Table,
    x1: usize,
    x2: usize,
    y: &[f64],
    rows: &[usize],
    start: (f64, f64, f64),
) -> (f64, f64, f64) {
    let worst = |(a, b, c): (f64, f64, f64)| {
        rows.iter()
            .map(|&r| (a * table.columns[x1][r] + b * table.columns[x2][r] + c - y[r]).abs())
            .fold(0.0, f64::max)
    };
    let mut weights = vec![1.0 / rows.len() as f64; rows.len()];
    let mut best = (start, worst(start));
    for _ in 0..MINIMAX_ROUNDS {
        let Some(m) = fit_weighted(table, x1, x2, y, rows, &weights) else {
            break;
        };
        let w = worst(m);
        if w < best.1 {
            best = (m, w);
        }
        let (a, b, c) = m;
        let mut total = 0.0;
        for (k, &r) in rows.iter().enumerate() {
            let e = (a * table.columns[x1][r] + b * table.columns[x2][r] + c - y[r]).abs();
            weights[k] *= e.max(1e-300);
            total += weights[k];
        }
        if total.is_nan() || total <= 0.0 {
            break;
        }
        weights.iter_mut().for_each(|w| *w /= total);
    }
    best.0
}

fn map(a: f64, x1: usize, b: f64, x2: usize, c: f64) -> Expr {
    let term = |k: f64, x: usize| {
        if k == 1.0 {
            Expr::Var(x)
        } else if (k - 1.0).abs() < 1e-4 {
            // `0.9999998 * x` would print as `1 * x`: write it `x - 2e-07 * x`.
            Expr::binary(
                BinaryOp::Add,
                Expr::Var(x),
                Expr::binary(BinaryOp::Mul, Expr::Const(k - 1.0), Expr::Var(x)),
            )
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(k), Expr::Var(x))
        }
    };
    Expr::binary(
        BinaryOp::Add,
        Expr::binary(BinaryOp::Add, term(a, x1), term(b, x2)),
        Expr::Const(c),
    )
}

/// Median of `|formula - y|` over `rows`.
pub(crate) fn median_error(formula: &Expr, table: &Table, rows: &[usize], y: &[f64]) -> f64 {
    let mut row_values = vec![0.0; table.columns.len()];
    let read = crate::scan::formula_inputs(formula);
    let mut errors: Vec<f64> = rows
        .iter()
        .map(|&r| {
            for &c in &read {
                row_values[c] = table.columns[c][r];
            }
            (formula.eval_row(&row_values, &[]) - y[r]).abs()
        })
        .filter(|e| e.is_finite())
        .collect();
    if errors.is_empty() {
        return f64::INFINITY;
    }
    let mid = errors.len() / 2;
    *errors.select_nth_unstable_by(mid, f64::total_cmp).1
}

/// The share of its typical size over which a column varies (from the 1st
/// to the 99th percentile), below which it barely varies.
pub(crate) const NEAR_CONSTANT_SPREAD: f64 = 0.01;

/// Inputs of `formula` whose values barely vary on `rows` (from the 1st to
/// the 99th percentile, less than 1% of their typical size), while the
/// formula fits constants: such an input may stand in for a constant, its
/// small changes soaking up an error instead of meaning anything.
pub(crate) fn near_constant_inputs(
    table: &Table,
    formula: &Expr,
    target: usize,
    rows: &[usize],
) -> Vec<usize> {
    if crate::confidence::fitted_constants(formula) == 0 {
        return Vec::new();
    }
    let mut vars = Vec::new();
    crate::scan::collect_vars(formula, &mut vars);
    vars.sort_unstable();
    vars.dedup();
    if vars.len() < 2 {
        return Vec::new();
    }
    let sample = spread(rows, FIT_ROWS);
    vars.into_iter()
        .filter(|&c| {
            let mut v: Vec<f64> = sample
                .iter()
                .map(|&r| table.columns[c][r])
                .filter(|v| v.is_finite())
                .collect();
            if v.len() < MIN_ROWS {
                return false;
            }
            v.sort_by(f64::total_cmp);
            let (lo, hi) = (v[v.len() / 100], v[v.len() - 1 - v.len() / 100]);
            let size = v[v.len() / 2].abs();
            hi > lo
                && size > 0.0
                && (hi - lo) < NEAR_CONSTANT_SPREAD * size
                && effect(table, formula, c, lo, hi, &sample)
                    < NEAR_CONSTANT_SPREAD * range(&table.columns[target], &sample)
        })
        .collect()
}

/// The typical change of `formula` on `rows` when column `c` goes from
/// `lo` to `hi`, the others staying as they are.
fn effect(table: &Table, formula: &Expr, c: usize, lo: f64, hi: f64, rows: &[usize]) -> f64 {
    let mut row_values = vec![0.0; table.columns.len()];
    let read = crate::scan::formula_inputs(formula);
    let mut changes: Vec<f64> = rows
        .iter()
        .map(|&r| {
            for &k in &read {
                row_values[k] = table.columns[k][r];
            }
            row_values[c] = lo;
            let a = formula.eval_row(&row_values, &[]);
            row_values[c] = hi;
            (formula.eval_row(&row_values, &[]) - a).abs()
        })
        .filter(|d| d.is_finite())
        .collect();
    if changes.is_empty() {
        return 0.0;
    }
    let mid = changes.len() / 2;
    *changes.select_nth_unstable_by(mid, f64::total_cmp).1
}

/// How far, in orders of magnitude, the typical sizes of `inputs` are
/// from that of the target, summed.
fn scale_gap(table: &Table, inputs: &[usize], y: &[f64], rows: &[usize]) -> f64 {
    let size = |v: &[f64]| {
        let mut a: Vec<f64> = rows
            .iter()
            .map(|&r| v[r].abs())
            .filter(|v| v.is_finite())
            .collect();
        if a.is_empty() {
            return 1.0;
        }
        let mid = a.len() / 2;
        a.select_nth_unstable_by(mid, f64::total_cmp).1.max(1e-12)
    };
    let target = size(y);
    inputs
        .iter()
        .map(|&c| (size(&table.columns[c]) / target).log10().abs())
        .sum()
}

fn range(x: &[f64], rows: &[usize]) -> f64 {
    let (lo, hi) = rows
        .iter()
        .map(|&r| x[r])
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    if hi > lo {
        hi - lo
    } else {
        0.0
    }
}

fn spread(rows: &[usize], size: usize) -> Vec<usize> {
    if rows.len() <= size {
        return rows.to_vec();
    }
    (0..size).map(|i| rows[i * rows.len() / size]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(columns: Vec<Vec<f64>>, decimals: Vec<Option<u32>>) -> Table {
        Table {
            names: (0..columns.len()).map(|i| format!("c{i}")).collect(),
            units: vec![None; columns.len()],
            columns,
            decimals,
            ..Table::default()
        }
    }

    #[test]
    fn finds_a_shift_with_a_tiny_rotation() {
        let n = 500;
        let x: Vec<f64> = (0..n).map(|i| 430_000.0 + 7.3 * i as f64).collect();
        let y: Vec<f64> = (0..n)
            .map(|i| 4_580_000.0 + 11.0 * i as f64 + 300.0 * ((i as f64) * 0.05).sin())
            .collect();
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let x2: Vec<f64> = (0..n)
            .map(|i| round(0.999_999_7 * x[i] - 5e-6 * y[i] - 25.0))
            .collect();
        let t = table(vec![x, y, x2], vec![Some(3), Some(3), Some(3)]);
        let tol = |_r: usize| 0.0005 * 1.000_001;
        let rows: Vec<usize> = (0..n).collect();
        let (f, m) = linear_map(&t, &[0, 1], 2, &rows, &tol).unwrap();
        assert_eq!(m.len(), n, "{}", f.display_with(&t.names));
    }

    #[test]
    fn writes_a_map_of_nearly_proportional_inputs_short() {
        // tip = total - bill, where tip is 15 % of bill in cents (#568).
        let cents = |v: f64| (v * 100.0).round() / 100.0;
        let bill: Vec<f64> = (0..60)
            .map(|i| cents(10.0 + 3.17 * i as f64 + (i * i % 7) as f64))
            .collect();
        let tip: Vec<f64> = bill.iter().map(|&b| cents(0.15 * b)).collect();
        let total: Vec<f64> = bill.iter().zip(&tip).map(|(b, t)| cents(b + t)).collect();
        let t = table(vec![bill, total, tip], vec![Some(2), Some(2), Some(2)]);
        let tol = |_r: usize| 0.005 * 1.000_001;
        let rows: Vec<usize> = (0..60).collect();
        let (f, m) = linear_map(&t, &[0, 1], 2, &rows, &tol).unwrap();
        assert_eq!(m.len(), 60);
        assert_eq!(f.display_with(&t.names).to_string(), "c1 - c0");
    }

    #[test]
    fn names_inputs_that_barely_vary() {
        let n = 200;
        let x: Vec<f64> = (0..n).map(|i| 1000.0 + i as f64).collect();
        let lat: Vec<f64> = (0..n).map(|i| 41.3 + 0.001 * i as f64).collect();
        let t = table(vec![x, lat], vec![Some(0), Some(3)]);
        let f = Expr::binary(
            BinaryOp::Sub,
            Expr::binary(BinaryOp::Sub, Expr::Var(0), Expr::Var(1)),
            Expr::Const(12.5),
        );
        let rows: Vec<usize> = (0..n).collect();
        assert_eq!(near_constant_inputs(&t, &f, 0, &rows), vec![1]);
    }
}
