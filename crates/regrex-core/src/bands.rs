//! Bands: a line in one column that bends at a few break points and stays
//! continuous, as tax in bands of income, a tariff by blocks of use or
//! shipping by weight (#441).
//!
//! `tax = 0.1 * income + 0.1 * max(income - 20000, 0) + 0.15 *
//! max(income - 60000, 0)`: the rows sorted by the column fall into runs on
//! straight lines; where two lines meet is a break point. The break points
//! and rates are rounded to the shortest numbers that still hold.

use crate::expr::{BinaryOp, Expr};
use crate::scan::{matching_rows, row_tolerance, ScanConfig, Table};

/// Most bands (runs on one line) tried.
const MAX_BANDS: usize = 4;
/// Fewest distinct values of the column in each band.
const MIN_BAND_POINTS: usize = 4;
/// Most rows looked at: the break points show on a sample as well.
const MAX_ROWS: usize = 4000;

/// The banded formula of `target` in one of `cols`, and the rows it
/// matches, or `None` when no column gives 2 to [`MAX_BANDS`] bands.
pub(crate) fn bands(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    if rows.len() > MAX_ROWS || rows.len() < 2 * MIN_BAND_POINTS {
        return None;
    }
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for &c in cols {
        let Some(formula) = banded(table, c, target, rows, &tolerance) else {
            continue;
        };
        let m = matching_rows(&formula, table, rows, y, &tolerance);
        if (m.len() as f64) >= config.min_match * rows.len() as f64
            && best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len())
        {
            best = Some((formula, m));
        }
    }
    best
}

fn banded(
    table: &Table,
    c: usize,
    target: usize,
    rows: &[usize],
    tolerance: &dyn Fn(usize) -> f64,
) -> Option<Expr> {
    let (x, y) = (&table.columns[c], &table.columns[target]);
    let mut points: Vec<(f64, f64, f64)> = rows
        .iter()
        .filter(|&&r| x[r].is_finite() && y[r].is_finite())
        .map(|&r| (x[r], y[r], tolerance(r).max(1e-9 * y[r].abs())))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points.dedup_by(|a, b| a.0 == b.0);
    // Runs of points on one line, grown one point at a time.
    let mut runs: Vec<(usize, usize, f64, f64)> = Vec::new();
    let mut start = 0;
    while start < points.len() {
        let mut end = (start + 2).min(points.len());
        let mut line = fit(&points[start..end]);
        while end < points.len() {
            let next = fit(&points[start..=end]);
            if points[start..=end]
                .iter()
                .all(|&(px, py, t)| (next.0 + next.1 * px - py).abs() <= t)
            {
                line = next;
                end += 1;
            } else {
                break;
            }
        }
        if end - start < MIN_BAND_POINTS {
            return None;
        }
        runs.push((start, end, line.0, line.1));
        if runs.len() > MAX_BANDS {
            return None;
        }
        start = end;
    }
    if runs.len() < 2 {
        return None;
    }
    // Where consecutive lines meet, between the runs' last and first point.
    let mut breaks = Vec::new();
    for w in runs.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a.3 - b.3).abs() <= 1e-12 * a.3.abs().max(b.3.abs()) {
            return None;
        }
        let t = (b.2 - a.2) / (a.3 - b.3);
        let (lo, hi) = (points[a.1 - 1].0, points[b.0].0);
        let slack = hi - lo;
        if !(t >= lo - slack && t <= hi + slack) {
            return None;
        }
        breaks.push(short_within(t, lo.min(t), hi.max(t)));
    }
    // One fit over all points with the break points fixed.
    let mut columns = vec![
        vec![1.0; points.len()],
        points.iter().map(|p| p.0).collect(),
    ];
    for &t in &breaks {
        columns.push(points.iter().map(|p| (p.0 - t).max(0.0)).collect());
    }
    let ys: Vec<f64> = points.iter().map(|p| p.1).collect();
    let coef = crate::sums::least_squares(&columns, &ys)?;
    // `0 * x` and `1 * max(...)` are left out (#511).
    let build = |coef: &[f64]| {
        let mut terms: Vec<Expr> = Vec::new();
        if coef[1] != 0.0 {
            terms.push(times(coef[1], Expr::Var(c)));
        }
        for (&t, &k) in breaks.iter().zip(&coef[2..]) {
            let hinge = Expr::binary(
                BinaryOp::Max,
                Expr::binary(BinaryOp::Sub, Expr::Var(c), Expr::Const(t)),
                Expr::Const(0.0),
            );
            if k != 0.0 {
                terms.push(times(k, hinge));
            }
        }
        if coef[0] != 0.0 {
            terms.push(Expr::Const(coef[0]));
        }
        terms
            .into_iter()
            .reduce(|a, b| Expr::binary(BinaryOp::Add, a, b))
            .unwrap_or(Expr::Const(0.0))
    };
    // Each number as short as the points allow.
    let holds = |coef: &[f64]| {
        let e = build(coef);
        points.iter().all(|&(px, py, t)| {
            let mut row = vec![0.0; table.columns.len()];
            row[c] = px;
            (e.eval_row(&row, &[]) - py).abs() <= t
        })
    };
    let y_size = ys.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let x_size = points.iter().fold(0.0f64, |m, p| m.max(p.0.abs()));
    let mut coef = coef;
    if !holds(&coef) {
        return None;
    }
    for i in 0..coef.len() {
        let original = coef[i];
        for digits in 0..6 {
            let size = if i == 0 { 1.0 } else { x_size };
            let candidate = if original.abs() * size < 1e-6 * y_size {
                0.0
            } else {
                round_significant(original, digits + 1)
            };
            coef[i] = candidate;
            if holds(&coef) {
                break;
            }
            coef[i] = original;
        }
    }
    // A rise that stops at a cap, `k * x - k * max(x - t, 0)`, is
    // `min(k * x, k * t)`: a bonus of 5% capped at 500 is
    // `min(0.05 * sales, 500)` (#596).
    if breaks.len() == 1 && coef[1] != 0.0 && (coef[1] + coef[2]).abs() <= 1e-12 * coef[1].abs() {
        let k = coef[1];
        let cap = Expr::binary(
            if k > 0.0 {
                BinaryOp::Min
            } else {
                BinaryOp::Max
            },
            times(k, Expr::Var(c)),
            Expr::Const(round_significant(k * breaks[0], 12)),
        );
        let capped = if coef[0] == 0.0 {
            cap
        } else {
            Expr::binary(BinaryOp::Add, cap, Expr::Const(coef[0]))
        };
        let same = points.iter().all(|&(px, py, t)| {
            let mut row = vec![0.0; table.columns.len()];
            row[c] = px;
            (capped.eval_row(&row, &[]) - py).abs() <= t
        });
        if same {
            return Some(capped);
        }
    }
    Some(build(&coef))
}

/// `k * e`, or `e` alone when `k` is 1.
fn times(k: f64, e: Expr) -> Expr {
    if k == 1.0 {
        e
    } else {
        Expr::binary(BinaryOp::Mul, Expr::Const(k), e)
    }
}

/// Least-squares line `(intercept, slope)` through the points.
fn fit(points: &[(f64, f64, f64)]) -> (f64, f64) {
    let n = points.len() as f64;
    let (sx, sy) = points
        .iter()
        .fold((0.0, 0.0), |(a, b), p| (a + p.0, b + p.1));
    let (mx, my) = (sx / n, sy / n);
    let (sxx, sxy) = points.iter().fold((0.0, 0.0), |(a, b), p| {
        (a + (p.0 - mx) * (p.0 - mx), b + (p.0 - mx) * (p.1 - my))
    });
    if sxx == 0.0 {
        return (my, 0.0);
    }
    let slope = sxy / sxx;
    (my - slope * mx, slope)
}

/// The number with the fewest significant digits in `[lo, hi]`, `t` if
/// none has fewer than it.
fn short_within(t: f64, lo: f64, hi: f64) -> f64 {
    for digits in 1..=8 {
        let v = round_significant(t, digits);
        if v >= lo && v <= hi {
            return v;
        }
    }
    t
}

fn round_significant(v: f64, digits: i32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let scale = 10f64.powi(digits - 1 - v.abs().log10().floor() as i32);
    (v * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tax_in_three_bands() {
        let mut seed = 7u64;
        let (mut income, mut tax) = (Vec::new(), Vec::new());
        for _ in 0..80 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let i = ((seed >> 33) % 120_001) as f64;
            let t = 0.1 * i.min(20000.0)
                + 0.2 * (i.min(60000.0) - 20000.0).max(0.0)
                + 0.35 * (i - 60000.0).max(0.0);
            income.push(i);
            tax.push((t * 100.0).round() / 100.0);
        }
        let table = Table {
            names: vec!["income".into(), "tax".into()],
            columns: vec![income, tax],
            decimals: vec![Some(0), Some(2)],
            ..Table::default()
        };
        let rows: Vec<usize> = (0..80).collect();
        let (e, m) = bands(&table, &[0], 1, &rows, &ScanConfig::default()).expect("bands");
        assert_eq!(
            e.display_with(&table.names).to_string(),
            "0.1 * income + 0.1 * max(income - 20000, 0) + 0.15 * max(income - 60000, 0)"
        );
        assert_eq!(m.len(), 80);
    }

    #[test]
    fn a_capped_rise_is_a_min() {
        // 5% of sales, at most 500 (#596).
        let sales: Vec<f64> = (0..60)
            .map(|i| f64::from(1000 + (i * 3761) % 19000))
            .collect();
        let bonus: Vec<f64> = sales.iter().map(|s| (0.05 * s).min(500.0)).collect();
        let table = Table {
            names: vec!["sales".into(), "bonus".into()],
            columns: vec![sales, bonus],
            decimals: vec![Some(0), Some(2)],
            ..Table::default()
        };
        let rows: Vec<usize> = (0..60).collect();
        let (e, m) = bands(&table, &[0], 1, &rows, &ScanConfig::default()).expect("bands");
        assert_eq!(
            e.display_with(&table.names).to_string(),
            "min(0.05 * sales, 500)"
        );
        assert_eq!(m.len(), 60);
    }

    #[test]
    fn overtime_is_one_hinge_alone() {
        // overtime = max(hours - 40, 0), not `0 * hours + 1 * max(...)`.
        let hours: Vec<f64> = (0..60).map(|i| f64::from(20 + (i * 7) % 36)).collect();
        let overtime: Vec<f64> = hours.iter().map(|h| (h - 40.0).max(0.0)).collect();
        let table = Table {
            names: vec!["hours".into(), "overtime".into()],
            columns: vec![hours, overtime],
            decimals: vec![Some(0), Some(0)],
            ..Table::default()
        };
        let rows: Vec<usize> = (0..60).collect();
        let (e, m) = bands(&table, &[0], 1, &rows, &ScanConfig::default()).expect("bands");
        assert_eq!(
            e.display_with(&table.names).to_string(),
            "max(hours - 40, 0)"
        );
        assert_eq!(m.len(), 60);
    }

    #[test]
    fn no_bands_in_scattered_values() {
        let x: Vec<f64> = (0..60).map(f64::from).collect();
        let y: Vec<f64> = (0..60).map(|i| ((i * 37) % 61) as f64).collect();
        let table = Table {
            names: vec!["x".into(), "y".into()],
            columns: vec![x, y],
            decimals: vec![Some(0), Some(0)],
            ..Table::default()
        };
        let rows: Vec<usize> = (0..60).collect();
        assert!(bands(&table, &[0], 1, &rows, &ScanConfig::default()).is_none());
    }
}
