//! Fitting formulas for one column of a file (`regrex fit`, MCP
//! `fit_formula`, Python `fit_file`).

use crate::open::column_index;
use regrex_core::{search_on_sample, SearchConfig, Stop};

/// Rows `fit` searches on at most (see [`search_on_sample`]).
const FIT_SAMPLE_ROWS: usize = 5000;

/// Searches formulas for one column, using the rows with no missing values.
///
/// The target may not be one of its own inputs: `total = total` is a
/// perfect fit and a useless answer, and an agent reading the report could
/// mistake it for a discovered rule. Repeated inputs are dropped, and
/// categories are never the target or an input (their numbers are codes).
/// With `allow_partial`, a search stopped by `stop` returns what it found
/// so far; without it, it fails as cancelled. `max_size` and `results` are
/// checked by the caller.
pub fn fit_column(
    loaded: &crate::Loaded,
    target: &str,
    inputs: &[String],
    max_size: usize,
    results: usize,
    stop: &Stop,
    allow_partial: bool,
) -> Result<crate::report::FitReport, String> {
    let table = &loaded.table;
    let t = column_index(table, target)?;
    if table.is_category(t) {
        // Its numbers are codes for labels: a formula for them means nothing.
        let labels = table
            .labels
            .get(t)
            .and_then(Option::as_ref)
            .map_or(0, Vec::len);
        let labels = if labels > 0 {
            format!("{labels} labels")
        } else {
            "labels".to_string()
        };
        // The rule that sets it, when there is one (#623).
        let rule = crate::report::RuleJson::all(table)
            .into_iter()
            .find(|r| r.column == table.names[t]);
        if let Some(r) = rule {
            return Err(format!(
                "{} is text read as {labels} (a category), so no formula computes it; it is set by a rule on {} of {} rows: {} = {} (check it with `regrex check --formula`)",
                table.names[t], r.matched_rows, r.checked_rows, r.column, r.rule
            ));
        }
        return Err(format!(
            "{} is text read as {labels} (a category), so no formula computes it, and no rule on other columns sets it (as `who = child when age < 16` would)",
            table.names[t]
        ));
    }
    // Categories are never inputs either: their codes are arbitrary.
    let mut input_cols: Vec<usize> = if inputs.is_empty() {
        let all: Vec<usize> = (0..table.columns.len())
            .filter(|&c| c != t && !table.is_category(c))
            .collect();
        // A number read from inside a text column (`name#num` of `p17`) is
        // most often a label's counter: leave it out unless named.
        let own: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&c| loaded.header_position(&table.names[c]).is_some())
            .collect();
        if own.is_empty() {
            all
        } else {
            own
        }
    } else {
        inputs
            .iter()
            .map(|n| {
                let c = column_index(table, n)?;
                if table.is_category(c) {
                    return Err(format!(
                        "{} is text read as labels (a category), so it cannot be an input of a formula",
                        table.names[c]
                    ));
                }
                Ok(c)
            })
            .collect::<Result<_, _>>()?
    };
    if input_cols.contains(&t) {
        return Err(format!(
            "the target column {target:?} cannot be one of its own inputs"
        ));
    }
    // Drop repeats, keeping the order the caller asked for.
    let mut seen: Vec<usize> = Vec::new();
    input_cols.retain(|c| {
        if seen.contains(c) {
            false
        } else {
            seen.push(*c);
            true
        }
    });
    if input_cols.is_empty() {
        return Err("at least one input column is needed".into());
    }
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| {
            table.columns[t][r].is_finite()
                && input_cols.iter().all(|&c| table.columns[c][r].is_finite())
        })
        .collect();
    let x: Vec<Vec<f64>> = input_cols
        .iter()
        .map(|&c| rows.iter().map(|&r| table.columns[c][r]).collect())
        .collect();
    let y: Vec<f64> = rows.iter().map(|&r| table.columns[t][r]).collect();
    // Use units only when every column involved has one.
    let mut config = SearchConfig::default();
    config.max_size = max_size;
    config.max_results = results;
    let dims: Option<Vec<_>> = input_cols
        .iter()
        .map(|&c| table.unit(c).map(|u| u.dim))
        .collect();
    if let (Some(dims), Some(unit)) = (dims, table.unit(t)) {
        config.input_dims = Some(dims);
        config.target_dim = Some(unit.dim);
    }
    config.relative = regrex_core::spans_orders_of_magnitude(&y);
    config.local_search = true;
    config.stop = stop.clone();
    // On many rows, the search runs on a sample of them and what it finds
    // is scored on all (#465): a fit of 54,000 rows took minutes.
    let mut found =
        search_on_sample(&x, &y, &config, FIT_SAMPLE_ROWS).map_err(|e| e.to_string())?;
    tidy_candidates(&mut found, &x, &y);
    if stop.is_stopped() && !allow_partial {
        // A cancelled search returns what it had found so far, which for a
        // fit would look like a finished answer. Say so instead.
        return Err("cancelled".into());
    }
    let names: Vec<String> = input_cols.iter().map(|&c| table.names[c].clone()).collect();
    let mut report = crate::report::FitReport::new(&table.names[t], &names, rows.len(), &found)
        .ranked_within_1pct(config.relative);
    report.rule = rule_on(table, t, &input_cols);
    Ok(report)
}

/// The rule of a fit, for values given directly (MCP `fit_values`): the rule that
/// sets `y`, named `target`, from the columns `x` named `names`.
pub fn rule_for_values(
    names: &[String],
    x: &[Vec<f64>],
    y: &[f64],
    target: &str,
) -> Option<crate::report::RuleJson> {
    let n = names.len() + 1;
    let table = regrex_core::Table {
        names: names.iter().cloned().chain([target.to_string()]).collect(),
        columns: x.iter().cloned().chain([y.to_vec()]).collect(),
        decimals: vec![None; n],
        units: Vec::new(),
        timestamps: Vec::new(),
        labels: vec![None; n],
    };
    let inputs: Vec<usize> = (0..names.len()).collect();
    rule_on(&table, names.len(), &inputs)
}

/// The rule that sets column `t` from `inputs` alone, if one does: a
/// column of a few values is most often set by conditions (`shipping =
/// 4.99 when subtotal < 50, else 0`), which a smooth formula only
/// imitates (#630).
fn rule_on(
    table: &regrex_core::Table,
    t: usize,
    inputs: &[usize],
) -> Option<crate::report::RuleJson> {
    let distinct: std::collections::BTreeSet<u64> = table.columns[t]
        .iter()
        .filter(|v| v.is_finite())
        .map(|v| v.to_bits())
        .take(9)
        .collect();
    if distinct.len() > 8 {
        return None;
    }
    let cols: Vec<usize> = inputs.iter().copied().chain([t]).collect();
    let sub = regrex_core::Table {
        names: cols.iter().map(|&c| table.names[c].clone()).collect(),
        columns: cols.iter().map(|&c| table.columns[c].clone()).collect(),
        decimals: cols
            .iter()
            .map(|&c| table.decimals.get(c).copied().flatten())
            .collect(),
        units: cols.iter().map(|&c| table.unit(c)).collect(),
        timestamps: cols
            .iter()
            .map(|&c| table.timestamps.get(c).copied().unwrap_or(false))
            .collect(),
        labels: cols
            .iter()
            .map(|&c| table.labels.get(c).cloned().flatten())
            .collect(),
    };
    crate::report::RuleJson::all(&sub)
        .into_iter()
        .find(|r| r.column == table.names[t])
}

/// Writes each candidate's constants as the round numbers that fit as
/// well (`10000`, one sixtieth) and its formula in its plainest form
/// (`weight / height^2`), and measures it again on `x` and `y`. Every fit
/// (`regrex fit`, MCP `fit_values`, Python `fit`, the web) goes through it,
/// so they write the same formula.
pub fn tidy_candidates(found: &mut [regrex_core::Candidate], x: &[Vec<f64>], y: &[f64]) {
    let n = y.len();
    if n == 0 {
        return;
    }
    let mean = y.iter().sum::<f64>() / n as f64;
    let variance = y.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n as f64;
    for c in found {
        let expr = regrex_core::simplify::merge_like_terms(&with_whole_reciprocals(&c.expr, x, y));
        if expr == c.expr {
            continue;
        }
        let pred = expr.eval(x, &[], n);
        let errors: Vec<f64> = pred.iter().zip(y).map(|(p, t)| p - t).collect();
        if errors.iter().any(|e| !e.is_finite()) {
            continue;
        }
        let mse = errors.iter().map(|e| e * e).sum::<f64>() / n as f64;
        c.expr = expr;
        c.mse = mse;
        if variance > 0.0 {
            c.nmse = mse / variance;
            c.r2 = 1.0 - c.nmse;
        }
        c.max_abs_error = errors.iter().fold(0.0, |m, e| e.abs().max(m));
        c.within_1pct = pred
            .iter()
            .zip(y)
            .filter(|(p, t)| (*p - *t).abs() <= 0.01 * t.abs())
            .count() as f64
            / n as f64;
    }
}

/// `e` with each constant within 1e-4 of one over a whole number
/// (`0.0166667`, one sixtieth) replaced by it, when that fits `y` as well:
/// the report then writes `speed * time / 60`.
fn with_whole_reciprocals(e: &regrex_core::Expr, x: &[Vec<f64>], y: &[f64]) -> regrex_core::Expr {
    use regrex_core::Expr;
    fn constants(e: &Expr, out: &mut Vec<f64>) {
        match e {
            Expr::Const(c) => out.push(*c),
            Expr::Unary(_, a) => constants(a, out),
            Expr::Binary(_, a, b) => {
                constants(a, out);
                constants(b, out);
            }
            _ => {}
        }
    }
    fn replace(e: &Expr, from: f64, to: f64) -> Expr {
        match e {
            Expr::Const(c) if *c == from => Expr::Const(to),
            Expr::Unary(op, a) => Expr::unary(*op, replace(a, from, to)),
            Expr::Binary(op, a, b) => Expr::binary(*op, replace(a, from, to), replace(b, from, to)),
            _ => e.clone(),
        }
    }
    let sse = |e: &Expr| {
        e.eval(x, &[], y.len())
            .iter()
            .zip(y)
            .map(|(p, t)| (p - t) * (p - t))
            .sum::<f64>()
    };
    let mut values = Vec::new();
    constants(e, &mut values);
    let mut out = e.clone();
    let mut error = sse(&out);
    for c in values {
        let r = (1.0 / c).round();
        let reciprocal = 1.0 / r;
        // `10003` fitted to a rounded column as `10000`: one or two
        // significant digits, within 0.1%.
        let mut round = [1, 2].into_iter().map(|digits| {
            let scale = 10f64.powi(c.abs().log10().floor() as i32 + 1 - digits);
            (c / scale).round() * scale
        });
        let exact = if c.abs() < 1.0 / 3.0 && r.abs() <= 1e5 && ((reciprocal - c) / c).abs() <= 1e-4
        {
            reciprocal
        } else if let Some(v) = round.find(|v| *v != 0.0 && ((v - c) / c).abs() <= 1e-3) {
            v
        } else {
            continue;
        };
        if exact == c || !c.is_finite() || c == 0.0 {
            continue;
        }
        let candidate = replace(&out, c, exact);
        let new = sse(&candidate);
        if new.is_finite() && new <= 1.2 * error + 1e-24 {
            out = candidate;
            error = new.max(error);
        }
    }
    out
}
