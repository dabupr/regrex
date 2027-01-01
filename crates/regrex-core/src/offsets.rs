//! Sums that leave an amount of a few values.
//!
//! A taxi ride's `total` is `fare + tip + tolls` plus a surcharge of a few
//! amounts (0.50 at night, 2.50 in Manhattan…), set by things the table
//! doesn't hold. No single formula holds on most rows, so the scan finds
//! none. [`offsets`] finds such sums: columns whose sum, taken from a
//! column with no formula, leaves one of a few amounts on nearly every row.

use crate::scan::{DerivedColumn, Table};
use std::collections::HashMap;

/// A column that is a sum of other columns plus one of a few amounts.
#[derive(Debug, Clone, PartialEq)]
pub struct Offset {
    /// The column.
    pub target: usize,
    /// The columns summed, in increasing order.
    pub inputs: Vec<usize>,
    /// The amounts and the rows with each, most rows first.
    pub amounts: Vec<(f64, usize)>,
    /// Rows where the column is the sum plus one of the amounts.
    pub matched: usize,
    /// Rows where the column and the inputs all have values.
    pub checked: usize,
}

/// Amounts an offset takes at most.
const MAX_AMOUNTS: usize = 10;
/// Share of the rows the amounts must cover.
const COVERED: f64 = 0.95;
/// Share of the rows the most common amount may hold at most: above it, the
/// sum plus that amount is a formula with exceptions, which the scan finds.
const MAX_COMMON: f64 = 0.9;
/// Share of the rows the second amount must hold, at least.
const MIN_SECOND: f64 = 0.02;
/// Values the column must take, at least, per amount.
const VALUES_PER_AMOUNT: usize = 10;
/// Columns summed, at most, and at least.
const MAX_TERMS: usize = 4;
const MIN_TERMS: usize = 2;
/// Candidate columns tried per target, most correlated first.
const MAX_CANDIDATES: usize = 12;
/// Rows a column needs to be tried.
const MIN_ROWS: usize = 50;

/// The columns of `table` with no formula in `derived` that are a sum of
/// 2 to 4 other columns plus one of a few amounts on nearly every row, with
/// that sum (the one covering most rows, then the shortest).
/// Columns in `skip` are not tried (on a very wide table, those that follow
/// no other column).
pub fn offsets(table: &Table, derived: &[DerivedColumn], skip: &[usize]) -> Vec<Offset> {
    let n = table.n_rows();
    if n < MIN_ROWS {
        return Vec::new();
    }
    let numeric: Vec<usize> = (0..table.columns.len())
        .filter(|&c| {
            !table.is_category(c)
                && !table.is_timestamp(c)
                && table.decimals.get(c).copied().flatten().is_some()
                && distinct(&table.columns[c], 3) >= 3
        })
        .collect();
    let targets: Vec<usize> = numeric
        .iter()
        .copied()
        .filter(|&t| !derived.iter().any(|d| d.target == t) && !skip.contains(&t))
        .collect();
    let one = |&t: &usize| offset_of(table, t, &numeric);
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        targets.par_iter().filter_map(one).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        targets.iter().filter_map(one).collect()
    }
}

fn offset_of(table: &Table, target: usize, numeric: &[usize]) -> Option<Offset> {
    let y = &table.columns[target];
    // The amounts are one in ten of the values at most.
    let values = distinct(y, VALUES_PER_AMOUNT * MAX_AMOUNTS);
    if values < VALUES_PER_AMOUNT * 2 {
        return None;
    }
    let max_amounts = (values / VALUES_PER_AMOUNT).min(MAX_AMOUNTS);
    let mut others: Vec<(f64, usize)> = numeric
        .iter()
        .copied()
        .filter(|&c| c != target)
        .map(|c| (correlation(&table.columns[c], y).abs(), c))
        .filter(|(r, _)| r.is_finite())
        .collect();
    others.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let others: Vec<usize> = others
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, c)| c)
        .collect();
    let mut best: Option<Offset> = None;
    for size in MIN_TERMS..=MAX_TERMS.min(others.len()) {
        for subset in subsets(others.len(), size) {
            let mut inputs: Vec<usize> = subset.iter().map(|&i| others[i]).collect();
            inputs.sort_unstable();
            let Some(found) = amounts(table, target, &inputs, max_amounts) else {
                continue;
            };
            if best.as_ref().is_none_or(|b| found.matched > b.matched) {
                best = Some(found);
            }
        }
        // A shorter sum that covers the rows is the one.
        if best.is_some() {
            break;
        }
    }
    best
}

/// `target - sum of inputs` on every row, when at most `max_amounts` values
/// of it cover the rows as an offset must.
fn amounts(table: &Table, target: usize, inputs: &[usize], max_amounts: usize) -> Option<Offset> {
    let decimals = std::iter::once(target)
        .chain(inputs.iter().copied())
        .map(|c| table.decimals.get(c).copied().flatten())
        .try_fold(0u32, |d, c| c.map(|c| d.max(c)))?;
    let scale = 10f64.powi(decimals.min(9) as i32);
    let y = &table.columns[target];
    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut checked = 0;
    for r in 0..table.n_rows() {
        let mut rest = y[r];
        for &c in inputs {
            rest -= table.columns[c][r];
        }
        if !rest.is_finite() {
            continue;
        }
        checked += 1;
        *counts.entry((rest * scale).round() as i64).or_insert(0) += 1;
        // Far more values than amounts: not an offset.
        if counts.len() > 20 * MAX_AMOUNTS {
            return None;
        }
    }
    if checked < MIN_ROWS {
        return None;
    }
    let mut amounts: Vec<(i64, usize)> = counts.into_iter().collect();
    amounts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    // Amounts that hold one row in a hundred or more.
    amounts.retain(|&(_, k)| k * 100 >= checked);
    amounts.truncate(max_amounts);
    let matched: usize = amounts.iter().map(|a| a.1).sum();
    let share = |k: usize| k as f64 / checked as f64;
    if amounts.len() < 2
        || share(matched) < COVERED
        || share(amounts[0].1) > MAX_COMMON
        || share(amounts[1].1) < MIN_SECOND
        // Off by a unit of the last digit per term: the terms were rounded.
        || amounts.iter().all(|a| a.0.unsigned_abs() <= inputs.len() as u64)
    {
        return None;
    }
    // A term of as few values as there are amounts makes them itself
    // (`ounces`, 12 or 16, in `id = count + ounces - 12 or 16`).
    if inputs
        .iter()
        .any(|&c| distinct(&table.columns[c], amounts.len() + 1) <= amounts.len())
    {
        return None;
    }
    // Every term must count: when the column less the other terms is one
    // value on most rows (`id - count = -1`), the sum is that relation with
    // a column of few values added (`ounces`, 12 or 16).
    for skip in 0..inputs.len() {
        let others: Vec<usize> = inputs
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != skip)
            .map(|(_, &c)| c)
            .collect();
        if most_common_share(table, target, &others, scale) >= 0.5 {
            return None;
        }
    }
    Some(Offset {
        target,
        inputs: inputs.to_vec(),
        amounts: amounts
            .iter()
            .map(|&(v, k)| (v as f64 / scale, k))
            .collect(),
        matched,
        checked,
    })
}

/// Share of the rows where `target - sum of inputs` takes its most common
/// value, rounded to `1 / scale`.
fn most_common_share(table: &Table, target: usize, inputs: &[usize], scale: f64) -> f64 {
    let y = &table.columns[target];
    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut checked = 0;
    for r in 0..table.n_rows() {
        let rest = inputs
            .iter()
            .fold(y[r], |rest, &c| rest - table.columns[c][r]);
        if rest.is_finite() {
            checked += 1;
            *counts.entry((rest * scale).round() as i64).or_insert(0) += 1;
        }
    }
    let most = counts.values().copied().max().unwrap_or(0);
    most as f64 / checked.max(1) as f64
}

/// Every set of `k` of `0..n`, in increasing order.
fn subsets(n: usize, k: usize) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut current = Vec::with_capacity(k);
    fn walk(start: usize, n: usize, k: usize, current: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if current.len() == k {
            out.push(current.clone());
            return;
        }
        for i in start..n {
            current.push(i);
            walk(i + 1, n, k, current, out);
            current.pop();
        }
    }
    walk(0, n, k, &mut current, &mut out);
    out
}

/// Different finite values of `x`, counted up to `limit`.
fn distinct(x: &[f64], limit: usize) -> usize {
    let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
    for v in x.iter().filter(|v| v.is_finite()) {
        seen.insert(v.to_bits());
        if seen.len() >= limit {
            break;
        }
    }
    seen.len()
}

/// The correlation of `x` and `y` on the rows where both are finite.
fn correlation(x: &[f64], y: &[f64]) -> f64 {
    let both = || {
        x.iter()
            .zip(y)
            .filter(|(a, b)| a.is_finite() && b.is_finite())
    };
    let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for (a, b) in both() {
        n += 1.0;
        sx += a;
        sy += b;
    }
    if n < 3.0 {
        return 0.0;
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in both() {
        sxy += (a - mx) * (b - my);
        sxx += (a - mx) * (a - mx);
        syy += (b - my) * (b - my);
    }
    sxy / (sxx * syy).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_total_with_a_surcharge_of_a_few_amounts() {
        // total = fare + tip + a surcharge of 0.5, 1 or 3.3.
        let n = 300;
        let fare: Vec<f64> = (0..n)
            .map(|i| 5.0 + ((i * 37) % 200) as f64 * 0.5)
            .collect();
        let tip: Vec<f64> = (0..n).map(|i| ((i * 13) % 50) as f64 * 0.1).collect();
        let surcharge = [0.5, 1.0, 3.3];
        let total: Vec<f64> = (0..n)
            .map(|i| ((fare[i] + tip[i] + surcharge[(i * 7) % 3]) * 100.0).round() / 100.0)
            .collect();
        let noise: Vec<f64> = (0..n).map(|i| ((i * 91) % 97) as f64).collect();
        let t = Table {
            names: vec!["fare".into(), "tip".into(), "noise".into(), "total".into()],
            columns: vec![fare, tip, noise, total],
            decimals: vec![Some(1), Some(1), Some(0), Some(2)],
            ..Table::default()
        };
        let found = offsets(&t, &[], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].target, 3);
        assert_eq!(found[0].inputs, vec![0, 1]);
        let mut values: Vec<f64> = found[0].amounts.iter().map(|a| a.0).collect();
        values.sort_by(f64::total_cmp);
        assert_eq!(values, vec![0.5, 1.0, 3.3]);
        assert_eq!(found[0].matched, n);
    }

    #[test]
    fn unrelated_columns_leave_no_offset() {
        let n = 300;
        let a: Vec<f64> = (0..n).map(|i| ((i * 37) % 101) as f64).collect();
        let b: Vec<f64> = (0..n).map(|i| ((i * 53) % 89) as f64).collect();
        let c: Vec<f64> = (0..n).map(|i| ((i * 17) % 113) as f64).collect();
        let t = Table {
            names: vec!["a".into(), "b".into(), "c".into()],
            columns: vec![a, b, c],
            decimals: vec![Some(0); 3],
            ..Table::default()
        };
        assert!(offsets(&t, &[], &[]).is_empty());
    }
}
