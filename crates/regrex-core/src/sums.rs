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

/// A product of inputs with small powers, as (column, power).
type Term = Vec<(usize, i32)>;

/// Every term of at most [`MAX_FACTORS`] of `inputs` with powers in
/// [`POWERS`] and degree at most [`MAX_DEGREE`], and the constant 1.
fn terms(inputs: &[usize]) -> Vec<Term> {
    let mut out: Vec<Term> = vec![Vec::new()];
    fn go(inputs: &[usize], from: usize, current: &mut Term, out: &mut Vec<Term>) {
        for i in from..inputs.len() {
            for &p in &POWERS {
                let degree: i32 = current.iter().map(|f| f.1.abs()).sum::<i32>() + p.abs();
                if degree > MAX_DEGREE {
                    continue;
                }
                current.push((inputs[i], p));
                out.push(current.clone());
                if current.len() < MAX_FACTORS {
                    go(inputs, i + 1, current, out);
                }
                current.pop();
            }
        }
    }
    go(inputs, 0, &mut Vec::new(), &mut out);
    out
}

fn value(table: &Table, term: &Term, r: usize) -> f64 {
    term.iter()
        .map(|&(c, p)| table.columns[c][r].powi(p))
        .product()
}

/// Solves the least squares problem `a * x = y` for the few columns of
/// `a` (one per term), by the normal equations with pivoting.
fn least_squares(a: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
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
    let power = |c: usize, p: i32| {
        if p.abs() == 2 {
            Expr::unary(UnaryOp::Square, Expr::Var(c))
        } else {
            Expr::Var(c)
        }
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
    if inputs.is_empty() || rows.len() < ROWS_PER_TERM * 3 {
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
    let y: Vec<f64> = fit.iter().map(|&r| y_all[r]).collect();
    let mut library: Vec<(Term, Vec<f64>, f64)> = Vec::new();
    for t in terms(inputs) {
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
    let fit_tolerance: Vec<f64> = fit.iter().map(|&r| tolerance(r)).collect();
    // Terms scaled to unit length, their Gram matrix and their products
    // with the column: any subset is then fitted in k^3 steps.
    let l = library.len();
    let unit: Vec<Vec<f64>> = library
        .iter()
        .map(|(_, v, n)| v.iter().map(|x| x / n).collect())
        .collect();
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(p, q)| p * q).sum::<f64>();
    let mut gram = vec![vec![0.0; l]; l];
    for a in 0..l {
        for b in a..l {
            let g = dot(&unit[a], &unit[b]);
            gram[a][b] = g;
            gram[b][a] = g;
        }
    }
    let ty: Vec<f64> = unit.iter().map(|u| dot(u, &y)).collect();
    let yy = dot(&y, &y);
    // The squared error of the best fit on a subset, by the normal
    // equations.
    let sse = |set: &[usize]| -> Option<f64> {
        let k = set.len();
        let mut m: Vec<Vec<f64>> = set
            .iter()
            .map(|&a| {
                let mut row: Vec<f64> = set.iter().map(|&b| gram[a][b]).collect();
                row.push(ty[a]);
                row
            })
            .collect();
        for col in 0..k {
            let pivot = (col..k).max_by(|&p, &q| m[p][col].abs().total_cmp(&m[q][col].abs()))?;
            m.swap(col, pivot);
            let d = m[col][col];
            if d.abs() < 1e-12 {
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
        let explained: f64 = (0..k).map(|i| m[i][k] / m[i][i] * ty[set[i]]).sum();
        Some(yy - explained)
    };
    // Fits a set of terms on the fit rows; when it gives the column there,
    // writes the constants as short as they stay right and checks every
    // row.
    let check = |set: &[usize]| -> Option<(Expr, Vec<usize>)> {
        let a: Vec<Vec<f64>> = set.iter().map(|&i| library[i].1.clone()).collect();
        let coef = least_squares(&a, &y)?;
        let close = (0..fit.len())
            .filter(|&j| {
                let p: f64 = a.iter().zip(&coef).map(|(col, c)| c * col[j]).sum();
                (p - y[j]).abs() <= fit_tolerance[j]
            })
            .count();
        if (close as f64) < config.min_match * fit.len() as f64 {
            return None;
        }
        let mut parts: Vec<(f64, Term)> = set
            .iter()
            .zip(&coef)
            .map(|(&i, &c)| (c, library[i].0.clone()))
            .collect();
        let count = |parts: &[(f64, Term)]| {
            matching_rows(&sum_expr(parts), table, &fit, y_all, &tolerance).len()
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
        let formula = sum_expr(&parts);
        let matched = matching_rows(&formula, table, rows, y_all, &tolerance);
        ((matched.len() as f64) >= config.min_match * rows.len() as f64)
            .then_some((formula, matched))
    };
    // Beam search: every pair, then the best sets grown one term at a
    // time. Greedy picking alone fails on positive inputs, where every
    // term looks like the column.
    let mut beam: Vec<(f64, Vec<usize>)> = Vec::new();
    for a in 0..l {
        for b in a + 1..l {
            if let Some(e) = sse(&[a, b]) {
                beam.push((e, vec![a, b]));
            }
        }
    }
    for k in 2..=MAX_TERMS {
        if rows.len() < ROWS_PER_TERM * (k + 1) || beam.is_empty() {
            break;
        }
        beam.sort_by(|p, q| p.0.total_cmp(&q.0));
        beam.dedup_by(|p, q| p.1 == q.1);
        beam.truncate(BEAM);
        for (_, set) in beam.iter().take(CHECKED) {
            if let Some(found) = check(set) {
                return Some(found);
            }
        }
        if k == MAX_TERMS {
            break;
        }
        let mut next = Vec::new();
        for (_, set) in &beam {
            for c in 0..l {
                if set.contains(&c) {
                    continue;
                }
                let mut grown = set.clone();
                grown.push(c);
                grown.sort_unstable();
                if let Some(e) = sse(&grown) {
                    next.push((e, grown));
                }
            }
        }
        beam = next;
    }
    None
}

#[cfg(test)]
mod tests {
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
    }
}
