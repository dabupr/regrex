//! Formulas between consecutive rows of an ordered table.
//!
//! In a table with an order (see [`mod@crate::profile`]) a column can be
//! computed from the row before rather than from its own row:
//!
//! - a running total: `balance = previous balance + amount`;
//! - a distance along a path: each step of `pk` is the distance between
//!   consecutive points `(x, y)` (or `(x, y, z)`);
//! - a slope: `gradient = 100 * dz / dpk` on each stretch where the
//!   gradient is constant or changes linearly (a vertical curve).
//!
//! Each check is one pass over the rows per candidate column, so they run
//! before the per-regime search. Steps across the end of a group are not
//! checked.

use crate::profile::{Profile, Role};
use crate::regime::{rounding, Order};
use crate::scan::{DerivedColumn, ScanConfig, Table};
use crate::Expr;

/// Rows a stretch needs before its slope is compared.
const MIN_STRETCH: usize = 8;
/// Share of the rows of a stretch its slope must explain.
const STRETCH_MATCH: f64 = 0.9;
/// Steps tried on a first sample before checking every step.
const SAMPLE_STEPS: usize = 2000;
/// Scales tried for a slope: plain, percent, per mille.
const SLOPE_SCALES: [f64; 3] = [1.0, 100.0, 1000.0];
/// Stretches a column is first tried on as the one whose slope is taken.
const SAMPLE_STRETCHES: usize = 40;
/// Share of the usual size of a column an approximate slope may be off by.
const APPROXIMATE: f64 = 0.01;

/// Explains `target` from the previous row: a running total, a distance
/// between consecutive points or a slope per stretch. `None` without an
/// order or when nothing holds on `config.min_match` of the steps.
pub(crate) fn explain_by_steps(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &Profile,
    skip: &[bool],
) -> Option<DerivedColumn> {
    let order = Order::new(table, profile)?;
    explain_by_steps_in(table, target, config, profile, skip, &order)
}

/// [`explain_by_steps`] on the rows of `order` only (the rows of one
/// regime, see [`Order::within`]).
pub(crate) fn explain_by_steps_in(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &Profile,
    skip: &[bool],
    order: &Order,
) -> Option<DerivedColumn> {
    let role = profile.columns.get(target)?.role;
    if table.is_category(target)
        || profile.columns[target].distinct < 3
        || matches!(role, Role::GroupKey | Role::Identifier)
    {
        return None;
    }
    let candidates_with = |skipped: bool| -> Vec<usize> {
        (0..table.columns.len())
            .filter(|&c| {
                c != target
                    && c != order.column
                    && skipped == skip.get(c).copied().unwrap_or(false)
                    && !table.is_category(c)
                    && profile.columns[c].role == Role::Measurement
                    && profile.columns[c].distinct >= 3
            })
            .collect()
    };
    let candidates = candidates_with(false);
    let steps = steps(table, order);
    // A column left out as a copy of another (`principal = 300 -
    // interest`) may be the one a running total adds: `balance = previous
    // balance - principal` (#502).
    let copies = candidates_with(true);
    let with_copies = || {
        (!copies.is_empty())
            .then(|| running_total(table, target, &copies, &steps, config))
            .flatten()
    };
    previous_of(table, target, &candidates, &steps, config)
        .or_else(|| distance(table, target, &candidates, &steps, config))
        .or_else(|| running_total(table, target, &candidates, &steps, config))
        .or_else(with_copies)
        .or_else(|| running_total_per_label(table, target, &candidates, order, profile, config))
        .or_else(|| change(table, target, &candidates, &steps, config))
        .or_else(|| window(table, target, &candidates, order, config))
        .or_else(|| count_so_far(table, target, order, config))
        .or_else(|| {
            (target != order.column)
                .then(|| slope(table, target, &candidates, order, config))
                .flatten()
        })
}

/// The derivative of `z` at each row of the stretch `s`, how far it may
/// be off from rounding alone, and how far `g` may be from it.
fn fit_stretch<'a>(
    o: &[f64],
    z: &[f64],
    g: &[f64],
    g_round: f64,
    s: &'a Vec<usize>,
) -> Option<(&'a Vec<usize>, Vec<f64>, f64, f64)> {
    if !s.iter().all(|&r| z[r].is_finite()) {
        return None;
    }
    let curved = s.iter().any(|&r| (g[r] - g[s[0]]).abs() > g_round);
    // A column may mix values written with 3 decimals and computed ones
    // with 15: the rounding of the stretch counts.
    let z_round = written_rounding(z, s).max(1e-12);
    derivative(o, z, s, curved).map(|d| {
        let span = o[*s.last().unwrap()] - o[s[0]];
        // How far a fitted slope can be off from rounding alone.
        let off = (if curved { 8.0 } else { 4.0 }) * z_round / span;
        // A slope given per step belongs half a step away.
        let half = (g[*s.last().unwrap()] - g[s[0]]).abs() / (s.len() - 1) as f64 / 2.0;
        (s, d, off, half + 2.0 * g_round)
    })
}

/// Half a unit of the last decimal the values on `rows` were written
/// with: the most common number of decimals among them (values that end
/// in zeros have fewer), up to 12.
fn written_rounding(v: &[f64], rows: &[usize]) -> f64 {
    let decimals = |x: f64| {
        (0..12)
            .find(|&d| {
                let scale = 10f64.powi(d);
                ((x * scale).round() / scale - x).abs() <= 1e-9 * x.abs().max(1e-9)
            })
            .unwrap_or(12)
    };
    let mut count = [0usize; 13];
    for &r in rows {
        if v[r].is_finite() {
            count[decimals(v[r]) as usize] += 1;
        }
    }
    // The last of the most common, so a tie goes to more decimals.
    let d = (0..13).max_by_key(|&d| count[d]).unwrap_or(12) as i32;
    0.5 * 10f64.powi(-d) * 1.000_001
}

/// Pairs of consecutive rows `(previous, row)` in one group.
fn steps(table: &Table, order: &Order) -> Vec<(usize, usize)> {
    let x = &table.columns[order.column];
    order
        .sorted
        .windows(2)
        .filter(|w| order.group_of[w[0]] == order.group_of[w[1]] && x[w[1]] > x[w[0]])
        .map(|w| (w[0], w[1]))
        .collect()
}

/// The steps (with every column of `cols` known) where `holds` is true,
/// and those where it is false, if the first are `min_match` of them. A sample is
/// checked first, so most columns are turned down after a few thousand
/// steps.
fn count_steps(
    table: &Table,
    cols: &[usize],
    steps: &[(usize, usize)],
    min_match: f64,
    holds: impl Fn(usize, usize) -> bool,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let known = |&(a, b): &(usize, usize)| {
        cols.iter()
            .all(|&c| table.columns[c][a].is_finite() && table.columns[c][b].is_finite())
    };
    let stride = (steps.len() / SAMPLE_STEPS).max(1);
    // A sample can be unlucky; ask a little less of it.
    let (n, ok) = sample_steps(steps, stride, min_match - 0.05, |s| {
        known(s).then(|| holds(s.0, s.1))
    })?;
    if n < MIN_STRETCH || (ok as f64) < (min_match - 0.05) * n as f64 {
        return None;
    }
    let (mut rows, mut failed) = (Vec::new(), Vec::new());
    for s in steps.iter().filter(|s| known(s)) {
        if holds(s.0, s.1) {
            rows.push(s.1);
        } else {
            failed.push(s.1);
        }
    }
    let checked = rows.len() + failed.len();
    ((rows.len() as f64) >= min_match * checked as f64).then_some((rows, failed))
}

/// How many of every `stride`-th step are known (`check` gives `Some`)
/// and how many of those hold (`Some(true)`), or `None` as soon as so many
/// fail that fewer than `need` of them can hold, whatever the rest give.
fn sample_steps(
    steps: &[(usize, usize)],
    stride: usize,
    need: f64,
    mut check: impl FnMut(&(usize, usize)) -> Option<bool>,
) -> Option<(usize, usize)> {
    let sampled = steps.len().div_ceil(stride);
    // At most `sampled` steps are known: more failures than a share
    // `1 - need` of them rules out the share `need` holding.
    let most_failed = (1.0 - need) * sampled as f64;
    let (mut n, mut ok) = (0, 0);
    for s in steps.iter().step_by(stride) {
        if let Some(held) = check(s) {
            n += 1;
            ok += held as usize;
            if (n - ok) as f64 > most_failed {
                return None;
            }
        }
    }
    Some((n, ok))
}

/// `target` as the previous row's value of one of `inputs`, the columns
/// of the formula found for it, when that holds on every step (#545):
/// `start_balance = end_balance + principal` restates the formula of
/// `end_balance`; the balance carried over from the month before is what
/// sets it.
pub(crate) fn carried_over(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &Profile,
    inputs: &[usize],
    identity: bool,
) -> Option<DerivedColumn> {
    let order = Order::new(table, profile)?;
    if target == order.column || inputs.contains(&order.column) {
        return None;
    }
    let steps = steps(table, &order);
    // Over a formula that only restates an identity of the row
    // (`opening = closing + withdrawals - deposits`), the link to the row
    // before is what tells where the chain breaks (#562): it may have
    // exceptions. Over any other formula, it must hold on every step.
    let strict = ScanConfig {
        min_match: if identity { config.min_match } else { 1.0 },
        ..config.clone()
    };
    let candidates: Vec<usize> = inputs
        .iter()
        .copied()
        .filter(|&c| c != target && !table.is_category(c))
        .collect();
    previous_of(table, target, &candidates, &steps, &strict)
        .filter(|d| identity || d.exceptions.is_empty())
}

/// `target` is a fixed share of a column's value on the previous row
/// (#567): the interest of a month on the balance the month before,
/// `interest = 0.00416667 * previous balance`, within the rounding of
/// `target`. The share is written with as few digits as hold as often.
pub(crate) fn share_of_previous(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &Profile,
) -> Option<DerivedColumn> {
    let order = Order::new(table, profile)?;
    if target == order.column || table.is_category(target) {
        return None;
    }
    let decimals = table.decimals.get(target).copied().flatten()?;
    let tolerance = 0.5 * 10f64.powi(-(decimals as i32)) * (1.0 + 1e-6);
    let steps = steps(table, &order);
    let t = &table.columns[target];
    let distinct = |v: &[f64]| {
        let mut v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
        v.sort_by(f64::total_cmp);
        v.dedup();
        v.len()
    };
    if distinct(t) < MIN_STRETCH {
        return None;
    }
    let mut best: Option<DerivedColumn> = None;
    for c in 0..table.columns.len() {
        if c == order.column || table.is_category(c) || table.is_timestamp(c) {
            continue;
        }
        let x = &table.columns[c];
        if distinct(x) < MIN_STRETCH {
            continue;
        }
        // Each step allows the share within an interval; the share is
        // taken where most intervals meet.
        let mut ends: Vec<(f64, i32)> = Vec::new();
        for &(a, b) in &steps {
            if t[b].is_finite() && x[a].is_finite() && x[a] != 0.0 {
                let (p, q) = ((t[b] - tolerance) / x[a], (t[b] + tolerance) / x[a]);
                ends.push((p.min(q), 1));
                ends.push((p.max(q), -1));
            }
        }
        if ends.len() < 2 * MIN_STRETCH {
            continue;
        }
        ends.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        let (mut open, mut most, mut lo, mut hi) = (0, 0, 0.0, 0.0);
        for (i, &(v, e)) in ends.iter().enumerate() {
            open += e;
            if e > 0 && open > most {
                most = open;
                lo = v;
                hi = ends[i + 1].0;
            }
        }
        let known = ends.len() / 2;
        if (most as f64) < config.min_match * known as f64 || lo * hi <= 0.0 {
            continue;
        }
        let Some(share) = simplest_within(lo, hi) else {
            continue;
        };
        if (share - 1.0).abs() < 1e-9 {
            continue;
        }
        let holds = |a: usize, b: usize| (t[b] - share * x[a]).abs() <= tolerance;
        let Some((rows, failed)) =
            count_steps(table, &[target, c], &steps, config.min_match, holds)
        else {
            continue;
        };
        // On its own row the same share would be a plain formula.
        let own = steps
            .iter()
            .filter(|&&(_, b)| (t[b] - share * x[b]).abs() <= tolerance)
            .count();
        if own * 2 > steps.len() {
            continue;
        }
        let d = derived(
            target,
            format!(
                "{} * previous {}",
                share_text(share, lo, hi),
                table.names[c]
            ),
            vec![c],
            rows,
            failed,
        );
        if best.as_ref().is_none_or(|b| d.matched > b.matched) {
            best = Some(d);
        }
    }
    best
}

/// `target` is a column's share of its own total, as a fraction or in
/// percent: `share = 100 * sales / total of sales` (#592), within the
/// rounding of `target`. Only for a column with no missing or negative
/// values, so that its total is that of the rows shown.
pub(crate) fn share_of_total(table: &Table, target: usize) -> Option<DerivedColumn> {
    let decimals = table.decimals.get(target).copied().flatten()?;
    let tolerance = 0.5 * 10f64.powi(-(decimals as i32)) * (1.0 + 1e-6);
    let t = &table.columns[target];
    let n = t.len();
    if n < MIN_STRETCH || t.iter().any(|v| !v.is_finite()) {
        return None;
    }
    (0..table.columns.len())
        .filter(|&c| c != target && !table.is_category(c) && !table.is_timestamp(c))
        .find_map(|c| {
            let x = &table.columns[c];
            if x.iter().any(|v| !v.is_finite() || *v < 0.0) {
                return None;
            }
            let total: f64 = x.iter().sum();
            if total <= 0.0 {
                return None;
            }
            [100.0, 1.0].into_iter().find_map(|k| {
                let (mut rows, mut failed) = (Vec::new(), Vec::new());
                for r in 0..n {
                    if (t[r] - k * x[r] / total).abs() <= tolerance {
                        rows.push(r);
                    } else {
                        failed.push(r);
                    }
                }
                // Most rows must carry some share, or a tiny column of
                // zeros after rounding would match anything.
                let shown = (0..n).filter(|&r| t[r].abs() > tolerance).count();
                (failed.is_empty() && shown * 2 > n).then(|| {
                    let name = &table.names[c];
                    let text = if k == 100.0 {
                        format!("100 * {name} / total of {name}")
                    } else {
                        format!("{name} / total of {name}")
                    };
                    derived(target, text, vec![c], rows, failed)
                })
            })
        })
}

/// The number with the fewest significant digits in `[lo, hi]`.
fn simplest_within(lo: f64, hi: f64) -> Option<f64> {
    let mid = 0.5 * (lo + hi);
    (1..=15).find_map(|digits: i32| {
        let scale = 10f64.powi(digits - 1 - mid.abs().log10().floor() as i32);
        let k = (mid * scale).round() / scale;
        (lo..=hi).contains(&k).then_some(k)
    })
}

/// How a share in `[lo, hi]` is written: a yearly rate per month, week or
/// day (`0.05 / 12`) when that takes fewer digits than the share itself.
fn share_text(share: f64, lo: f64, hi: f64) -> String {
    let digits = |k: f64| {
        crate::expr::format_number_digits(k, 15)
            .trim_start_matches(['-', '0', '.'])
            .len()
    };
    for per in [12.0, 52.0, 365.0, 360.0] {
        if let Some(rate) = simplest_within(lo * per, hi * per) {
            if digits(rate) <= 3 && digits(rate) < digits(share) {
                return format!("{} / {per}", crate::expr::format_number(rate));
            }
        }
    }
    crate::expr::format_number_digits(share, 15)
}

/// `target` is another column's value on the previous row (#545): a
/// balance carried over, `start_balance = previous end_balance`. The
/// other column must differ from `target` on the same row, or it is a copy.
fn previous_of(
    table: &Table,
    target: usize,
    candidates: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let t = &table.columns[target];
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0);
    candidates.iter().find_map(|&c| {
        let x = &table.columns[c];
        let (rows, failed) = count_steps(table, &[target, c], steps, config.min_match, |a, b| {
            same(t[b], x[a])
        })?;
        // A column equal to `target` on its own row would follow its own
        // previous value only for a constant.
        let own = steps.iter().filter(|&&(_, b)| same(t[b], x[b])).count();
        if own * 2 > steps.len() {
            return None;
        }
        Some(derived(
            target,
            format!("previous {}", table.names[c]),
            vec![c],
            rows,
            failed,
        ))
    })
}

/// Each step of `target` is the distance between consecutive points of
/// two (or three) other columns.
fn distance(
    table: &Table,
    target: usize,
    candidates: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let mut best: Option<(Vec<usize>, Vec<usize>, Vec<usize>)> = None;
    // More rows win; on a tie, fewer coordinates.
    let mut consider = |cols: Vec<usize>, (rows, checked): (Vec<usize>, Vec<usize>)| {
        let better = best.as_ref().is_none_or(|b| {
            rows.len() > b.1.len() || rows.len() == b.1.len() && cols.len() < b.0.len()
        });
        if better {
            best = Some((cols, rows, checked));
        }
    };
    for (i, &a) in candidates.iter().enumerate() {
        for &b in &candidates[i + 1..] {
            if let Some(found) = distance_rows(table, target, &[a, b], steps, config) {
                consider(vec![a, b], found);
                continue;
            }
            // A third coordinate (a height) may be needed.
            for &c in &candidates[i + 1..] {
                if c == b {
                    continue;
                }
                if let Some(found) = distance_rows(table, target, &[a, b, c], steps, config) {
                    let mut cols = vec![a, b, c];
                    cols.sort_unstable();
                    consider(cols, found);
                    break;
                }
            }
        }
    }
    let (cols, rows, checked) = best?;
    let names = &table.names;
    let points = cols
        .iter()
        .map(|&c| names[c].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    Some(derived(
        target,
        format!(
            "previous {} + distance between consecutive ({points})",
            names[target]
        ),
        cols,
        rows,
        checked,
    ))
}

/// Steps where `target` grows by the distance between consecutive points
/// of `cols`, if they are `min_match` of the steps.
fn distance_rows(
    table: &Table,
    target: usize,
    cols: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut all = vec![target];
    all.extend_from_slice(cols);
    let t = &table.columns[target];
    let step_distance = |a: usize, b: usize| {
        cols.iter()
            .map(|&c| {
                let x = &table.columns[c];
                (x[b] - x[a]).powi(2)
            })
            .sum::<f64>()
            .sqrt()
    };
    let coords = 2.0 * cols.iter().map(|&c| rounding(table, c)).sum::<f64>();
    if table.decimals.get(target).copied().flatten() == Some(0) {
        return whole_distance_rows(table, &all, steps, config, step_distance, coords);
    }
    // Each coordinate is off by up to its rounding, at both ends of a
    // step.
    let tol = 2.0 * rounding(table, target) + coords;
    let (rows, checked) = count_steps(table, &all, steps, config.min_match, |a, b| {
        let d = step_distance(a, b);
        let dt = (t[b] - t[a]).abs();
        // Points that stay put prove nothing.
        dt > tol && (dt - d).abs() <= tol.max(1e-9 * dt)
    })?;
    Some((rows, checked))
}

/// Steps over which a chainage is compared with the distance travelled,
/// when the chainage is given in whole units.
const WHOLE_SPAN: usize = 50;

/// [`distance_rows`] for a chainage in whole units (a metre point every
/// metre). One step says nothing then: any column that moves by about one
/// unit would pass once rounded. So each row is checked over the last
/// [`WHOLE_SPAN`] steps of its run: the chainage must have grown by the
/// distance travelled to within one unit (its rounding at both ends) and
/// the rounding of the points along the way.
fn whole_distance_rows(
    table: &Table,
    all: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
    step_distance: impl Fn(usize, usize) -> f64,
    coords: f64,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let t = &table.columns[all[0]];
    let known = |r: usize| all.iter().all(|&c| table.columns[c][r].is_finite());
    // Most columns are ruled out on a sample of single steps first: each
    // step must be the distance to within the chainage's rounding.
    let stride = (steps.len() / SAMPLE_STEPS).max(1);
    let (n, ok) = sample_steps(steps, stride, config.min_match - 0.05, |&(a, b)| {
        (known(a) && known(b)).then(|| {
            // Points that stay put prove nothing.
            let dt = (t[b] - t[a]).abs();
            dt >= 1.0 && (dt - step_distance(a, b)).abs() <= 1.0 + coords
        })
    })?;
    if n < MIN_STRETCH || (ok as f64) < (config.min_match - 0.05) * n as f64 {
        return None;
    }
    // For the end row of each step: the row WHOLE_SPAN steps back in its
    // run (or the run's start) and the distance travelled since then.
    let n = table.n_rows();
    let mut back = vec![usize::MAX; n];
    let mut travelled = vec![f64::NAN; n];
    let mut run: Vec<usize> = Vec::new();
    let mut cum: Vec<f64> = Vec::new();
    for &(a, b) in steps {
        if run.last() != Some(&a) || !known(a) || !known(b) {
            run.clear();
            cum.clear();
            if !(known(a) && known(b)) {
                continue;
            }
            run.push(a);
            cum.push(0.0);
        }
        run.push(b);
        cum.push(cum.last().copied().unwrap_or(0.0) + step_distance(a, b));
        let k = run.len() - 1;
        let from = k.saturating_sub(WHOLE_SPAN);
        back[b] = run[from];
        travelled[b] = cum[k] - cum[from];
    }
    let holds = |_: usize, b: usize| {
        let s = back[b];
        if s == usize::MAX {
            return false;
        }
        let d = travelled[b];
        let dt = (t[b] - t[s]).abs();
        let span = (dt.max(d) / 1.0).ceil().max(1.0);
        // Points that stay put prove nothing.
        dt >= 1.0 && (dt - d).abs() <= 1.0 + coords * span.sqrt() + 1e-9 * dt
    };
    count_steps(table, all, steps, config.min_match, holds)
}

/// `target = previous target + other` (or the other's previous value).
fn running_total(
    table: &Table,
    target: usize,
    candidates: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let names = &table.names;
    // (text of what is added, columns read, rows that hold, rows that don't)
    type Found = (String, Vec<usize>, Vec<usize>, Vec<usize>);
    let mut best: Option<Found> = None;
    for &c in candidates {
        let x = &table.columns[c];
        // What is added, or taken away (`balance = previous balance -
        // principal`, #502).
        for sign in [1.0, -1.0] {
            let Some((rows, failed)) = running_total_of(
                table,
                target,
                &[c],
                &|r| sign * x[r],
                rounding(table, c),
                steps,
                config,
            ) else {
                continue;
            };
            if best.as_ref().is_none_or(|b| rows.len() > b.2.len()) {
                let text = if sign > 0.0 {
                    names[c].clone()
                } else {
                    format!("-{}", names[c])
                };
                best = Some((text, vec![c], rows, failed));
            }
        }
    }
    // One column times a constant step (`velocity = previous velocity + 0.5
    // * accel`, readings every half second).
    if best.is_none() {
        let t = &table.columns[target];
        for &c in candidates {
            let x = &table.columns[c];
            let mut ratios: Vec<f64> = steps
                .iter()
                .filter(|&&(a, b)| {
                    x[b].is_finite() && t[a].is_finite() && t[b].is_finite() && x[b].abs() > 1e-9
                })
                .map(|&(a, b)| (t[b] - t[a]) / x[b])
                .collect();
            if ratios.len() < MIN_STRETCH {
                continue;
            }
            ratios.sort_by(f64::total_cmp);
            let median = ratios[ratios.len() / 2];

            let short = |v: &f64| crate::expr::constant_complexity(*v) == 1;
            let Some(k) = std::iter::once(median)
                .chain(crate::fit::nice_values(median))
                .find(short)
            else {
                continue;
            };
            if !k.is_finite() || k == 0.0 || (k.abs() - 1.0).abs() < 1e-6 {
                continue;
            }
            let Some((rows, failed)) = running_total_of(
                table,
                target,
                &[c],
                &|r| k * x[r],
                k.abs() * rounding(table, c),
                steps,
                config,
            ) else {
                continue;
            };
            if best.as_ref().is_none_or(|b| rows.len() > b.2.len()) {
                let text = format!("{} * {}", crate::expr::format_number(k), names[c]);
                best = Some((text, vec![c], rows, failed));
            }
        }
    }
    // Two columns: what comes in and what goes out (`stock = previous stock
    // + received - shipped`).
    // Also when one column holds only on the rows where the other is blank.
    let few = |b: &Found| 2 * b.2.len() < steps.len();
    // A fixed amount held in a column of its own may be the second one
    // (`balance = previous balance + interest + deposit`, a deposit of 200
    // every month).
    let fixed: Vec<usize> = (0..table.columns.len())
        .filter(|&c| c != target && !candidates.contains(&c) && !table.is_category(c))
        .filter(|&c| {
            let x = &table.columns[c];
            let first = x.iter().copied().find(|v| v.is_finite());
            first.is_some_and(|v| v != 0.0 && x.iter().all(|&w| w == v))
        })
        .collect();
    if best.as_ref().is_none_or(few) && candidates.len() <= MAX_PAIR_CANDIDATES {
        let pairs = candidates.iter().enumerate().flat_map(|(i, &a)| {
            candidates[i + 1..]
                .iter()
                .chain(&fixed)
                .map(move |&b| (a, b))
        });
        for (a, b) in pairs {
            {
                let (xa, xb) = (&table.columns[a], &table.columns[b]);
                // Debit and credit in two columns, each blank where the
                // other has the amount (#473): a blank adds nothing.
                let blank_is_zero = blank_for_zero(xa) && blank_for_zero(xb);
                let (va, vb) = if blank_is_zero {
                    (zero_for_blank(xa), zero_for_blank(xb))
                } else {
                    (xa.clone(), xb.clone())
                };
                let read: &[usize] = if blank_is_zero { &[] } else { &[a, b] };
                let tol = rounding(table, a) + rounding(table, b);
                let forms: [(String, &dyn Fn(usize) -> f64); 3] = [
                    (format!("{} + {}", names[a], names[b]), &|r| va[r] + vb[r]),
                    (format!("{} - {}", names[a], names[b]), &|r| va[r] - vb[r]),
                    (format!("{} - {}", names[b], names[a]), &|r| vb[r] - va[r]),
                ];
                for (text, value) in forms {
                    let Some((rows, failed)) =
                        running_total_of(table, target, read, value, tol, steps, config)
                    else {
                        continue;
                    };
                    if best.as_ref().is_none_or(|bst| rows.len() > bst.2.len()) {
                        best = Some((text, vec![a, b], rows, failed));
                    }
                }
            }
        }
    }
    let (text, inputs, rows, failed) = best?;
    let added = match text.strip_prefix('-') {
        Some(taken) => format!("- {taken}"),
        None => format!("+ {text}"),
    };
    Some(derived(
        target,
        format!("previous {} {added}", names[target]),
        inputs,
        rows,
        failed,
    ))
}

/// A column whose blanks stand for zero: it has blanks, no zeros, and
/// numbers on at least a few rows.
fn blank_for_zero(x: &[f64]) -> bool {
    let blanks = x.iter().filter(|v| v.is_nan()).count();
    let numbers = x.iter().filter(|v| v.is_finite()).count();
    blanks > 0 && numbers >= MIN_STRETCH && !x.contains(&0.0)
}

/// The column with its blanks read as zero.
fn zero_for_blank(x: &[f64]) -> Vec<f64> {
    x.iter()
        .map(|&v| if v.is_nan() { 0.0 } else { v })
        .collect()
}

/// Labels a column may have for [`running_total_per_label`].
const MAX_RUNNING_LABELS: usize = 20;

/// A running total kept apart for each label of a column, the rows of the
/// labels mixed: `region_total = previous region_total of the same region
/// + units` (#490).
fn running_total_per_label(
    table: &Table,
    target: usize,
    candidates: &[usize],
    order: &Order,
    profile: &Profile,
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let x = &table.columns[order.column];
    let labels = (0..table.columns.len()).filter(|&g| {
        g != target
            && g != order.column
            && profile.columns.get(g).is_some_and(|p| {
                (2..=MAX_RUNNING_LABELS).contains(&p.distinct)
                    && (table.is_category(g)
                        || matches!(p.role, Role::Flag | Role::Regime | Role::Code))
            })
    });
    for g in labels {
        let col = &table.columns[g];
        let mut last: std::collections::HashMap<(usize, u64), usize> = Default::default();
        let mut steps = Vec::new();
        for &r in &order.sorted {
            if !col[r].is_finite() {
                continue;
            }
            let key = (order.group_of[r], col[r].to_bits());
            if let Some(&a) = last.get(&key) {
                if x[r] > x[a] {
                    steps.push((a, r));
                }
            }
            last.insert(key, r);
        }
        // Only when the labels are mixed: in runs, the plain running total
        // already sees them apart.
        let adjacent = order
            .sorted
            .windows(2)
            .filter(|w| col[w[0]] == col[w[1]])
            .count();
        if adjacent == order.sorted.len().saturating_sub(1) {
            continue;
        }
        let others: Vec<usize> = candidates.iter().copied().filter(|&c| c != g).collect();
        if let Some(mut d) = running_total(table, target, &others, &steps, config) {
            let name = &table.names[target];
            d.formula_text = d.formula_text.replacen(
                &format!("previous {name}"),
                &format!("previous {name} of the same {}", table.names[g]),
                1,
            );
            d.inputs.push(g);
            return Some(d);
        }
    }
    None
}

/// Most candidate columns for which [`running_total`] tries pairs.
const MAX_PAIR_CANDIDATES: usize = 12;

/// The rows where `target` is the row before plus `value`, and those where
/// it is not, when it holds on enough steps that say something.
fn running_total_of(
    table: &Table,
    target: usize,
    cols: &[usize],
    value: &dyn Fn(usize) -> f64,
    value_rounding: f64,
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let t = &table.columns[target];
    let tol = 2.0 * rounding(table, target) + value_rounding;
    // A step within the rounding says nothing about the column added,
    // but one that is small on both sides follows it too (a deposit of
    // -1, #386).
    let small = |a: usize, b: usize| value(b).abs() <= tol && (t[b] - t[a]).abs() <= tol;
    let holds = |a: usize, b: usize| {
        let dt = t[b] - t[a];
        let v = value(b);
        (v.abs() > tol || small(a, b)) && (dt - v).abs() <= tol.max(1e-9 * dt.abs())
    };
    let mut all = vec![target];
    all.extend_from_slice(cols);
    let (rows, failed) = count_steps(table, &all, steps, config.min_match, holds)?;
    // Most of the steps that hold must say something.
    let mut held = vec![false; t.len()];
    for &r in &rows {
        held[r] = true;
    }
    let telling = steps
        .iter()
        .filter(|&&(a, b)| held[b] && !small(a, b))
        .count();
    if 2 * telling < rows.len() {
        return None;
    }
    // Steps the column added must vary by more than the tolerance: a
    // row number grows by 1 a row, which any column between 0 and 2
    // "adds" within the rounding (`id = previous id + height_m`, #429).
    let (lo, hi) = rows
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &r| {
            (lo.min(value(r)), hi.max(value(r)))
        });
    if hi - lo <= 2.0 * tol {
        return None;
    }
    Some((rows, failed))
}

/// Ways a column can change from the row before: the text of the formula
/// (from the column's name) and its value from the previous and the
/// current value.
type Change = (fn(&str) -> String, fn(f64, f64) -> f64);

/// The changes tried by [`change`], simplest first. A difference (`amount
/// = balance - previous balance`) is the running total seen from the other
/// column, which [`running_total`] reports.
const CHANGES: [Change; 3] = [
    (|x| format!("{x} / previous {x}"), |a, b| b / a),
    (|x| format!("{x} / previous {x} - 1"), |a, b| b / a - 1.0),
    (
        |x| format!("100 * ({x} - previous {x}) / previous {x}"),
        |a, b| 100.0 * (b - a) / a,
    ),
];

/// `target` is the change of another column from the row before: a
/// ratio, a growth rate or a growth in percent (#420:
/// `growth_pct = 100 * (revenue - previous revenue) / previous revenue`).
fn change(
    table: &Table,
    target: usize,
    candidates: &[usize],
    steps: &[(usize, usize)],
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let t = &table.columns[target];
    let mut best: Option<(usize, usize, Vec<usize>, Vec<usize>)> = None;
    for &c in candidates {
        let x = &table.columns[c];
        let (rt, rc) = (rounding(table, target), rounding(table, c));
        for (k, &(_, f)) in CHANGES.iter().enumerate() {
            // How far the change may be off: the target's rounding, and
            // the inputs' carried through `f`.
            let tol = |a: f64, b: f64| {
                let v = f(a, b);
                let h = 1e-6 * a.abs().max(b.abs()).max(1.0);
                let da = (f(a + h, b) - v).abs() / h;
                let db = (f(a, b + h) - v).abs() / h;
                rt + rc * (da + db)
            };
            let small = |a: usize, b: usize| f(x[a], x[b]).abs() <= tol(x[a], x[b]);
            let holds = |a: usize, b: usize| {
                let v = f(x[a], x[b]);
                x[a] != 0.0
                    && v.is_finite()
                    && (t[b] - v).abs() <= tol(x[a], x[b]).max(1e-9 * v.abs())
            };
            let Some((rows, failed)) =
                count_steps(table, &[target, c], steps, config.min_match, holds)
            else {
                continue;
            };
            // Most of the steps that hold must say something.
            let mut held = vec![false; t.len()];
            for &r in &rows {
                held[r] = true;
            }
            let telling = steps
                .iter()
                .filter(|&&(a, b)| held[b] && !small(a, b))
                .count();
            if 2 * telling < rows.len() {
                continue;
            }
            if best.as_ref().is_none_or(|b| rows.len() > b.2.len()) {
                best = Some((c, k, rows, failed));
            }
        }
    }
    let (c, k, rows, failed) = best?;
    Some(derived(
        target,
        (CHANGES[k].0)(&table.names[c]),
        vec![c],
        rows,
        failed,
    ))
}

/// Share of the rows a window or record must explain beyond those where
/// the target holds its commonest value.
const USUAL_MARGIN: f64 = 0.05;

/// Longest window of rows tried by [`window`].
const MAX_WINDOW: usize = 12;

/// What [`window`] takes over the rows before: the mean or the sum of the
/// last `k` values (a moving average), or the largest or smallest value so
/// far (a record).
#[derive(Clone, Copy, PartialEq)]
enum Window {
    Mean(usize),
    Sum(usize),
    Max,
    Min,
    /// The mean of all the values so far (a running average).
    MeanSoFar,
}

impl Window {
    fn text(self, x: &str) -> String {
        match self {
            Window::Mean(k) => format!("mean of {x} over the last {k} rows"),
            Window::Sum(k) => format!("sum of {x} over the last {k} rows"),
            Window::Max => format!("largest {x} so far"),
            Window::Min => format!("smallest {x} so far"),
            Window::MeanSoFar => format!("mean of {x} so far"),
        }
    }
}

/// `target` is a moving average or moving sum of another column over the
/// last `k` rows of the order, its largest or smallest value so far
/// (#428), or the mean of its values so far (#576). Rows without a full window (the first `k - 1` of a group) are
/// not checked.
fn window(
    table: &Table,
    target: usize,
    candidates: &[usize],
    order: &Order,
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let t = &table.columns[target];
    let sorted = &order.sorted;
    let kinds: Vec<Window> = (2..=MAX_WINDOW)
        .map(Window::Mean)
        .chain((2..=MAX_WINDOW).map(Window::Sum))
        .chain([Window::Max, Window::Min, Window::MeanSoFar])
        .collect();
    let mut best: Option<(usize, Window, Vec<usize>, Vec<usize>)> = None;
    for &c in candidates {
        let x = &table.columns[c];
        let (rt, rc) = (rounding(table, target), rounding(table, c));
        let window_rows = |kind: Window, upto: usize| {
            let (mut rows, mut failed) = (Vec::new(), Vec::new());
            let (mut record, mut start) = (f64::NAN, 0);
            let (mut sum, mut count) = (0.0, 0usize);
            for (i, &r) in sorted[..upto].iter().enumerate() {
                if i > 0 && order.group_of[sorted[i - 1]] != order.group_of[r] {
                    start = i;
                    record = f64::NAN;
                    (sum, count) = (0.0, 0);
                }
                let value = match kind {
                    Window::Mean(k) | Window::Sum(k) => {
                        if i + 1 < start + k {
                            continue;
                        }
                        let s: f64 = sorted[i + 1 - k..=i].iter().map(|&q| x[q]).sum();
                        let k = k as f64;
                        if let Window::Mean(_) = kind {
                            (s / k, rt + rc)
                        } else {
                            (s, rt + rc * k)
                        }
                    }
                    Window::Max | Window::Min => {
                        if x[r].is_finite() {
                            record = match kind {
                                Window::Max => record.max(x[r]),
                                _ => record.min(x[r]),
                            };
                        }
                        (record, rt + rc)
                    }
                    Window::MeanSoFar => {
                        if x[r].is_finite() {
                            sum += x[r];
                            count += 1;
                        }
                        // The first row is the value itself.
                        if count < 2 {
                            continue;
                        }
                        (sum / count as f64, rt + rc)
                    }
                };
                let (v, tol) = value;
                if !v.is_finite() || !t[r].is_finite() {
                    continue;
                }
                if (t[r] - v).abs() <= tol.max(1e-9 * v.abs()) {
                    rows.push(r);
                } else {
                    failed.push(r);
                }
            }
            (rows, failed)
        };
        for &kind in &kinds {
            // The first rows first: most kinds fail there already.
            let (rows, failed) = window_rows(kind, SAMPLE_STEPS.min(sorted.len()));
            let checked = rows.len() + failed.len();
            if checked >= MIN_STRETCH
                && (rows.len() as f64) < (config.min_match - 0.05) * checked as f64
            {
                continue;
            }
            let (rows, failed) = if sorted.len() > SAMPLE_STEPS {
                window_rows(kind, sorted.len())
            } else {
                (rows, failed)
            };
            let checked = rows.len() + failed.len();
            if checked < MIN_STRETCH || (rows.len() as f64) < config.min_match * checked as f64 {
                continue;
            }
            // The target must not just copy the column: a record that is
            // the value itself on most rows, or a window on a constant.
            let same = rows
                .iter()
                .filter(|&&r| (t[r] - x[r]).abs() <= rt + rc)
                .count();
            if 2 * same > rows.len() {
                continue;
            }
            // Nor hold mostly where the target keeps its usual value: a
            // column of zeros is the smallest of anything that starts at
            // zero.
            let mut values: Vec<f64> = rows.iter().chain(&failed).map(|&r| t[r]).collect();
            values.sort_by(f64::total_cmp);
            let (mut usual, mut run) = (0, 0);
            for i in 0..values.len() {
                run = if i > 0 && values[i] == values[i - 1] {
                    run + 1
                } else {
                    1
                };
                usual = usual.max(run);
            }
            if (rows.len() as f64) < usual as f64 + USUAL_MARGIN * checked as f64 {
                continue;
            }
            if best.as_ref().is_none_or(|b| rows.len() > b.2.len()) {
                best = Some((c, kind, rows, failed));
            }
        }
    }
    let (c, kind, rows, failed) = best?;
    Some(derived(
        target,
        kind.text(&table.names[c]),
        vec![c],
        rows,
        failed,
    ))
}

/// `target` numbers the rows of each value of a category in the order:
/// the game number of a team, the visit number of a patient (the count of
/// rows so far with the same value, from 1 or from 0).
fn count_so_far(
    table: &Table,
    target: usize,
    order: &Order,
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let t = &table.columns[target];
    let mut best: Option<(usize, f64, Vec<usize>, Vec<usize>)> = None;
    for c in (0..table.columns.len()).filter(|&c| c != target && table.is_category(c)) {
        let x = &table.columns[c];
        let mut seen: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let mut counts = Vec::with_capacity(order.sorted.len());
        for &r in &order.sorted {
            if !x[r].is_finite() {
                continue;
            }
            let n = seen.entry(x[r].to_bits()).or_insert(0);
            *n += 1;
            counts.push((r, *n as f64));
        }
        // A category that splits the rows: at least two values seen twice,
        // and no value on nearly every row (that is a row number).
        let repeated = seen.values().filter(|&&n| n >= 2).count();
        let largest = seen.values().copied().max().unwrap_or(0);
        if repeated < 2 || largest as f64 > 0.9 * counts.len() as f64 {
            continue;
        }
        for start in [1.0, 0.0] {
            let (mut rows, mut failed) = (Vec::new(), Vec::new());
            for &(r, n) in &counts {
                if !t[r].is_finite() {
                    continue;
                }
                if t[r] == n - 1.0 + start {
                    rows.push(r);
                } else {
                    failed.push(r);
                }
            }
            let checked = rows.len() + failed.len();
            if checked < MIN_STRETCH || (rows.len() as f64) < config.min_match * checked as f64 {
                continue;
            }
            if best.as_ref().is_none_or(|b| rows.len() > b.2.len()) {
                best = Some((c, start, rows, failed));
            }
        }
    }
    let (c, start, rows, failed) = best?;
    let text = if start == 1.0 {
        format!("count of rows so far with the same {}", table.names[c])
    } else {
        format!("count of earlier rows with the same {}", table.names[c])
    };
    Some(derived(target, text, vec![c], rows, failed))
}

/// `target` is the rank of another column's value among all rows (1 for
/// the largest or for the smallest, ties sharing a rank, either skipping
/// the ranks after a tie, `1, 2, 2, 4`, or not, `1, 2, 2, 3`), as in a
/// leaderboard (#431). Needs no order of the rows.
pub(crate) fn rank(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &Profile,
    skip: &[bool],
) -> Option<DerivedColumn> {
    let t = &table.columns[target];
    let role = profile.columns.get(target)?.role;
    if table.is_category(target)
        || profile.columns[target].distinct < 3
        // A rank without ties has one value per row, like an identifier.
        || matches!(role, Role::GroupKey | Role::Order)
        || table.decimals.get(target).copied().flatten() != Some(0)
    {
        return None;
    }
    let present: Vec<usize> = (0..table.n_rows()).filter(|&r| t[r].is_finite()).collect();
    if present.len() < MIN_STRETCH || present.iter().any(|&r| t[r] < 1.0) {
        return None;
    }
    let mut best: Option<(usize, &'static str, Vec<usize>, Vec<usize>)> = None;
    for c in (0..table.columns.len()).filter(|&c| {
        c != target
            && !skip.get(c).copied().unwrap_or(false)
            && !table.is_category(c)
            && profile.columns[c].distinct >= 3
    }) {
        let x = &table.columns[c];
        let rows: Vec<usize> = present
            .iter()
            .copied()
            .filter(|&r| x[r].is_finite())
            .collect();
        if rows.len() < MIN_STRETCH {
            continue;
        }
        for largest_first in [true, false] {
            let mut sorted = rows.clone();
            sorted.sort_by(|&a, &b| {
                let o = x[a].total_cmp(&x[b]);
                if largest_first {
                    o.reverse()
                } else {
                    o
                }
            });
            let (mut competition, mut dense) =
                (vec![0.0; table.n_rows()], vec![0.0; table.n_rows()]);
            let mut level = 0.0;
            for (i, &r) in sorted.iter().enumerate() {
                if i == 0 || x[r] != x[sorted[i - 1]] {
                    level += 1.0;
                    competition[r] = (i + 1) as f64;
                } else {
                    competition[r] = competition[sorted[i - 1]];
                }
                dense[r] = level;
            }
            let ties = level < sorted.len() as f64;
            for (ranks, kind) in [(&competition, "rank"), (&dense, "dense rank")] {
                if kind == "dense rank" && !ties {
                    continue;
                }
                let (held, failed): (Vec<usize>, Vec<usize>) =
                    rows.iter().partition(|&&r| t[r] == ranks[r]);
                if (held.len() as f64) < config.min_match * rows.len() as f64 {
                    continue;
                }
                let text = match (kind, largest_first) {
                    ("rank", true) => "rank of {x}, largest first",
                    ("rank", false) => "rank of {x}, smallest first",
                    (_, true) => "dense rank of {x}, largest first",
                    (_, false) => "dense rank of {x}, smallest first",
                };
                if best.as_ref().is_none_or(|b| held.len() > b.2.len()) {
                    best = Some((c, text, held, failed));
                }
            }
        }
    }
    let (c, text, rows, failed) = best?;
    Some(derived(
        target,
        text.replace("{x}", &table.names[c]),
        vec![c],
        rows,
        failed,
    ))
}

/// `target = k * d(other)/d(order)` on stretches where the target is
/// constant or linear in the order: a gradient from heights along a
/// chainage, a speed from positions over time.
fn slope(
    table: &Table,
    target: usize,
    candidates: &[usize],
    order: &Order,
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let g = &table.columns[target];
    let o = &table.columns[order.column];
    let rows: Vec<usize> = order
        .sorted
        .iter()
        .copied()
        .filter(|&r| g[r].is_finite())
        .collect();
    let stretches = linear_stretches(table, target, order, &rows);
    if stretches.iter().map(Vec::len).sum::<usize>() < MIN_STRETCH {
        return None;
    }
    let g_round = rounding(table, target);
    // Each candidate column with its derivative on each long stretch.
    // Exactly, up to rounding; failing that, within a small share of the
    // usual size of the target (a gradient given with 4 decimals next to
    // heights computed with 15).
    let mut sizes: Vec<f64> = rows
        .iter()
        .map(|&r| g[r].abs())
        .filter(|&v| v > 0.0)
        .collect();
    sizes.sort_by(f64::total_cmp);
    let usual = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
    let long: Vec<&Vec<usize>> = stretches
        .iter()
        .filter(|s| s.len() >= MIN_STRETCH)
        .collect();
    // A few stretches spread over the table tell most columns apart.
    let few: Vec<&Vec<usize>> = long
        .iter()
        .step_by(long.len().div_ceil(SAMPLE_STRETCHES).max(1))
        .copied()
        .collect();
    let mut fits = Vec::new();
    for &c in candidates {
        let z = &table.columns[c];
        let sample: Vec<(&Vec<usize>, Vec<f64>, f64, f64)> = few
            .iter()
            .filter_map(|&s| fit_stretch(o, z, g, g_round, s))
            .collect();
        let Some(k) = scale(g, &sample) else {
            continue;
        };
        let close = sample
            .iter()
            .filter(|(s, d, off, half)| {
                let m = s.len() / 2;
                (k * d[m] - g[s[m]]).abs() <= (k.abs() * off + half).max(APPROXIMATE * usual)
            })
            .count();
        if (close as f64) < config.min_match.min(0.9) * sample.len() as f64 {
            continue;
        }
        let fitted: Vec<(&Vec<usize>, Vec<f64>, f64, f64)> = long
            .iter()
            .filter_map(|&s| fit_stretch(o, z, g, g_round, s))
            .collect();
        if let Some(k) = scale(g, &fitted) {
            fits.push((c, k, fitted));
        }
    }
    let mut best: Option<(usize, f64, Vec<usize>, f64)> = None;
    for slack in [0.0, APPROXIMATE * usual] {
        for (c, k, fitted) in &fits {
            let mut matched = Vec::new();
            let mut largest: f64 = 0.0;
            for (s, d, off, half) in fitted {
                let tol = (k.abs() * off + half).max(slack).max(1e-9);
                let errors: Vec<f64> = s
                    .iter()
                    .zip(d)
                    .map(|(&r, &d)| (k * d - g[r]).abs())
                    .filter(|&e| e <= tol)
                    .collect();
                if errors.len() as f64 >= STRETCH_MATCH * s.len() as f64 {
                    matched.extend_from_slice(s);
                    largest = errors.iter().copied().fold(largest, f64::max);
                }
            }
            if (matched.len() as f64) < config.min_match * rows.len() as f64 {
                continue;
            }
            if best.as_ref().is_none_or(|b| matched.len() > b.2.len()) {
                best = Some((*c, *k, matched, largest));
            }
        }
        if let Some(b) = best.as_mut() {
            if slack == 0.0 {
                b.3 = 0.0;
            }
            break;
        }
    }
    let (c, k, mut matched, largest) = best?;
    matched.sort_unstable();
    let failed: Vec<usize> = rows
        .iter()
        .copied()
        .filter(|r| matched.binary_search(r).is_err())
        .collect();
    let names = &table.names;
    let scale = if k == 1.0 {
        String::new()
    } else {
        format!("{} * ", crate::expr::format_number(k))
    };
    let approximate = largest > 0.0;
    let mut d = derived(
        target,
        format!(
            "{}{scale}slope of {} over {} on each stretch{}",
            if approximate { "about " } else { "" },
            names[c],
            names[order.column],
            if approximate {
                format!(" (within {})", crate::expr::format_number(largest))
            } else {
                String::new()
            }
        ),
        vec![c, order.column],
        matched,
        failed,
    );
    d.within = approximate.then_some(largest);
    Some(d)
}

/// Splits `rows` (sorted, with the target known) into stretches of one
/// group, without gaps in the order, along which the target is a line in
/// the order.
fn linear_stretches(
    table: &Table,
    target: usize,
    order: &Order,
    rows: &[usize],
) -> Vec<Vec<usize>> {
    let g = &table.columns[target];
    let o = &table.columns[order.column];
    let tol = 2.0 * rounding(table, target) + 1e-9;
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    for &r in rows {
        let joins = cur.last().is_some_and(|&p| {
            order.group_of[p] == order.group_of[r]
                && order.position[r] == order.position[p] + 1
                && o[r] > o[p]
        }) && match cur.as_slice() {
            [.., p2, p1] => {
                // The new point stays on the line of the last two.
                let slope = (g[*p1] - g[*p2]) / (o[*p1] - o[*p2]);
                (g[*p1] + slope * (o[r] - o[*p1]) - g[r]).abs() <= 2.0 * tol
            }
            _ => true,
        };
        if !joins && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(r);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Least-squares derivative of `z` along `o` at each row of `s`: a line,
/// or a parabola when the target changes along the stretch.
fn derivative(o: &[f64], z: &[f64], s: &[usize], curved: bool) -> Option<Vec<f64>> {
    let o0 = o[s[0]];
    let xs: Vec<f64> = s.iter().map(|&r| o[r] - o0).collect();
    let ys: Vec<f64> = s.iter().map(|&r| z[r]).collect();
    let degree = if curved { 2 } else { 1 };
    let c = polyfit(&xs, &ys, degree)?;
    Some(
        xs.iter()
            .map(|&x| if curved { c[1] + 2.0 * c[2] * x } else { c[1] })
            .collect(),
    )
}

/// Coefficients `c0 + c1 x (+ c2 x²)` of the least-squares fit.
fn polyfit(xs: &[f64], ys: &[f64], degree: usize) -> Option<Vec<f64>> {
    let n = degree + 1;
    // Normal equations, centred for stability.
    let mx = xs.iter().sum::<f64>() / xs.len() as f64;
    let mut a = vec![vec![0.0; n + 1]; n];
    for (&x, &y) in xs.iter().zip(ys) {
        let x = x - mx;
        let pw: Vec<f64> = (0..n).map(|k| x.powi(k as i32)).collect();
        for i in 0..n {
            for j in 0..n {
                a[i][j] += pw[i] * pw[j];
            }
            a[i][n] += pw[i] * y;
        }
    }
    // Gaussian elimination with partial pivoting.
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        a.swap(col, piv);
        if a[col][col].abs() < 1e-12 {
            return None;
        }
        let pivot = a[col].clone();
        for (i, row) in a.iter_mut().enumerate() {
            if i != col {
                let f = row[col] / pivot[col];
                for (v, p) in row.iter_mut().zip(&pivot).skip(col) {
                    *v -= f * p;
                }
            }
        }
    }
    let c: Vec<f64> = (0..n).map(|i| a[i][n] / a[i][i]).collect();
    // Back from centred x: only c1 and c2 are needed by the callers.
    Some(match degree {
        1 => vec![c[0] - c[1] * mx, c[1]],
        _ => vec![
            c[0] - c[1] * mx + c[2] * mx * mx,
            c[1] - 2.0 * c[2] * mx,
            c[2],
        ],
    })
}

/// The scale `k` with `target ≈ k * slope`, from the median ratio over
/// the stretches, if it is one of [`SLOPE_SCALES`] (with either sign).
fn scale(g: &[f64], fitted: &[(&Vec<usize>, Vec<f64>, f64, f64)]) -> Option<f64> {
    let mut ratios: Vec<f64> = fitted
        .iter()
        .filter_map(|(s, d, _, _)| {
            let (gm, dm) = (g[s[s.len() / 2]], d[s.len() / 2]);
            (gm != 0.0 && dm.abs() > 1e-12).then_some(gm / dm)
        })
        .collect();
    if ratios.len() < 2 {
        return None;
    }
    ratios.sort_by(f64::total_cmp);
    let m = ratios[ratios.len() / 2];
    SLOPE_SCALES
        .iter()
        .flat_map(|&k| [k, -k])
        .find(|&k| (m / k - 1.0).abs() < 0.02)
}

fn derived(
    target: usize,
    text: String,
    mut inputs: Vec<usize>,
    matched: Vec<usize>,
    mut failed: Vec<usize>,
) -> DerivedColumn {
    inputs.sort_unstable();
    inputs.dedup();
    failed.sort_unstable();
    DerivedColumn {
        target,
        formula: Expr::Const(f64::NAN),
        formula_text: text,
        complexity: inputs.len() + 2,
        inputs,
        matched: matched.len(),
        checked: matched.len() + failed.len(),
        exceptions: failed,
        other: None,
        more: Vec::new(),
        copy: false,
        regime: None,
        steps: true,
        within: None,
        rounding: None,
        near_constant: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::profile;

    fn table(names: &[&str], columns: Vec<Vec<f64>>, decimals: Vec<Option<u32>>) -> Table {
        Table {
            names: names.iter().map(|s| s.to_string()).collect(),
            columns,
            decimals,
            ..Table::default()
        }
    }

    fn explain(t: &Table, target: &str) -> Option<DerivedColumn> {
        let i = t.names.iter().position(|n| n == target).unwrap();
        let p = profile(t);
        explain_by_steps(t, i, &ScanConfig::default(), &p, &[])
    }

    fn round(v: f64, d: i32) -> f64 {
        let f = 10f64.powi(d);
        (v * f).round() / f
    }

    #[test]
    fn a_chainage_is_the_distance_along_the_points() {
        let (mut pk, mut x, mut y, mut track, mut noise) = (vec![], vec![], vec![], vec![], vec![]);
        for t in 0..2 {
            let (mut px, mut py, mut s) = (1000.0 * t as f64, 50.0, 0.0);
            for i in 0..300 {
                let heading = 0.3 + 0.01 * i as f64 + t as f64;
                if i > 0 {
                    px += heading.cos();
                    py += heading.sin();
                    s += 1.0;
                }
                track.push(t as f64);
                pk.push(round(s, 3));
                x.push(round(px, 3));
                y.push(round(py, 3));
                noise.push(((i * 37 + t * 11) % 53) as f64 * 0.37);
            }
        }
        let t = table(
            &["track", "pk", "x", "y", "noise"],
            vec![track, pk, x, y, noise],
            vec![Some(0), Some(3), Some(3), Some(3), Some(2)],
        );
        let d = explain(&t, "pk").expect("pk from the points");
        assert_eq!(
            d.formula_text,
            "previous pk + distance between consecutive (x, y)"
        );
        assert!(d.steps);
        assert!(explain(&t, "noise").is_none());
    }

    #[test]
    fn a_chainage_in_whole_metres_is_the_distance_along_the_points() {
        // A metre point every metre: the chainage is rounded to the metre,
        // the points are about 0.997 m apart, so a single step is off by
        // up to 0.5 m; over 50 steps the two agree to within a metre.
        let (mut pk, mut x, mut y, mut counter) = (vec![], vec![], vec![], vec![]);
        let (mut px, mut py, mut s) = (0.0f64, 0.0f64, 0.0f64);
        for i in 0..2000 {
            let heading = 0.002 * i as f64;
            if i > 0 {
                let step = 0.997;
                px += step * heading.cos();
                py += step * heading.sin();
                s += step;
            }
            pk.push(s.round());
            x.push(round(px, 3));
            y.push(round(py, 3));
            // Grows by one a row, but drifts from the distance travelled.
            counter.push(i as f64 * 1.05_f64.round() + (i / 20) as f64);
        }
        let t = table(
            &["pk", "x", "y", "counter"],
            vec![pk, x, y, counter],
            vec![Some(0), Some(3), Some(3), Some(0)],
        );
        let d = explain(&t, "pk").expect("pk from the points");
        assert_eq!(
            d.formula_text,
            "previous pk + distance between consecutive (x, y)"
        );
        assert_eq!(d.matched, d.checked);
        assert!(explain(&t, "counter").is_none_or(|d| !d.formula_text.contains("distance")));
    }

    #[test]
    fn a_running_total() {
        let mut amount = vec![];
        let mut balance = vec![];
        let mut day = vec![];
        let mut b = 100.0;
        for i in 0..200 {
            let a = round(((i * 7919) % 211) as f64 * 1.37 - 120.0, 2);
            b = round(b + a, 2);
            day.push(i as f64);
            amount.push(a);
            balance.push(b);
        }
        let t = table(
            &["day", "amount", "balance"],
            vec![day, amount, balance],
            vec![Some(0), Some(2), Some(2)],
        );
        let d = explain(&t, "balance").expect("a running total");
        assert_eq!(d.formula_text, "previous balance + amount");
        assert!(explain(&t, "amount").is_none());
    }

    #[test]
    fn a_running_total_with_steps_of_one() {
        // Whole numbers, and some deposits of -1 or 1: those rows follow
        // the running total too (#386).
        let (mut day, mut deposit, mut balance) = (vec![], vec![], vec![]);
        let (mut b, mut seed) = (100.0, 8u64);
        for i in 0..40 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let d = match i % 9 {
                4 => -1.0,
                7 => 1.0,
                _ => ((seed >> 33) % 171) as f64 - 50.0,
            };
            b += d;
            day.push(i as f64);
            deposit.push(d);
            balance.push(b);
        }
        let t = table(
            &["day", "deposit", "balance"],
            vec![day, deposit, balance],
            vec![Some(0); 3],
        );
        let d = explain(&t, "balance").expect("a running total");
        assert_eq!(d.formula_text, "previous balance + deposit");
        assert_eq!(d.matched, d.checked);
    }

    #[test]
    fn growth_in_percent_from_the_previous_row() {
        // growth_pct = round(100 * (revenue - previous revenue) / previous
        // revenue, 1), empty on the first year (#420).
        let (mut year, mut revenue, mut growth) = (vec![], vec![], vec![]);
        let mut seed = 21u64;
        for i in 0..40 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let r = 1000.0 + ((seed >> 33) % 8001) as f64;
            let g = revenue
                .last()
                .map_or(f64::NAN, |&p: &f64| round(100.0 * (r - p) / p, 1));
            year.push(2000.0 + i as f64);
            revenue.push(r);
            growth.push(g);
        }
        let t = table(
            &["year", "revenue", "growth_pct"],
            vec![year, revenue, growth],
            vec![Some(0), Some(0), Some(1)],
        );
        let d = explain(&t, "growth_pct").expect("a growth");
        assert_eq!(
            d.formula_text,
            "100 * (revenue - previous revenue) / previous revenue"
        );
        assert_eq!(d.matched, d.checked);
        assert!(explain(&t, "revenue").is_none());
    }

    fn lcg(seed: &mut u64, n: u64) -> f64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*seed >> 33) % n) as f64
    }

    #[test]
    fn a_moving_average_and_a_record() {
        // ma3 = mean of the last 3 sales, best = largest score so far (#428).
        let mut seed = 3u64;
        let sales: Vec<f64> = (0..60).map(|_| 50.0 + lcg(&mut seed, 101)).collect();
        let ma3: Vec<f64> = (0..60)
            .map(|i| {
                if i < 2 {
                    f64::NAN
                } else {
                    round((sales[i - 2] + sales[i - 1] + sales[i]) / 3.0, 2)
                }
            })
            .collect();
        let mut best = f64::NEG_INFINITY;
        let record: Vec<f64> = sales
            .iter()
            .map(|&s| {
                best = best.max(s);
                best
            })
            .collect();
        let week: Vec<f64> = (1..=60).map(f64::from).collect();
        let t = table(
            &["week", "sales", "ma3", "best"],
            vec![week, sales, ma3, record],
            vec![Some(0), Some(0), Some(2), Some(0)],
        );
        let d = explain(&t, "ma3").expect("a moving average");
        assert_eq!(d.formula_text, "mean of sales over the last 3 rows");
        assert_eq!(d.matched, d.checked);
        let d = explain(&t, "best").expect("a record");
        assert_eq!(d.formula_text, "largest sales so far");
        assert_eq!(d.matched, d.checked);
    }

    #[test]
    fn a_running_average() {
        // avg = the mean of all sales so far, in cents (#576).
        let mut seed = 5u64;
        let sales: Vec<f64> = (0..60).map(|_| 50.0 + lcg(&mut seed, 101)).collect();
        let mut sum = 0.0;
        let avg: Vec<f64> = (0..60)
            .map(|i| {
                sum += sales[i];
                round(sum / (i + 1) as f64, 2)
            })
            .collect();
        let week: Vec<f64> = (1..=60).map(f64::from).collect();
        let t = table(
            &["week", "sales", "avg"],
            vec![week, sales, avg],
            vec![Some(0), Some(0), Some(2)],
        );
        let d = explain(&t, "avg").expect("a running average");
        assert_eq!(d.formula_text, "mean of sales so far");
        assert_eq!(d.matched, d.checked);
    }

    #[test]
    fn a_count_per_team_so_far() {
        // game = the number of the team's game, in the order of the rows.
        let mut seed = 11u64;
        let (mut rows, mut team, mut game) = (vec![], vec![], vec![]);
        let mut counts = [0.0; 3];
        for i in 0..60 {
            let g = lcg(&mut seed, 3) as usize;
            counts[g] += 1.0;
            rows.push(i as f64 + 1.0);
            team.push(g as f64);
            game.push(counts[g]);
        }
        let mut t = table(
            &["row", "team", "game"],
            vec![rows, team, game],
            vec![Some(0); 3],
        );
        t.labels = vec![
            None,
            Some(vec!["red".into(), "blue".into(), "green".into()]),
            None,
        ];
        let d = explain(&t, "game").expect("game");
        assert_eq!(d.formula_text, "count of rows so far with the same team");
        assert_eq!(d.matched, 60);
    }

    #[test]
    fn a_rank_with_ties() {
        // place = rank of points, largest first, ties sharing a place and
        // the next place skipped (#431).
        let mut seed = 3u64;
        let points: Vec<f64> = (0..40).map(|_| 10.0 * lcg(&mut seed, 30)).collect();
        let place: Vec<f64> = points
            .iter()
            .map(|p| 1.0 + points.iter().filter(|q| *q > p).count() as f64)
            .collect();
        let id: Vec<f64> = (1..=40).map(f64::from).collect();
        let t = table(
            &["id", "points", "place"],
            vec![id, points, place],
            vec![Some(0); 3],
        );
        let profile = crate::profile::profile(&t);
        let d = rank(&t, 2, &ScanConfig::default(), &profile, &[]).expect("place");
        assert_eq!(d.formula_text, "rank of points, largest first");
        assert_eq!(d.matched, 40);
    }

    #[test]
    fn stock_from_what_comes_in_and_goes_out() {
        let mut seed = 4u64;
        let (mut day, mut received, mut shipped, mut stock) = (vec![], vec![], vec![], vec![]);
        let mut s = 100.0;
        for i in 0..80 {
            let (a, b) = (lcg(&mut seed, 21), lcg(&mut seed, 21));
            s += a - b;
            day.push(i as f64 + 1.0);
            received.push(a);
            shipped.push(b);
            stock.push(s);
        }
        let t = table(
            &["day", "received", "shipped", "stock"],
            vec![day, received, shipped, stock],
            vec![Some(0); 4],
        );
        let d = explain(&t, "stock").expect("stock");
        assert_eq!(d.formula_text, "previous stock + received - shipped");
    }

    #[test]
    fn a_running_total_per_label_with_the_rows_mixed() {
        // region_total = previous region_total of the same region + units
        // (#490).
        let mut seed = 23u64;
        let (mut row, mut region, mut units, mut total) = (vec![], vec![], vec![], vec![]);
        let mut sums = [0.0; 2];
        for i in 0..60 {
            let g = usize::from(lcg(&mut seed, 2) > 0.0);
            let u = 1.0 + lcg(&mut seed, 50);
            sums[g] += u;
            row.push(i as f64);
            region.push(g as f64);
            units.push(u);
            total.push(sums[g]);
        }
        let t = table(
            &["row", "region", "units", "region_total"],
            vec![row, region, units, total],
            vec![Some(0); 4],
        );
        let d = explain(&t, "region_total").expect("region_total");
        assert_eq!(
            d.formula_text,
            "previous region_total of the same region + units"
        );
    }

    #[test]
    fn a_balance_that_goes_down_by_a_column() {
        // balance = previous balance - principal, principal = 300 -
        // interest (#502).
        let (mut month, mut interest, mut principal, mut balance) =
            (vec![], vec![], vec![], vec![]);
        let mut b: f64 = 10000.0;
        for i in 0..80 {
            let int = round(b * 0.01, 2);
            let p = round(300.0 - int, 2);
            b = round(b - p, 2);
            month.push(i as f64);
            interest.push(int);
            principal.push(p);
            balance.push(b);
        }
        let t = table(
            &["month", "interest", "principal", "balance"],
            vec![month, interest, principal, balance],
            vec![Some(0), Some(2), Some(2), Some(2)],
        );
        let d = explain(&t, "balance").expect("balance");
        assert_eq!(d.formula_text, "previous balance - principal");
    }

    #[test]
    fn a_balance_from_debit_and_credit_left_blank() {
        // balance = previous balance + credit - debit, with the debit blank
        // on a credit row and the credit blank on a debit row (#473).
        let mut seed = 11u64;
        let (mut day, mut debit, mut credit, mut balance) = (vec![], vec![], vec![], vec![]);
        let mut b = 1000.0;
        for i in 0..50 {
            let amount = round(1.0 + lcg(&mut seed, 30000) / 100.0, 2);
            let pay = lcg(&mut seed, 3) > 0.0;
            b = round(b + if pay { -amount } else { amount }, 2);
            day.push(i as f64);
            debit.push(if pay { amount } else { f64::NAN });
            credit.push(if pay { f64::NAN } else { amount });
            balance.push(b);
        }
        let t = table(
            &["day", "debit", "credit", "balance"],
            vec![day, debit, credit, balance],
            vec![Some(0), Some(2), Some(2), Some(2)],
        );
        let d = explain(&t, "balance").expect("balance");
        assert_eq!(d.formula_text, "previous balance + credit - debit");
    }

    #[test]
    fn a_running_total_times_a_constant_step() {
        // velocity = previous velocity + 0.5 * accel, every half second.
        let mut seed = 8u64;
        let (mut t, mut accel, mut velocity) = (vec![], vec![], vec![]);
        let mut v = 0.0;
        for i in 0..80 {
            let a = (lcg(&mut seed, 401) - 200.0) / 100.0;
            v = round(v + 0.5 * a, 3);
            t.push(0.5 * i as f64);
            accel.push(a);
            velocity.push(v);
        }
        let tb = table(
            &["t", "accel", "velocity"],
            vec![t, accel, velocity],
            vec![Some(1), Some(2), Some(3)],
        );
        let d = explain(&tb, "velocity").expect("velocity");
        assert_eq!(d.formula_text, "previous velocity + 0.5 * accel");
    }

    #[test]
    fn a_row_number_is_no_running_total() {
        // id grows by 1 a row; height stays within 1 of that (#429).
        let mut seed = 7u64;
        let id: Vec<f64> = (1..=80).map(f64::from).collect();
        let height: Vec<f64> = (0..80).map(|_| 1.5 + lcg(&mut seed, 51) / 100.0).collect();
        let t = table(&["id", "height"], vec![id, height], vec![Some(0), Some(2)]);
        assert!(explain(&t, "id").is_none());
    }

    #[test]
    fn a_gradient_per_stretch_from_heights() {
        // Constant gradients joined by vertical curves (linear gradient).
        let (mut pk, mut z, mut grad, mut kind) = (vec![], vec![], vec![], vec![]);
        let mut h = 10.0;
        let sections = [1.5, -0.8, 2.2, 0.0, -1.7, 0.9];
        let mut s = 0.0;
        for w in sections.windows(2) {
            for (len, curve) in [(60, false), (20, true)] {
                for i in 0..len {
                    let gr = if curve {
                        w[0] + (w[1] - w[0]) * (i as f64 + 0.5) / len as f64
                    } else {
                        w[0]
                    };
                    h += gr / 100.0;
                    s += 1.0;
                    pk.push(s);
                    z.push(round(h, 3));
                    grad.push(round(gr, 4));
                    kind.push(curve as u8 as f64);
                }
            }
        }
        let t = table(
            &["pk", "z", "gradient", "kind"],
            vec![pk, z, grad, kind],
            vec![Some(0), Some(3), Some(4), Some(0)],
        );
        let d = explain(&t, "gradient").expect("gradient from heights");
        assert_eq!(d.formula_text, "100 * slope of z over pk on each stretch");
    }

    #[test]
    fn a_gradient_that_only_nearly_matches_the_heights() {
        // Heights computed from gradients a few thousandths away from the
        // ones given with 4 decimals.
        let (mut pk, mut z, mut grad) = (vec![], vec![], vec![]);
        let mut h = 10.0;
        let mut s = 0.0;
        for (k, given) in [1.5, -0.8, 2.2, 0.4, -1.7, 0.9, 1.2, -0.4]
            .into_iter()
            .enumerate()
        {
            let off = [0.003, -0.004, 0.002, -0.001][k % 4];
            for _ in 0..40 + 7 * k {
                h += (given + off) / 100.0;
                s += 1.0;
                pk.push(s);
                z.push(h);
                grad.push(given);
            }
        }
        let t = table(
            &["pk", "z", "gradient"],
            vec![pk, z, grad],
            vec![Some(0), None, Some(4)],
        );
        let d = explain(&t, "gradient").expect("gradient from heights");
        assert!(
            d.formula_text
                .starts_with("about 100 * slope of z over pk on each stretch (within 0.00"),
            "{}",
            d.formula_text
        );
        assert!(d.within.is_some_and(|w| w <= 0.005), "{:?}", d.within);
    }
}
