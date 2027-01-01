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
        return Err(format!(
            "{} is text read as {labels} (a category), so no formula computes it; `regrex describe` (MCP describe_table) lists the rules on other columns that set categories, such as `who = child when age < 16`",
            table.names[t]
        ));
    }
    // Categories are never inputs either: their codes are arbitrary.
    let mut input_cols: Vec<usize> = if inputs.is_empty() {
        (0..table.columns.len())
            .filter(|&c| c != t && !table.is_category(c))
            .collect()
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
    let found = search_on_sample(&x, &y, &config, FIT_SAMPLE_ROWS).map_err(|e| e.to_string())?;
    if stop.is_stopped() && !allow_partial {
        // A cancelled search returns what it had found so far, which for a
        // fit would look like a finished answer. Say so instead.
        return Err("cancelled".into());
    }
    let names: Vec<String> = input_cols.iter().map(|&c| table.names[c].clone()).collect();
    Ok(
        crate::report::FitReport::new(&table.names[t], &names, rows.len(), &found)
            .ranked_within_1pct(config.relative),
    )
}
