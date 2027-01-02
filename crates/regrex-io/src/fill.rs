//! Repairing a file with the formulas found in it (#198): the empty cells
//! of a derived column are filled from its formula, rounded the way the
//! column is written, and the cells that break the formula are flagged (or,
//! on request, replaced).
//!
//! Only formulas the scan finds at least likely fill cells by default: a
//! filled cell is a claim about the data, so it must rest on a formula that
//! holds on the rest of the file. A wrong cell in one column often breaks
//! the formulas of the columns computed from it too, so a row flagged in
//! several columns has one wrong cell, not several.

use crate::Loaded;
use regrex_core::confidence::{assess, Confidence};
use regrex_core::rounding::Rule;
use regrex_core::scan::Condition;
use regrex_core::{DerivedColumn, Expr, Table};
use serde::Serialize;

/// What `fill` may do.
#[derive(Debug, Clone, Copy)]
pub struct FillOptions {
    /// Add a `<column>_regrex` column per derived column saying, for each
    /// row, `filled`, `breaks`, `replaced`, `ok` or nothing.
    pub flag: bool,
    /// Replace the values that break the formula, not only empty cells.
    pub overwrite: bool,
    /// The least confidence a formula needs to change cells.
    pub min_confidence: Confidence,
}

impl Default for FillOptions {
    fn default() -> Self {
        FillOptions {
            flag: false,
            overwrite: false,
            min_confidence: Confidence::Likely,
        }
    }
}

/// What was done to one derived column.
#[derive(Debug, Clone, Serialize)]
pub struct FillColumn {
    /// The column.
    pub column: String,
    /// Its formula.
    pub formula: String,
    /// Empty cells filled from the formula.
    pub filled: usize,
    /// Cells whose value breaks the formula (rows from 1 in `breaks_rows`,
    /// the first 20).
    pub breaks: usize,
    /// Rows, from 1, of the first cells that break it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub breaks_rows: Vec<usize>,
    /// Cells that broke the formula and were replaced (`overwrite`).
    pub replaced: usize,
    /// Cells that broke the formula but were not replaced (`overwrite`):
    /// their row breaks other formulas too and the wrong cell cannot be
    /// told, or replacing it would break a formula that holds there.
    #[serde(skip_serializing_if = "is_zero")]
    pub ambiguous: usize,
    /// Why the column was left as it is, if it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

/// The repaired file.
#[derive(Debug, Clone)]
pub struct Filled {
    /// Column names, the flag columns last.
    pub header: Vec<String>,
    /// Every row as text.
    pub rows: Vec<Vec<String>>,
    /// One entry per derived column.
    pub columns: Vec<FillColumn>,
    /// Lines of the file that are not rows of the table, and so are not
    /// written: `2 lines above the header`, `the totals row`...
    pub not_written: Vec<String>,
    /// Whether the file writes decimals with a comma (`1,5`).
    pub decimal_comma: bool,
    /// Rows (counted from 1) with more cells than the header has names,
    /// left as they are: their cells are likely moved by a comma inside a
    /// value that is not quoted.
    pub rows_left_as_they_are: Vec<usize>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Why `d` must not change cells, if it must not.
fn skip_reason(loaded: &Loaded, d: &DerivedColumn, min: Confidence) -> Option<String> {
    let name = &loaded.table.names[d.target];
    if loaded.header_position(name).is_none() {
        Some("it is read from inside a text column".to_string())
    } else if loaded.converted.iter().any(|(c, _)| c == name) {
        Some("its values are text read as numbers (dates, times, units)".to_string())
    } else if d.steps {
        Some("it links each row to the previous one".to_string())
    } else if d
        .regime
        .as_ref()
        .is_some_and(|g| g.pieces.iter().any(|p| p.per_run || p.steps))
    {
        Some("its constants change from run to run".to_string())
    } else {
        let a = assess(d);
        (a.level < min).then(|| {
            // The way to fill it anyway, for a person or an agent that
            // judges the formula right (#555).
            format!(
                "the formula is only {}: {} (a minimum confidence of {} fills it)",
                a.level.as_str(),
                a.caveats.join("; "),
                a.level.as_str()
            )
        })
    }
}

/// Whether row `r` holds a value that breaks `d`.
fn breaks_at(table: &Table, d: &DerivedColumn, r: usize) -> bool {
    table.columns[d.target][r].is_finite()
        && d.exceptions.binary_search(&r).is_ok()
        && !d.in_other_formula(r)
        // A row the formula gives nothing (its `class` is empty) does not
        // break it (#664).
        && formula_value(table, d, r).is_some()
}

/// Rows listed in `breaks_rows`.
const MAX_ROWS: usize = 20;

/// Fills the empty cells of each column of `derived` in `loaded` from its
/// formula, and finds the cells that break it.
pub fn fill(loaded: &Loaded, derived: &[DerivedColumn], options: FillOptions) -> Filled {
    let table = &loaded.table;
    let mut header = loaded.header.clone();
    let mut rows = loaded.rows.to_vecs();
    // Every row as long as the header, so the flag columns line up: a
    // short row gets empty cells, and a row with more cells than names
    // (most often a comma inside a value that is not quoted, which moves
    // the cells after it) keeps its extra cells aside, to write them back
    // at its end, and is left as it is (#510).
    let width = header.len();
    let mut extras: Vec<Vec<String>> = Vec::with_capacity(rows.len());
    for row in &mut rows {
        let extra = if row.len() > width {
            row.split_off(width)
        } else {
            Vec::new()
        };
        extras.push(if extra.iter().all(|c| c.trim().is_empty()) {
            Vec::new()
        } else {
            extra
        });
        row.resize(width, String::new());
    }
    let shifted: Vec<bool> = extras.iter().map(|e| !e.is_empty()).collect();
    let skips: Vec<Option<String>> = derived
        .iter()
        .map(|d| skip_reason(loaded, d, options.min_confidence))
        .collect();
    // The formula whose cell is wrong on each row that breaks some: the one
    // that breaks, or, when several break, the one whose column all the
    // others read (a wrong `vat` breaks `vat = 0.21 * net` and `total =
    // net + vat`). None when it cannot be told: such rows are flagged but
    // not overwritten.
    let mut broken: Vec<Vec<usize>> = vec![Vec::new(); table.n_rows()];
    for (i, (d, skip)) in derived.iter().zip(&skips).enumerate() {
        if skip.is_none() {
            for (r, list) in broken.iter_mut().enumerate() {
                if breaks_at(table, d, r) {
                    list.push(i);
                }
            }
        }
    }
    // Replacing it must not break a formula that holds on the row (a `vat`
    // at another rate that `total` adds up with is left as it is).
    let culprit: Vec<Option<usize>> = broken
        .iter()
        .enumerate()
        .map(|(r, list)| {
            let mut found = list.iter().copied().filter(|&i| {
                list.iter()
                    .all(|&j| j == i || derived[j].inputs.contains(&derived[i].target))
            });
            let i = match (found.next(), found.next()) {
                (Some(i), None) => i,
                _ => return None,
            };
            let read_elsewhere = derived
                .iter()
                .zip(&skips)
                .enumerate()
                .any(|(j, (d, skip))| {
                    skip.is_none()
                        && !list.contains(&j)
                        && d.inputs.contains(&derived[i].target)
                        && table.columns[d.target][r].is_finite()
                });
            (!read_elsewhere).then_some(i)
        })
        .collect();
    let mut columns = Vec::new();
    for (i, (d, skip)) in derived.iter().zip(skips).enumerate() {
        let name = &table.names[d.target];
        let mut report = FillColumn {
            column: name.clone(),
            formula: d.formula_text.clone(),
            filled: 0,
            breaks: 0,
            breaks_rows: Vec::new(),
            replaced: 0,
            ambiguous: 0,
            skipped: None,
        };
        let position = loaded.header_position(name);
        let mut flags = vec![String::new(); rows.len()];
        if let (None, Some(position)) = (&skip, position) {
            let style = Style::of(loaded, position);
            let exact = unrounded(table, d);
            for r in 0..table.n_rows().min(rows.len()) {
                if shifted[r] {
                    continue;
                }
                let stored = table.columns[d.target][r];
                let breaks = breaks_at(table, d, r);
                let value = if exact {
                    formula_value(table, d, r)
                } else {
                    value(table, d, r)
                };
                let text = |v: f64| {
                    if exact {
                        exact_text(table, d, v)
                    } else {
                        text(table, d, v)
                    }
                };
                let Some(value) = value else {
                    if breaks {
                        flags[r] = "breaks".into();
                    }
                    continue;
                };
                // `?`, `NA` or `-` written for a missing value is empty too.
                let empty = rows[r]
                    .get(position)
                    .is_none_or(|c| crate::cells::is_missing(c));
                if empty && !stored.is_finite() {
                    set(&mut rows[r], position, style.write(text(value)));
                    report.filled += 1;
                    flags[r] = "filled".into();
                } else if breaks {
                    report.breaks += 1;
                    if report.breaks_rows.len() < MAX_ROWS {
                        report.breaks_rows.push(r + 1);
                    }
                    if options.overwrite && culprit[r].is_none() {
                        report.ambiguous += 1;
                        flags[r] = "breaks".into();
                    } else if options.overwrite && culprit[r] == Some(i) {
                        set(&mut rows[r], position, style.write(text(value)));
                        report.replaced += 1;
                        flags[r] = "replaced".into();
                    } else {
                        flags[r] = "breaks".into();
                    }
                } else if stored.is_finite() {
                    flags[r] = "ok".into();
                }
            }
        }
        if options.flag && skip.is_none() {
            header.push(format!("{name}_regrex"));
            for (row, flag) in rows.iter_mut().zip(flags) {
                row.push(flag);
            }
        }
        report.skipped = skip;
        columns.push(report);
    }
    // An input with empty cells that no formula gives is filled by solving
    // a formula for it (`discount = 1 - total / (qty * price)` fills
    // `total`), where the value found gives the formula's column back.
    let targets: Vec<usize> = derived.iter().map(|d| d.target).collect();
    let mut solved_columns: Vec<usize> = Vec::new();
    for (d, report) in derived.iter().zip(columns.clone()) {
        if report.skipped.is_some() || d.regime.is_some() || d.steps || d.other.is_some() {
            continue;
        }
        for &var in &d.inputs {
            if targets.contains(&var) || solved_columns.contains(&var) || var == d.target {
                continue;
            }
            let (Some(position), Some(decimals)) = (
                loaded.header_position(&table.names[var]),
                table.decimals[var],
            ) else {
                continue;
            };
            // Not a column of dates or times, whose cells are no numbers.
            if loaded
                .converted
                .iter()
                .any(|(c, how)| *c == table.names[var] && !how.starts_with("numbers in "))
            {
                continue;
            }
            let style = Style::of(loaded, position);
            let Some(solved) =
                regrex_core::simplify::solve_for(&d.formula, var, Expr::Var(d.target))
            else {
                continue;
            };
            // Whether the formula's column holds its values far closer than
            // its decimals round them (`0.05` for a discount of exactly 5%).
            let exact = d.rounding.is_none()
                && table.decimals[d.target].is_some_and(|k| {
                    let half = 0.5 / 10f64.powi(k as i32);
                    let mut checked = 0;
                    let worst = (0..table.n_rows())
                        .filter(|r| d.exceptions.binary_search(r).is_err())
                        .filter_map(|r| {
                            let row: Vec<f64> = table.columns.iter().map(|c| c[r]).collect();
                            let e = (d.formula.eval_row(&row, &[]) - row[d.target]).abs();
                            e.is_finite().then_some(e)
                        })
                        .inspect(|_| checked += 1)
                        .fold(0.0, f64::max);
                    checked >= 4 && worst < 0.1 * half
                });
            let mut filled = 0;
            let mut flags = vec![String::new(); rows.len()];
            for r in 0..table.n_rows().min(rows.len()) {
                if shifted[r] {
                    continue;
                }
                let empty = rows[r]
                    .get(position)
                    .is_none_or(|c| crate::cells::is_missing(c));
                if !empty || table.columns[var][r].is_finite() {
                    if table.columns[var][r].is_finite() {
                        flags[r] = "ok".into();
                    }
                    continue;
                }
                let mut row: Vec<f64> = table.columns.iter().map(|c| c[r]).collect();
                let v = solved.eval_row(&row, &[]);
                if !v.is_finite() {
                    continue;
                }
                let scale = 10f64.powi(decimals as i32);
                // As in the scan, a value a hair below a half counts as it.
                let v = ((v * scale * 1e6).round() / 1e6).round() / scale;
                let stored = table.columns[d.target][r];
                let mut gives_back = |x: f64| {
                    row[var] = x;
                    let back = d.formula.eval_row(&row, &[]);
                    back.is_finite() && round(table, d, back) == stored
                };
                // The value must give the formula's column back, and be
                // the only one that does unless that column holds the
                // formula's values unrounded: a rounded or truncated result
                // leaves several.
                let step = 1.0 / scale;
                if !gives_back(v) || !exact && (gives_back(v - step) || gives_back(v + step)) {
                    continue;
                }
                set(
                    &mut rows[r],
                    position,
                    style.write(format!("{v:.*}", decimals as usize)),
                );
                filled += 1;
                flags[r] = "filled".into();
            }
            if filled == 0 {
                continue;
            }
            solved_columns.push(var);
            let names: Vec<String> = table.names.clone();
            columns.push(FillColumn {
                column: table.names[var].clone(),
                formula: solved.display_with(&names).to_string(),
                filled,
                breaks: 0,
                breaks_rows: Vec::new(),
                replaced: 0,
                ambiguous: 0,
                skipped: None,
            });
            if options.flag {
                header.push(format!("{}_regrex", table.names[var]));
                for (row, flag) in rows.iter_mut().zip(flags) {
                    row.push(flag);
                }
            }
        }
    }
    for (row, extra) in rows.iter_mut().zip(extras) {
        row.extend(extra);
    }
    Filled {
        header,
        rows,
        columns,
        rows_left_as_they_are: shifted
            .iter()
            .enumerate()
            .filter(|(_, s)| **s)
            .map(|(r, _)| r + 1)
            .collect(),
        not_written: not_written(loaded),
        decimal_comma: loaded
            .rows
            .iter()
            .any(|r| r.iter().any(crate::clearly_decimal_comma)),
    }
}

/// [`fill`] then [`fill_rules`], then the formulas again where a cell a
/// rule filled gives them an input (`shipping = 4.99 when subtotal < 50,
/// else 0`, then `total = subtotal + shipping`) (#612).
pub fn fill_with_rules(
    loaded: &Loaded,
    derived: &[DerivedColumn],
    rules: &[(String, String)],
    options: FillOptions,
) -> Filled {
    let mut filled = fill(loaded, derived, options);
    let formulas = filled.columns.len();
    fill_rules(&mut filled, loaded, rules, options);
    fill_lookups(&mut filled, loaded, derived, options);
    let by_rules: usize = filled.columns[formulas..].iter().map(|c| c.filled).sum();
    if by_rules == 0 || derived.is_empty() {
        return filled;
    }
    let width = loaded.header.len();
    let rows: Vec<Vec<String>> = filled
        .rows
        .iter()
        .map(|r| r.iter().take(width).cloned().collect())
        .collect();
    let Ok(again) = crate::load_rows(loaded.header.clone(), rows) else {
        return filled;
    };
    if again.table.names != loaded.table.names || again.table.n_rows() != loaded.table.n_rows() {
        return filled;
    }
    let second = fill(
        &again,
        derived,
        FillOptions {
            flag: false,
            overwrite: false,
            ..options
        },
    );
    for c in second.columns.iter().filter(|c| c.filled > 0) {
        match filled.columns[..formulas]
            .iter_mut()
            .find(|f| f.column == c.column && f.formula == c.formula)
        {
            Some(f) => f.filled += c.filled,
            None => filled.columns.push(FillColumn {
                breaks: 0,
                breaks_rows: Vec::new(),
                ..c.clone()
            }),
        }
    }
    for (r, (row, new)) in filled.rows.iter_mut().zip(&second.rows).enumerate() {
        if filled.rows_left_as_they_are.contains(&(r + 1)) {
            continue;
        }
        for (c, name) in loaded.header.iter().enumerate() {
            let (Some(old), Some(cell)) = (row.get(c), new.get(c)) else {
                continue;
            };
            if old != cell {
                let cell = cell.clone();
                set(row, c, cell);
                if let Some(flag) = filled
                    .header
                    .iter()
                    .position(|h| *h == format!("{name}_regrex"))
                {
                    set(row, flag, "filled".into());
                }
            }
        }
    }
    filled
}

/// Fills the empty cells of a text column set by another (`region = set
/// by country`, a relation that holds on every row) from the rows with the
/// same value of that other column (#634).
pub fn fill_lookups(
    filled: &mut Filled,
    loaded: &Loaded,
    derived: &[DerivedColumn],
    options: FillOptions,
) {
    // (the column filled, the column it is looked up by, what it says)
    let mut lookups: Vec<(String, String, String)> = Vec::new();
    for relation in crate::text_relations(loaded) {
        let Some(key) = relation
            .formula
            .strip_prefix("set by ")
            .or_else(|| relation.formula.strip_prefix("one to one with "))
        else {
            continue;
        };
        if relation.matched != relation.checked || relation.checked == 0 {
            continue;
        }
        lookups.push((
            relation.column.clone(),
            key.to_string(),
            relation.formula.clone(),
        ));
    }
    // A category a number is set by (`pclass = by class: Third: 3; …`) is
    // also looked up by the number, where each number is one label.
    let table = &loaded.table;
    for d in derived {
        let Some(name) = d
            .formula_text
            .strip_prefix("by ")
            .and_then(|t| t.split_once(':'))
            .map(|(n, _)| n.trim())
        else {
            continue;
        };
        let is_text = |n: &str| {
            let c = table.names.iter().position(|x| x == n);
            c.is_some_and(|c| table.labels.get(c).is_some_and(Option::is_some))
        };
        let target = &table.names[d.target];
        if is_text(name) && !lookups.iter().any(|(c, _, _)| c == name) {
            lookups.push((
                name.to_string(),
                target.clone(),
                format!("one to one with {target}"),
            ));
        }
    }
    for (column, key, formula) in lookups {
        let (Some(at), Some(by)) = (
            loaded.header_position(&column),
            loaded.header_position(&key),
        ) else {
            continue;
        };
        let cell = |row: &Vec<String>, c: usize| row.get(c).map(|v| v.trim().to_string());
        let mut map: std::collections::HashMap<String, Option<String>> = Default::default();
        for row in &filled.rows {
            let (Some(k), Some(v)) = (cell(row, by), cell(row, at)) else {
                continue;
            };
            if crate::cells::is_missing(&k) || crate::cells::is_missing(&v) {
                continue;
            }
            let entry = map.entry(k).or_insert_with(|| Some(v.clone()));
            if entry.as_deref() != Some(v.as_str()) {
                *entry = None;
            }
        }
        let mut report = FillColumn {
            column: column.clone(),
            formula,
            filled: 0,
            breaks: 0,
            breaks_rows: Vec::new(),
            replaced: 0,
            ambiguous: 0,
            skipped: None,
        };
        let mut flags = vec![String::new(); filled.rows.len()];
        for (r, row) in filled.rows.iter_mut().enumerate() {
            if filled.rows_left_as_they_are.contains(&(r + 1)) {
                continue;
            }
            let empty = row.get(at).is_none_or(|c| crate::cells::is_missing(c));
            let value = cell(row, by).and_then(|k| map.get(&k).cloned().flatten());
            match value {
                Some(v) if empty => {
                    set(row, at, v);
                    report.filled += 1;
                    flags[r] = "filled".into();
                }
                Some(_) => flags[r] = "ok".into(),
                None => {}
            }
        }
        if report.filled == 0 {
            continue;
        }
        if options.flag {
            let name = format!("{column}_regrex");
            if !filled.header.contains(&name) {
                filled.header.push(name);
                for (row, flag) in filled.rows.iter_mut().zip(flags) {
                    row.push(flag);
                }
            }
        }
        filled.columns.push(report);
    }
}

/// A report, in the shape [`crate::recheck::saved_derived`] and
/// [`rules_to_fill`] read, of formulas and rules the caller gives
/// (`vat = 0.21 * net`, `late = yes when delivered > due, else no`), so that
/// `fill --formula` fills from them instead of from a scan. Fails on a
/// formula with constants to fit, and on one that holds on too few rows to
/// fill from.
pub fn report_of(loaded: &Loaded, formulas: &[String]) -> Result<serde_json::Value, String> {
    let table = &loaded.table;
    let (mut derived, mut rules) = (Vec::new(), Vec::new());
    for text in formulas {
        if crate::rule_check::is_rule(text) {
            let r = crate::rule_check::check_rule(table, None, text)?;
            if 2 * r.matched_rows < r.checked_rows {
                return Err(format!(
                    "`{text}` holds on {} of {} rows, too few to fill from (see `regrex check --formula`)",
                    r.matched_rows, r.checked_rows
                ));
            }
            rules.push(serde_json::json!({
                "column": r.column, "rule": r.rule, "wrong_count": r.wrong_count,
            }));
            continue;
        }
        let own = crate::own_formula::parse_own_formula(&table.names, None, text)?;
        if let Some(c) = own.constants.first() {
            let column = crate::own_formula::likely_column(c, &table.names)
                .map(|column| format!(", or {column} misspelled"))
                .unwrap_or_default();
            return Err(format!(
                "`{text}`: {c} is no column{column}. A constant to fit has to be given as a number; `regrex check --formula` finds it"
            ));
        }
        let column = &table.names[own.target];
        let formula = crate::own_formula::split_target(text).1;
        // `0.21 * net, truncated to 2 decimals`: the rounding as a saved
        // report keeps it; a margin (`, within 0.01`) is left out (#660).
        let (plain, margin) = crate::own_formula::without_scan_suffix(formula);
        // The formula as parsed, so `df['net'] * 0.21` or `round(…, 2)` is
        // read as `check` reads it (#683).
        let parsed = own.shape.display_with(&table.names).to_string();
        let item = match formula
            .strip_prefix(plain)
            .map(|r| r.trim_start_matches(',').trim())
        {
            Some(r) if !r.is_empty() && margin.is_none() => {
                serde_json::json!({ "column": column, "formula": format!("{parsed}, {r}"), "rounding": r })
            }
            _ => serde_json::json!({ "column": column, "formula": parsed }),
        };
        let one = serde_json::json!({ "derived": [item.clone()] });
        if crate::recheck::saved_derived(loaded, &one).map_or(true, |d| d.is_empty()) {
            return Err(format!(
                "`{text}` holds on fewer than half the rows of {column}, too few to fill from (see `regrex check --formula`)"
            ));
        }
        derived.push(item);
    }
    Ok(serde_json::json!({ "derived": derived, "rules": rules }))
}

/// The rules of a saved report (its `rules`, as `(column, rule)`), or,
/// with none, those found in `loaded`: what [`fill_rules`] fills from.
/// A scan keeps a rule only when it breaks on at most 1% of the rows (cells
/// typed wrong); with `min_confidence` sure, only rules that hold on every
/// row fill.
pub fn rules_to_fill(
    loaded: &Loaded,
    saved: Option<&serde_json::Value>,
    min_confidence: Confidence,
) -> Vec<(String, String)> {
    let any = min_confidence != Confidence::Sure;
    match saved {
        Some(saved) => saved["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| any || r["wrong_count"].as_u64().unwrap_or(0) == 0)
            .filter_map(|r| {
                Some((
                    r["column"].as_str()?.to_string(),
                    r["rule"].as_str()?.to_string(),
                ))
            })
            // A formula per regime (`fee = by segment: …`) fills as the
            // rule it is (#651).
            .chain(crate::recheck::saved_regime_rules(saved))
            .collect(),
        None => crate::report::RuleJson::of(loaded)
            .into_iter()
            .filter(|r| any || r.wrong_count == 0)
            .map(|r| (r.column, r.rule))
            .collect(),
    }
}

/// Whether `rule` reads column `column` (names it as a word).
fn reads(rule: &str, column: &str) -> bool {
    rule.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == column)
}

/// `rules` with each after the rules that set the columns it reads (a
/// rule names its inputs as words), else in their order.
fn in_fill_order(rules: &[(String, String)]) -> Vec<&(String, String)> {
    let mut left: Vec<&(String, String)> = rules.iter().collect();
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        // The first rule that reads no column another rule left sets.
        let next = (0..left.len())
            .find(|&i| {
                !left
                    .iter()
                    .enumerate()
                    .any(|(j, (c, _))| j != i && reads(&left[i].1, c))
            })
            .unwrap_or(0);
        out.push(left.remove(next));
    }
    out
}

/// Fills the empty cells of columns set by a rule (`grade = A when total >=
/// 90; …`), after [`fill`] filled the formulas, so that a filled `total`
/// gives its grade (#612). Cells that break a rule are counted, not
/// replaced.
pub fn fill_rules(
    filled: &mut Filled,
    loaded: &Loaded,
    rules: &[(String, String)],
    options: FillOptions,
) {
    if rules.is_empty() {
        return;
    }
    let width = loaded.header.len();
    // The table as filled: read again when a formula or a rule filled
    // cells, so that `adult_male = 1 when who = man` sees the `who` a rule
    // just gave.
    let reread = |filled: &Filled| -> Table {
        let rows: Vec<Vec<String>> = filled
            .rows
            .iter()
            .map(|r| r.iter().take(width).cloned().collect())
            .collect();
        match crate::load_rows(loaded.header.clone(), rows) {
            Ok(l) if l.table.n_rows() == loaded.table.n_rows() => l.table,
            _ => loaded.table.clone(),
        }
    };
    let mut table = if filled.columns.iter().any(|c| c.filled + c.replaced > 0) {
        reread(filled)
    } else {
        loaded.table.clone()
    };
    // Columns rules filled since the table was last read.
    let mut stale: Vec<String> = Vec::new();
    for (column, rule) in in_fill_order(rules) {
        let Some(position) = loaded.header_position(column) else {
            continue;
        };
        if stale.iter().any(|c| reads(rule, c)) {
            table = reread(filled);
            stale.clear();
        }
        let Ok(labels) = crate::rule_check::labels(&table, column, rule) else {
            continue;
        };
        let mut report = FillColumn {
            column: column.clone(),
            formula: rule.clone(),
            filled: 0,
            breaks: 0,
            breaks_rows: Vec::new(),
            replaced: 0,
            ambiguous: 0,
            skipped: None,
        };
        // A number label is written as the column writes it: `TRUE` for
        // 1 in a column of TRUE and FALSE.
        let c = loaded.table.names.iter().position(|n| n == column);
        let spelled = |label: &str| -> String {
            let (Some(c), Ok(v)) = (c, label.parse::<f64>()) else {
                return label.to_string();
            };
            (0..loaded.table.n_rows().min(loaded.rows.len()))
                .find(|&r| loaded.table.columns[c][r] == v)
                .and_then(|r| loaded.rows.get(r).and_then(|row| row.get(position)))
                .map(|cell| cell.trim().to_string())
                // `TRUE` for 1, and `0.0` for 0 where the column writes
                // it so.
                .filter(|cell| !cell.is_empty())
                .unwrap_or_else(|| label.to_string())
        };
        let mut seen: std::collections::HashMap<String, String> = Default::default();
        let mut written = |label: String| -> String {
            if let Some(w) = seen.get(&label) {
                return w.clone();
            }
            let w = spelled(&label);
            seen.insert(label, w.clone());
            w
        };
        let mut flags = vec![String::new(); filled.rows.len()];
        for (r, (said, follows)) in labels.into_iter().enumerate() {
            if r >= filled.rows.len() || filled.rows_left_as_they_are.contains(&(r + 1)) {
                continue;
            }
            let empty = filled.rows[r]
                .get(position)
                .is_none_or(|c| crate::cells::is_missing(c));
            match (said, follows) {
                (Some(label), None) if empty => {
                    set(&mut filled.rows[r], position, written(label));
                    report.filled += 1;
                    flags[r] = "filled".into();
                }
                (_, Some(false)) => {
                    report.breaks += 1;
                    if report.breaks_rows.len() < MAX_ROWS {
                        report.breaks_rows.push(r + 1);
                    }
                    flags[r] = "breaks".into();
                }
                (_, Some(true)) => flags[r] = "ok".into(),
                _ => {}
            }
        }
        if options.flag {
            let name = format!("{column}_regrex");
            match filled.header.iter().position(|h| *h == name) {
                // A formula solved for the column has its flags already:
                // one column of flags, the rule's where it says more.
                Some(at) => {
                    for (row, flag) in filled.rows.iter_mut().zip(flags) {
                        let old = row.get(at).map_or("", String::as_str);
                        if !flag.is_empty() && matches!(old, "" | "ok") {
                            set(row, at, flag);
                        }
                    }
                }
                None => {
                    filled.header.push(name);
                    for (row, flag) in filled.rows.iter_mut().zip(flags) {
                        row.push(flag);
                    }
                }
            }
        }
        if report.filled > 0 {
            stale.push(column.clone());
        }
        filled.columns.push(report);
    }
}

/// The lines of the file that the table leaves out, which the filled file
/// doesn't have either.
fn not_written(loaded: &Loaded) -> Vec<String> {
    let count = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };
    let mut out = Vec::new();
    if loaded.lines_above_header > 0 {
        out.push(count(
            loaded.lines_above_header,
            "line above the header",
            "lines above the header",
        ));
    }
    if loaded.header_rows_left_out > 0 {
        out.push(count(
            loaded.header_rows_left_out,
            "row that repeats the header",
            "rows that repeat the header",
        ));
    }
    if loaded.total_row_left_out {
        out.push("the totals row".to_string());
    }
    if loaded.lines_below_data > 0 {
        out.push(count(
            loaded.lines_below_data,
            "note below the data",
            "notes below the data",
        ));
    }
    out
}

fn set(row: &mut Vec<String>, position: usize, value: String) {
    if row.len() <= position {
        row.resize(position + 1, String::new());
    }
    row[position] = value;
}

/// The formula's value on row `r`, rounded as the column is written, or
/// `None` when an input is missing or no formula covers the row.
fn value(table: &Table, d: &DerivedColumn, r: usize) -> Option<f64> {
    formula_value(table, d, r).map(|v| round(table, d, v))
}

/// Whether the column holds exactly what its formula gives, with nothing
/// rounded away: `c = a * b` on whole products is not a column of whole
/// numbers, so `2.5 * 3` fills `7.5`, not `8` (#556).
fn unrounded(table: &Table, d: &DerivedColumn) -> bool {
    if d.rounding.is_some() || d.regime.is_some() || d.other.is_some() || d.steps {
        return false;
    }
    let y = &table.columns[d.target];
    let mut compared = 0;
    for (r, &stored) in y.iter().enumerate() {
        if !stored.is_finite() || d.exceptions.binary_search(&r).is_ok() {
            continue;
        }
        let Some(v) = formula_value(table, d, r) else {
            continue;
        };
        if (v - stored).abs() > 1e-9 * stored.abs().max(1.0) {
            return false;
        }
        compared += 1;
    }
    compared > 0
}

/// `v` with the column's decimals, and as many more (up to 6) as it
/// needs to be written exactly.
fn exact_text(table: &Table, d: &DerivedColumn, v: f64) -> String {
    let least = table.decimals[d.target].unwrap_or(0) as usize;
    (least..=least + 6)
        .find(|&k| {
            let scale = 10f64.powi(k as i32);
            ((v * scale).round() / scale - v).abs() <= 1e-9 * v.abs().max(1.0)
        })
        .map_or_else(|| text(table, d, v), |k| format!("{v:.k$}"))
}

/// The formula's value on row `r`, as it computes it, or `None` when an
/// input is missing or no formula covers the row.
/// The value `d` gives row `r`: from the piece of its regime, or the
/// formula of the part of the rows the row is in.
pub(crate) fn formula_value(table: &Table, d: &DerivedColumn, r: usize) -> Option<f64> {
    let row: Vec<f64> = table.columns.iter().map(|c| c[r]).collect();
    let formula = match &d.regime {
        Some(regime) => {
            let v = row[regime.column];
            &regime.pieces.iter().find(|p| p.value == v)?.formula
        }
        None => d
            .other_formulas()
            .find(|o| {
                o.split.as_ref().is_some_and(|s| {
                    let v = row[s.column];
                    match &s.condition {
                        Condition::AtMost(t) => v <= *t,
                        Condition::AtLeast(t) => v >= *t,
                        Condition::OneOf(values) => values.contains(&v),
                    }
                })
            })
            .map_or(&d.formula, |o| &o.formula),
    };
    let v = formula.eval_row(&row, &[]);
    v.is_finite().then_some(v)
}

/// Rounds `v` the way the column is written.
fn round(table: &Table, d: &DerivedColumn, v: f64) -> f64 {
    let decimals = d
        .rounding
        .as_ref()
        .map(|r| r.decimals)
        .or(table.decimals[d.target]);
    let Some(decimals) = decimals else {
        return v;
    };
    let scale = 10f64.powi(decimals as i32);
    // As in the scan, a product a hair below a whole number counts as it.
    let scaled = (v * scale * 1e6).round() / 1e6;
    let rule = d.rounding.as_ref().and_then(|r| r.rules.first().copied());
    match rule {
        Some(Rule::Floor) => scaled.floor() / scale,
        Some(Rule::Ceil) => scaled.ceil() / scale,
        Some(Rule::Truncate) => scaled.trunc() / scale,
        Some(Rule::Step(step)) => (v / step).round() * step,
        Some(Rule::Within(_)) => v,
        Some(Rule::Round) | None => (v * scale).round() / scale,
    }
}

/// `v` written with the column's decimals.
fn text(table: &Table, d: &DerivedColumn, v: f64) -> String {
    let decimals = d
        .rounding
        .as_ref()
        .map(|r| r.decimals)
        .or(table.decimals[d.target]);
    match decimals {
        Some(k) => format!("{v:.*}", k as usize),
        None => regrex_core::expr::format_number(v),
    }
}

/// How a column writes its numbers, seen in its cells: a currency or a
/// unit around them (`12,50 €`), a percent sign, a decimal comma and
/// thousands separators. A filled cell is written the same way.
#[derive(Debug, Default)]
struct Style {
    prefix: String,
    suffix: String,
    percent: bool,
    comma: bool,
    /// The mark that groups the thousands, when the column writes one.
    thousands: Option<char>,
}

impl Style {
    fn of(loaded: &Loaded, position: usize) -> Style {
        let cells: Vec<&str> = (0..loaded.rows.len())
            .map(|r| loaded.rows.cell(r, position).trim())
            .filter(|c| !crate::cells::is_missing(c))
            .collect();
        let Some(first) = cells.first() else {
            return Style::default();
        };
        let number = |c: char| c.is_ascii_digit();
        let (Some(start), Some(end)) = (first.find(number), first.rfind(number)) else {
            return Style::default();
        };
        let mut prefix = first[..start].to_string();
        if prefix.ends_with(['-', '+', '−']) {
            prefix.pop();
        }
        let suffix = first[end + 1..].to_string();
        let percent = suffix.trim() == "%";
        let comma = loaded
            .rows
            .iter()
            .any(|r| r.iter().any(crate::clearly_decimal_comma));
        // The mark between groups of three digits: `,` (1,234.50), `.`
        // (1.234,50), a space (1 234,50) or an apostrophe (1'234.50).
        let point = if comma { ',' } else { '.' };
        let marks = [
            ',', '.', ' ', '\u{a0}', '\u{202f}', '\u{2009}', '\'', '\u{2019}',
        ];
        let thousands = cells.iter().find_map(|c| {
            let chars: Vec<char> = c.chars().collect();
            chars.iter().enumerate().find_map(|(i, &m)| {
                let grouped = marks.contains(&m)
                    && m != point
                    && i > 0
                    && chars[i - 1].is_ascii_digit()
                    && chars.len() >= i + 4
                    && chars[i + 1..i + 4].iter().all(char::is_ascii_digit)
                    && chars.get(i + 4).is_none_or(|n| !n.is_ascii_digit());
                grouped.then_some(m)
            })
        });
        Style {
            prefix,
            suffix,
            percent,
            comma,
            thousands,
        }
    }

    /// `number`, a plain number as Rust writes it, written this way.
    fn write(&self, number: String) -> String {
        let mut number = number;
        if self.percent {
            if let Ok(v) = number.parse::<f64>() {
                let decimals = number
                    .split('.')
                    .nth(1)
                    .map_or(0, str::len)
                    .saturating_sub(2);
                number = format!("{:.*}", decimals, v * 100.0);
            }
        }
        if self.prefix.is_empty()
            && self.suffix.is_empty()
            && !self.comma
            && self.thousands.is_none()
        {
            return number;
        }
        let (sign, rest) = match number.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", number.as_str()),
        };
        let (whole, fraction) = match rest.split_once('.') {
            Some((w, f)) => (w, Some(f)),
            None => (rest, None),
        };
        let mut whole = whole.to_string();
        if let (Some(group), false) = (self.thousands, whole.contains('e')) {
            let digits: Vec<char> = whole.chars().collect();
            whole = String::new();
            for (i, ch) in digits.iter().enumerate() {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    whole.push(group);
                }
                whole.push(*ch);
            }
        }
        let point = if self.comma { ',' } else { '.' };
        let mut out = format!("{sign}{}{whole}", self.prefix);
        if let Some(f) = fraction {
            out.push(point);
            out.push_str(f);
        }
        out.push_str(&self.suffix);
        out
    }
}

impl Filled {
    /// The file as CSV.
    pub fn to_csv(&self) -> Result<String, String> {
        self.to_csv_with(b',')
    }

    /// The file as CSV with this delimiter (`;` for a file with decimal
    /// commas, as spreadsheets in those languages expect).
    pub fn to_csv_with(&self, delimiter: u8) -> Result<String, String> {
        let mut w = csv::WriterBuilder::new()
            .delimiter(delimiter)
            // A row with more cells than names is written as read.
            .flexible(true)
            .from_writer(Vec::new());
        w.write_record(&self.header).map_err(|e| e.to_string())?;
        for row in &self.rows {
            w.write_record(row).map_err(|e| e.to_string())?;
        }
        let bytes = w.into_inner().map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    }

    /// One line per column: what was filled and what breaks.
    pub fn summary(&self) -> String {
        let mut s = String::new();
        if !self.not_written.is_empty() {
            s.push_str(&format!(
                "Not written, as they are no rows of the table: {}\n",
                self.not_written.join(", ")
            ));
        }
        if let Some(first) = self.rows_left_as_they_are.first() {
            let n = self.rows_left_as_they_are.len();
            let rows = if n == 1 {
                format!("row {first}")
            } else {
                format!("{n} rows (row {first} first)")
            };
            s.push_str(&format!(
                "Left as it is, with more cells than column names (a comma inside a value needs quotes): {rows}\n"
            ));
        }
        for c in &self.columns {
            let line = match &c.skipped {
                Some(why) => format!("{}: left as it is, {why}", c.column),
                None => {
                    let mut parts = vec![format!("{} filled", c.filled)];
                    if c.breaks > 0 {
                        let rows: Vec<String> =
                            c.breaks_rows.iter().map(|r| r.to_string()).collect();
                        let more = if c.breaks > c.breaks_rows.len() {
                            ", …"
                        } else {
                            ""
                        };
                        let (count, label) = if c.breaks == 1 {
                            ("1 cell breaks".to_string(), "row")
                        } else {
                            (format!("{} cells break", c.breaks), "rows")
                        };
                        let what = if c.formula.contains(" when ") {
                            "rule"
                        } else {
                            "formula"
                        };
                        parts.push(format!(
                            "{count} the {what} (data {label} {}{more})",
                            rows.join(", ")
                        ));
                    }
                    if c.replaced > 0 {
                        parts.push(format!("{} replaced", c.replaced));
                    }
                    if c.ambiguous > 0 {
                        parts.push(format!(
                            "{} not replaced (the wrong cell of the row cannot be told)",
                            c.ambiguous
                        ));
                    }
                    format!("{} = {}: {}", c.column, c.formula, parts.join(", "))
                }
            };
            s.push_str(&line);
            s.push('\n');
        }
        if self.columns.is_empty() {
            s.push_str("No formulas found: nothing to fill.\n");
        }
        s
    }
}

/// One cell that [`fill`] changed.
#[derive(Debug, Clone, Serialize)]
pub struct CellChange {
    /// Row, counted from 1 after the header.
    pub row: usize,
    /// The column.
    pub column: String,
    /// `filled` (the cell was empty) or `replaced` (it broke the formula).
    pub status: &'static str,
    /// The value before, when the cell was not empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The value now, written the way the column writes its values.
    pub after: String,
}

impl Filled {
    /// The cells of the file's own columns that differ from `loaded`, row
    /// by row.
    pub fn changes(&self, loaded: &Loaded) -> Vec<CellChange> {
        let mut out = Vec::new();
        for (r, (before, after)) in loaded.rows.iter().zip(&self.rows).enumerate() {
            for (c, name) in loaded.header.iter().enumerate() {
                let old = before.get(c).unwrap_or("");
                let new = after.get(c).map_or("", String::as_str);
                if old != new {
                    let empty = crate::cells::is_missing(old);
                    out.push(CellChange {
                        row: r + 1,
                        column: name.clone(),
                        status: if empty { "filled" } else { "replaced" },
                        before: (!old.trim().is_empty()).then(|| old.to_string()),
                        after: new.to_string(),
                    });
                }
            }
        }
        out
    }

    /// The JSON summary for programs and AI agents: `columns` (what was
    /// done to each derived column), `changes` (the first `max_changes`
    /// cells changed, see [`Filled::changes`]) and `changes_total`, and
    /// `not_written` when lines of the file are no rows of the table, and
    /// `rows_left_as_they_are` for rows with more cells than names.
    pub fn to_json_value(&self, loaded: &Loaded, max_changes: usize) -> serde_json::Value {
        let changes = self.changes(loaded);
        let mut value = serde_json::json!({
            "columns": self.columns,
            "changes_total": changes.len(),
            "changes": changes.iter().take(max_changes).collect::<Vec<_>>(),
        });
        if !self.not_written.is_empty() {
            value["not_written"] = serde_json::json!(self.not_written);
        }
        if !self.rows_left_as_they_are.is_empty() {
            value["rows_left_as_they_are"] = serde_json::json!(self.rows_left_as_they_are);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(file: &str) -> Style {
        let loaded = crate::load_bytes("t.csv", file.as_bytes(), None).unwrap();
        Style::of(&loaded, 1)
    }

    #[test]
    fn a_filled_cell_is_written_like_the_others_of_its_column() {
        let s = style("a;b\n1;11.039,41\n2;\n3;9.753,24\n4;0,50\n");
        assert_eq!(s.write("6475.15".into()), "6.475,15");
        assert_eq!(s.write("-12.5".into()), "-12,5");
        let s = style("a,b\n1,21%\n2,\n3,10%\n4,4%\n");
        assert_eq!(s.write("0.21".into()), "21%");
        assert_eq!(s.write("0.125".into()), "12.5%");
        let s = style("a,b\n1,12.50 €\n2,\n3,3.10 €\n4,1.00 €\n");
        assert_eq!(s.write("7.25".into()), "7.25 €");
        let s = style("a,b\n1,\"$1,200.00\"\n2,\n3,$3.10\n4,$15.00\n");
        assert_eq!(s.write("2500.5".into()), "$2,500.5");
        let s = style("a,b\n1,1.5\n2,\n3,2\n4,7\n");
        assert_eq!(s.write("1234.5".into()), "1234.5");
        // Thousands grouped by a space or an apostrophe (#531).
        let s = style("a;b\n1;9 636,44\n2;\n3;12,50\n4;1 000,00\n");
        assert_eq!(s.write("6666.72".into()), "6 666,72");
        let s = style("a,b\n1,9'636.44\n2,\n3,12.50\n");
        assert_eq!(s.write("6666.72".into()), "6'666.72");
    }
}
