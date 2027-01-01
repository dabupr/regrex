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
use regrex_core::{DerivedColumn, Table};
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
            format!(
                "the formula is only {}: {}",
                a.level.as_str(),
                a.caveats.join("; ")
            )
        })
    }
}

/// Whether row `r` holds a value that breaks `d`.
fn breaks_at(table: &Table, d: &DerivedColumn, r: usize) -> bool {
    table.columns[d.target][r].is_finite()
        && d.exceptions.binary_search(&r).is_ok()
        && !d.in_other_formula(r)
}

/// Rows listed in `breaks_rows`.
const MAX_ROWS: usize = 20;

/// Fills the empty cells of each column of `derived` in `loaded` from its
/// formula, and finds the cells that break it.
pub fn fill(loaded: &Loaded, derived: &[DerivedColumn], options: FillOptions) -> Filled {
    let table = &loaded.table;
    let mut header = loaded.header.clone();
    let mut rows = loaded.rows.to_vecs();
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
            for r in 0..table.n_rows().min(rows.len()) {
                let stored = table.columns[d.target][r];
                let breaks = breaks_at(table, d, r);
                let Some(value) = value(table, d, r) else {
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
                    set(&mut rows[r], position, text(table, d, value));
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
                        set(&mut rows[r], position, text(table, d, value));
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
    Filled {
        header,
        rows,
        columns,
        not_written: not_written(loaded),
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
    v.is_finite().then(|| round(table, d, v))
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

impl Filled {
    /// The file as CSV.
    pub fn to_csv(&self) -> Result<String, String> {
        let mut w = csv::Writer::from_writer(Vec::new());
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
                        parts.push(format!(
                            "{count} the formula (data {label} {}{more})",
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
    /// `not_written` when lines of the file are no rows of the table.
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
        value
    }
}
