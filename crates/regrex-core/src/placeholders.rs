//! Values written where a measurement is missing: `0`, `-999`, `9999`, a
//! date of 1900-01-01.
//!
//! Exports often fill a missing value with a placeholder instead of leaving
//! the cell empty. In an ordered table (a profile along a distance, a time
//! series) it shows as a value that jumps far from the rows on both sides
//! and back: heights of `-2.10, 0, 0, 0, -2.10`. Without an order, as a
//! value far outside every other one (`-999` among ages). These rows are
//! wrong, and they are found whatever the column holds.

use crate::profile::Profile;
use crate::scan::Table;

/// Values commonly used for "missing".
const SENTINELS: [f64; 17] = [
    0.0,
    -1.0,
    -9.0,
    -99.0,
    -999.0,
    -9999.0,
    -99999.0,
    99.0,
    999.0,
    9999.0,
    99999.0,
    999999.0,
    -32768.0,
    32767.0,
    65535.0,
    2147483647.0,
    -2147483648.0,
];
/// 1900-01-01 and 1970-01-01 in minutes since 1970, how dates are read.
const DATE_SENTINELS: [f64; 2] = [-36_816_480.0, 0.0];

/// A column needs this many different values to be a measurement whose
/// placeholders can be told from its values.
const MIN_DISTINCT: usize = 20;
/// In ordered data, a placeholder is this many usual steps away from the
/// rows on both sides of it.
const STEP_FACTOR: f64 = 50.0;
/// And at least this share of the column's range away.
const RANGE_SHARE: f64 = 0.02;
/// Without an order, a placeholder lies this share of the range of the
/// other values beyond all of them.
const OUTSIDE_SHARE: f64 = 0.5;
/// A placeholder may fill at most this share of the rows; a column mostly
/// 0 holds zeros, not missing values.
const MAX_SHARE: f64 = 0.05;
/// At most this many rows are listed per column.
const MAX_ROWS: usize = 50;

/// Rows of one column holding a placeholder.
#[derive(Debug, Clone, PartialEq)]
pub struct Placeholder {
    /// The column.
    pub column: usize,
    /// The placeholder value.
    pub value: f64,
    /// Rows holding it where it stands for a missing value, increasing
    /// (at most 50).
    pub rows: Vec<usize>,
    /// How many rows in all.
    pub count: usize,
    /// For the first row, the values on both sides of it in the order, when
    /// the table has one.
    pub between: Option<(f64, f64)>,
    /// Other columns empty on every one of these rows (and filled on most
    /// others): the export left them out where it wrote the placeholder.
    pub also_missing: Vec<usize>,
}

/// Placeholders for missing values in every numeric column of `table`.
pub fn find(table: &Table, profile: &Profile) -> Vec<Placeholder> {
    let sorted = profile.sorted_rows(table);
    let groups = profile.group_of_rows(table);
    let mut out = Vec::new();
    for c in 0..table.columns.len() {
        if table.is_category(c) || Some(c) == profile.order || profile.groups.contains(&c) {
            continue;
        }
        let y = &table.columns[c];
        let finite: Vec<f64> = y.iter().copied().filter(|v| v.is_finite()).collect();
        if distinct(&finite, MIN_DISTINCT) < MIN_DISTINCT {
            continue;
        }
        let candidates: &[f64] = if table.is_timestamp(c) {
            &DATE_SENTINELS
        } else {
            &SENTINELS
        };
        for &s in candidates {
            let count = finite.iter().filter(|&&v| v == s).count();
            if count == 0 || count as f64 > MAX_SHARE * finite.len() as f64 {
                continue;
            }
            let found = match &sorted {
                Some(order) => in_order(y, s, order, &groups),
                None => outside(y, s, &finite).map(|rows| (rows, None)),
            };
            let Some((rows, between)) = found else {
                continue;
            };
            if rows.is_empty() {
                continue;
            }
            let also_missing = (0..table.columns.len())
                .filter(|&o| o != c)
                .filter(|&o| {
                    let col = &table.columns[o];
                    let empty = col.iter().filter(|v| !v.is_finite()).count();
                    rows.iter().all(|&r| !col[r].is_finite())
                        && (empty as f64) < 0.5 * col.len() as f64
                })
                .collect();
            out.push(Placeholder {
                column: c,
                value: s,
                count: rows.len(),
                rows: rows.into_iter().take(MAX_ROWS).collect(),
                between,
                also_missing,
            });
        }
    }
    out
}

/// Rows holding a placeholder, and the values on both sides of the first
/// run.
type RunsFound = (Vec<usize>, Option<(f64, f64)>);

/// Rows of `s` that jump away from the rows on both sides in the order and
/// back, run by run.
fn in_order(y: &[f64], s: f64, order: &[usize], groups: &[usize]) -> Option<RunsFound> {
    // The usual step between neighbours and the column's range.
    let mut steps: Vec<f64> = order
        .windows(2)
        .filter(|w| groups[w[0]] == groups[w[1]])
        .map(|w| (y[w[1]] - y[w[0]]).abs())
        .filter(|d| d.is_finite())
        .collect();
    if steps.is_empty() {
        return None;
    }
    let mid = steps.len() / 2;
    let step = *steps.select_nth_unstable_by(mid, f64::total_cmp).1;
    let (lo, hi) = y
        .iter()
        .filter(|v| v.is_finite() && **v != s)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    let range = hi - lo;
    if range.is_nan() || range <= 0.0 {
        return None;
    }
    let far = |v: f64| (v - s).abs() > (STEP_FACTOR * step).max(RANGE_SHARE * range);
    let mut rows = Vec::new();
    let mut first_between = None;
    let mut k = 0;
    while k < order.len() {
        if y[order[k]] != s {
            k += 1;
            continue;
        }
        // A run of the placeholder within one group.
        let g = groups[order[k]];
        let start = k;
        while k < order.len() && y[order[k]] == s && groups[order[k]] == g {
            k += 1;
        }
        let side = |i: Option<usize>| {
            i.filter(|&i| groups[order[i]] == g)
                .map(|i| y[order[i]])
                .filter(|v| v.is_finite())
        };
        let before = side(start.checked_sub(1));
        let after = side((k < order.len()).then_some(k));
        let jumps = match (before, after) {
            (Some(b), Some(a)) => far(b) && far(a) && (a - b).abs() < (a - s).abs(),
            (Some(v), None) | (None, Some(v)) => far(v),
            (None, None) => false,
        };
        if jumps {
            if first_between.is_none() {
                first_between = Some((before.unwrap_or(f64::NAN), after.unwrap_or(f64::NAN)));
            }
            rows.extend(order[start..k].iter().copied());
        }
    }
    rows.sort_unstable();
    Some((rows, first_between))
}

/// Rows of `s` when it lies far outside every other value.
fn outside(y: &[f64], s: f64, finite: &[f64]) -> Option<Vec<usize>> {
    let (lo, hi) = finite
        .iter()
        .filter(|&&v| v != s)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    let range = hi - lo;
    if range.is_nan() || range <= 0.0 {
        return None;
    }
    let beyond = s < lo - OUTSIDE_SHARE * range || s > hi + OUTSIDE_SHARE * range;
    beyond.then(|| (0..y.len()).filter(|&r| y[r] == s).collect())
}

fn distinct(values: &[f64], limit: usize) -> usize {
    let mut seen: Vec<f64> = Vec::new();
    for &v in values {
        if seen.len() >= limit {
            break;
        }
        if !seen.contains(&v) {
            seen.push(v);
        }
    }
    seen.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(columns: Vec<Vec<f64>>) -> Table {
        Table {
            names: (0..columns.len()).map(|i| format!("c{i}")).collect(),
            units: vec![None; columns.len()],
            decimals: vec![None; columns.len()],
            columns,
            ..Table::default()
        }
    }

    #[test]
    fn zeros_in_a_profile_are_placeholders() {
        let n = 300;
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let mut h: Vec<f64> = (0..n).map(|i| -2.1 + 0.01 * i as f64).collect();
        let mut slope = vec![1.0; n];
        for r in 100..105 {
            h[r] = 0.0;
            slope[r] = f64::NAN;
        }
        let t = table(vec![x, h, slope]);
        let p = crate::profile(&t);
        let found = find(&t, &p);
        let z: Vec<&Placeholder> = found.iter().filter(|f| f.column == 1).collect();
        assert_eq!(z.len(), 1, "{found:?}");
        assert_eq!(z[0].rows, (100..105).collect::<Vec<_>>());
        assert_eq!(z[0].also_missing, vec![2]);
    }

    #[test]
    fn a_profile_crossing_zero_is_left_alone() {
        let n = 300;
        let x: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let h: Vec<f64> = (0..n).map(|i| -1.5 + 0.01 * i as f64).collect();
        let t = table(vec![x, h]);
        let p = crate::profile(&t);
        assert!(find(&t, &p).iter().all(|f| f.column != 1));
    }

    #[test]
    fn minus_999_among_ages() {
        let mut ages: Vec<f64> = (0..200).map(|i| (18 + i % 60) as f64).collect();
        ages[7] = -999.0;
        let noise: Vec<f64> = (0..200).map(|i| ((i * 37) % 101) as f64).collect();
        let t = table(vec![noise, ages]);
        let p = Profile {
            columns: crate::profile(&t).columns,
            groups: Vec::new(),
            order: None,
        };
        let found = find(&t, &p);
        assert!(found
            .iter()
            .any(|f| f.column == 1 && f.value == -999.0 && f.rows == [7]));
    }
}
