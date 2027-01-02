//! Checks the formulas of a saved report again, on a new file.
//!
//! A scan finds the rules of a table once. When next month's export
//! arrives, the question is whether its rows still follow them, and which
//! rows break them: the saved report (`regrex scan --json` or `--agent`) is
//! the memory, and each of its formulas is checked as it was written, with
//! no search and no constant fitted again.

use std::fmt::Write as _;

use regrex_core::{check_formula, parse::parse_template, DerivedColumn, ScanConfig};
use serde::Serialize;
use serde_json::Value;

use crate::report::{DerivedJson, SCHEMA_VERSION};
use crate::Loaded;

/// A formula that lost more than this share of its rows is `worse`.
const WORSE_DROP: f64 = 0.02;
/// A formula that holds on less than this share of the rows is `broken`.
const BROKEN_SHARE: f64 = 0.5;

/// The formulas of a saved report checked on a file.
#[derive(Debug, Clone, Serialize)]
pub struct RecheckReport {
    /// Version of this format, see [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The file checked.
    pub file: String,
    /// The saved report the formulas come from.
    pub report: String,
    /// The file the saved report was made from.
    pub report_file: Option<String>,
    /// Data rows of the file checked.
    pub rows: usize,
    /// The relative tolerance of the saved report, used again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// One entry per formula of the saved report, in its order.
    pub checks: Vec<RecheckJson>,
}

/// One formula of a saved report, checked again.
#[derive(Debug, Clone, Serialize)]
pub struct RecheckJson {
    /// The column the formula computes.
    pub column: String,
    /// The formula, as saved.
    pub formula: String,
    /// `holds` (on at least as many rows as before, give or take 2 % of
    /// them), `worse` (on fewer), `broken` (on less than half the rows),
    /// `missing_columns` (the file lacks a column it uses) or
    /// `not_checkable` (a kind of formula that cannot be checked from its
    /// text: one per regime, between consecutive rows, or approximate).
    pub status: &'static str,
    /// Why it could not be checked, for `missing_columns` and
    /// `not_checkable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Share of rows it matched in the saved report.
    pub match_ratio_before: Option<f64>,
    /// Share of rows it matches now.
    pub match_ratio: Option<f64>,
    /// The check on the new file, with its exceptions and their diagnosis,
    /// as a derived column of a scan report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<DerivedJson>,
    /// Data rows (1 = first row after the header) with an input outside
    /// the range the formula was found on (`checked_range` of the saved
    /// report): there it is an extrapolation, whether it holds or not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_range: Vec<usize>,
    /// For a rule of a flag or a category (`grade = A when total >= 90;
    /// …`), its check on the new file, with the rows that break it
    /// (#621).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<crate::report::RuleJson>,
}

/// A formula read from a saved report.
struct Saved {
    column: String,
    formula: String,
    rounding: Option<String>,
    match_ratio: Option<f64>,
    unsupported: Option<&'static str>,
    /// A formula per regime as the rule it is: `3 when class = Third; 1
    /// when class = First; …`.
    as_rule: Option<String>,
    /// The `checked_range` of each input: column, smallest and largest value.
    range: Vec<(String, f64, f64)>,
}

fn saved_formulas(report: &Value) -> Result<Vec<Saved>, String> {
    let items = report
        .get("derived")
        .or_else(|| report.get("found"))
        .and_then(Value::as_array)
        .ok_or("not a Regrex report: it has no \"derived\" (regrex scan --json) or \"found\" (regrex scan --agent) list")?;
    let mut out = Vec::new();
    for item in items {
        let text = |k: &str| item.get(k).and_then(Value::as_str).map(str::to_owned);
        let (Some(column), Some(formula)) = (text("column"), text("formula")) else {
            return Err("a formula of the report has no \"column\" or \"formula\"".into());
        };
        let count = |k: &str| item.get(k).and_then(Value::as_f64);
        let match_ratio = item.get("match_ratio").and_then(Value::as_f64).or_else(|| {
            match (count("matched_rows"), count("checked_rows")) {
                (Some(m), Some(c)) if c > 0.0 => Some(m / c),
                _ => None,
            }
        });
        // The agent format keeps only the text, `by segment: staff: 0; …`,
        // which reads as the rule too (#660).
        let as_rule = item
            .get("regime")
            .and_then(regime_rule)
            .or_else(|| crate::rule_check::is_rule(&formula).then(|| formula.clone()));
        let unsupported = if as_rule.is_some() {
            None
        } else if item.get("regime").is_some_and(|v| !v.is_null()) {
            Some("a formula per regime is not checked again from its text")
        } else if item.get("between_rows").and_then(Value::as_bool) == Some(true) {
            Some("a formula between consecutive rows is not checked again from its text")
        } else if item.get("within").is_some_and(|v| !v.is_null())
            && item.get("rounding").is_none_or(Value::is_null)
        {
            Some("an approximate relation (within a margin) is not checked again from its text")
        } else {
            None
        };
        let range = item
            .get("checked_range")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let name = r.get("column")?.as_str()?;
                let bound = |k: &str| r.get(k).and_then(Value::as_f64);
                Some((name.to_owned(), bound("min")?, bound("max")?))
            })
            .filter(|(name, _, _)| *name != column)
            .collect();
        out.push(Saved {
            column,
            formula,
            rounding: text("rounding"),
            match_ratio,
            unsupported,
            as_rule,
            range,
        });
    }
    Ok(out)
}

/// Checks the saved `rule` of `column` on `table` into `check`: its
/// status against the share it held on before, or why it cannot be
/// checked.
fn rule_status(
    table: &regrex_core::Table,
    column: &str,
    rule: &str,
    check: &mut RecheckJson,
    missing: &dyn Fn(String) -> String,
) {
    match crate::rule_check::recheck_rule(table, column, rule) {
        Ok(r) => {
            let ratio = r.matched_rows as f64 / r.checked_rows.max(1) as f64;
            check.status = if ratio < BROKEN_SHARE {
                "broken"
            } else if check
                .match_ratio_before
                .is_some_and(|b| ratio < b - WORSE_DROP)
            {
                "worse"
            } else {
                "holds"
            };
            check.match_ratio = Some(ratio);
            check.rule = Some(r);
        }
        Err(e) => {
            check.status = "missing_columns";
            check.reason = Some(missing(e));
        }
    }
}

/// The saved formulas per regime of `report` as rules, `(column, rule)`:
/// what `fill --report` fills them from.
pub(crate) fn saved_regime_rules(report: &Value) -> Vec<(String, String)> {
    saved_formulas(report)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| Some((s.column, s.as_rule?)))
        .collect()
}

/// A saved regime (`by class: Third: 3; …`, one formula per value of a
/// column) as the rule it is: `3 when class = Third; 1 when class = First;
/// …`, checked as rules are. `None` for constants fitted per run of rows,
/// which a new file does not have.
fn regime_rule(regime: &Value) -> Option<String> {
    let column = regime.get("column")?.as_str()?;
    let pieces = regime.get("pieces")?.as_array()?;
    let mut branches = Vec::new();
    for p in pieces {
        if p.get("per_run").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let formula = p.get("formula")?.as_str()?;
        let value = match p.get("value")? {
            Value::String(v) if v.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c)) => {
                v.clone()
            }
            Value::String(v) if !v.contains('\'') => format!("'{v}'"),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        if formula.contains([';', ',']) || formula.contains(" when ") {
            return None;
        }
        branches.push(format!("{formula} when {column} = {value}"));
    }
    (!branches.is_empty()).then(|| branches.join("; "))
}

/// Checks every formula of the saved `report` (named `report_name`) on the
/// `loaded` file (named `source`).
///
/// # Errors
///
/// Returns a message when `report` is not a Regrex scan or agent report.
pub fn recheck(
    source: &str,
    loaded: &Loaded,
    report: &Value,
    report_name: &str,
) -> Result<RecheckReport, String> {
    let saved = saved_formulas(report)?;
    let tolerance = report.get("tolerance").and_then(Value::as_f64);
    let mut config = ScanConfig::default();
    if let Some(t) = tolerance {
        config.rel_tolerance = t;
    }
    let table = &loaded.table;
    let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
    // Columns this file has and the saved one did not, when as many saved
    // ones are gone: a renamed column (`vat` became `tax`).
    let before: Vec<&str> = report
        .get("columns")
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .filter_map(|c| c.as_str().or_else(|| c.get("name").and_then(Value::as_str)))
                .collect()
        })
        .unwrap_or_default();
    let mut new_columns: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !before.is_empty() && !before.contains(n))
        .collect();
    // Only as many new columns as saved ones gone looks like a rename;
    // another table altogether (more or fewer columns) does not.
    let gone = before.iter().filter(|b| !names.contains(b)).count();
    if new_columns.len() != gone {
        new_columns.clear();
    }
    let missing = |what: String| -> String {
        if new_columns.is_empty() {
            what
        } else {
            format!(
                "{what}; columns new in this file: {}",
                new_columns.join(", ")
            )
        }
    };
    let mut checks = Vec::new();
    for s in saved {
        let mut check = RecheckJson {
            column: s.column.clone(),
            formula: s.formula.clone(),
            status: "not_checkable",
            reason: None,
            match_ratio_before: s.match_ratio,
            match_ratio: None,
            result: None,
            outside_range: Vec::new(),
            rule: None,
        };
        if let Some(why) = s.unsupported {
            check.reason = Some(why.into());
            checks.push(check);
            continue;
        }
        if let Some(rule) = &s.as_rule {
            rule_status(table, &s.column, rule, &mut check, &missing);
            checks.push(check);
            continue;
        }
        let Some(target) = column_ignoring_case(&names, &s.column) else {
            check.status = "missing_columns";
            check.reason = Some(missing(format!("no numeric column {:?}", s.column)));
            checks.push(check);
            continue;
        };
        // A rounding rule is written after the formula: `0.21 * net,
        // truncated to 2 decimals`.
        let plain = match &s.rounding {
            Some(r) => s
                .formula
                .strip_suffix(r.as_str())
                .and_then(|f| f.trim_end().strip_suffix(','))
                .unwrap_or(&s.formula)
                .trim(),
            None => s.formula.trim(),
        };
        // A column written in another case in this file (`vat` saved,
        // `VAT` now) is that column.
        // Names with spaces or brackets (`qty (pcs)`) read as one.
        let written = plain;
        let (plain, with) = crate::shown::with_placeholders(plain, &names);
        let shown: Vec<&str> = with.iter().map(String::as_str).collect();
        let plain = plain.as_str();
        let aliases: Vec<(String, usize)> = match parse_template(plain, &shown) {
            Ok((_, unknown)) => unknown
                .iter()
                .filter_map(|u| column_ignoring_case(&names, u).map(|c| (u.clone(), c)))
                .collect(),
            Err(_) => Vec::new(),
        };
        let mut extended = shown.clone();
        extended.extend(aliases.iter().map(|(a, _)| a.as_str()));
        let map: Vec<usize> = (0..names.len())
            .chain(aliases.iter().map(|&(_, c)| c))
            .collect();
        let expr = match parse_template(plain, &extended) {
            Ok((expr, unknown)) if unknown.is_empty() => {
                crate::own_formula::remap_vars(&expr, &map)
            }
            Ok((_, unknown)) => {
                check.status = "missing_columns";
                check.reason = Some(missing(format!("no numeric column {}", quoted(&unknown))));
                checks.push(check);
                continue;
            }
            Err(e) => {
                check.reason = Some(format!("cannot read the formula: {e}"));
                checks.push(check);
                continue;
            }
        };
        let mut found = check_formula(table, target, &expr, &config);
        found.formula_text = written.to_string();
        apply_rounding(table, &mut found);
        let ratio = if found.checked == 0 {
            0.0
        } else {
            found.matched as f64 / found.checked as f64
        };
        check.status = if ratio < BROKEN_SHARE {
            "broken"
        } else if s
            .match_ratio
            .is_some_and(|before| ratio < before - WORSE_DROP)
        {
            "worse"
        } else {
            "holds"
        };
        check.match_ratio = Some(ratio);
        check.outside_range = outside_range(table, &s.range);
        check.result = Some(DerivedJson::new(table, &found));
        checks.push(check);
    }
    // The rules of flags and categories (#621).
    for item in report
        .get("rules")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let text = |k: &str| item.get(k).and_then(Value::as_str);
        let (Some(column), Some(rule)) = (text("column"), text("rule")) else {
            continue;
        };
        let count = |k: &str| item.get(k).and_then(Value::as_f64);
        let before = match (count("matched_rows"), count("checked_rows")) {
            (Some(m), Some(c)) if c > 0.0 => Some(m / c),
            _ => None,
        };
        let mut check = RecheckJson {
            column: column.to_string(),
            formula: rule.to_string(),
            status: "missing_columns",
            reason: None,
            match_ratio_before: before,
            match_ratio: None,
            result: None,
            outside_range: Vec::new(),
            rule: None,
        };
        rule_status(table, column, rule, &mut check, &missing);
        checks.push(check);
    }
    Ok(RecheckReport {
        schema_version: SCHEMA_VERSION,
        file: source.to_string(),
        report: report_name.to_string(),
        report_file: report
            .get("file")
            .and_then(Value::as_str)
            .map(str::to_owned),
        rows: table.n_rows(),
        tolerance,
        checks,
    })
}

/// The formulas of a saved report that still hold on `loaded`, checked
/// again on it as by `recheck`, for `regrex fill --report`. Formulas
/// per regime, between rows or within a margin, and broken ones, are left
/// out; a second formula for some rows is not in a report's text, so only
/// the main one is used.
///
/// # Errors
///
/// Returns a message when `report` is not a Regrex scan or agent report.
pub fn saved_derived(loaded: &Loaded, report: &Value) -> Result<Vec<DerivedColumn>, String> {
    let mut config = ScanConfig::default();
    if let Some(t) = report.get("tolerance").and_then(Value::as_f64) {
        config.rel_tolerance = t;
    }
    let table = &loaded.table;
    let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let saved = saved_formulas(report)?;
    // A regime fills as the rule it is (see `saved_regime_rules`).
    let any_saved = saved.iter().any(|s| s.as_rule.is_none());
    for s in saved {
        if s.unsupported.is_some() || s.as_rule.is_some() {
            continue;
        }
        let Some(target) = table.names.iter().position(|n| *n == s.column) else {
            continue;
        };
        let plain = match &s.rounding {
            Some(r) => s
                .formula
                .strip_suffix(r.as_str())
                .and_then(|f| f.trim_end().strip_suffix(','))
                .unwrap_or(&s.formula)
                .trim(),
            None => s.formula.trim(),
        };
        let written = plain;
        let (plain, with) = crate::shown::with_placeholders(plain, &names);
        let shown: Vec<&str> = with.iter().map(String::as_str).collect();
        let Ok((expr, unknown)) = parse_template(&plain, &shown) else {
            continue;
        };
        if !unknown.is_empty() {
            continue;
        }
        let mut found = check_formula(table, target, &expr, &config);
        found.formula_text = written.to_string();
        apply_rounding(table, &mut found);
        if found.checked > 0 && found.matched as f64 >= BROKEN_SHARE * found.checked as f64 {
            out.push(found);
        }
    }
    // Filling nothing because the report is of another file, or none of
    // its formulas holds here, would pass for a file with nothing to fill.
    if any_saved && out.is_empty() {
        return Err(
            "none of the formulas of the report holds on this file, so none can \
                    fill it; `regrex check --report` (MCP check_report) tells why for each"
                .into(),
        );
    }
    Ok(out)
}

/// Like the scan: a column written by a rule of its own (truncated, in
/// steps) keeps as exceptions only the rows that break the rule.
fn apply_rounding(table: &regrex_core::Table, found: &mut DerivedColumn) {
    let rows = checked_rows(table, found);
    if let Some((rule, rule_rows)) = regrex_core::rounding::find(table, found, &rows) {
        if rule_rows.len() > found.matched {
            let set: std::collections::HashSet<usize> = rule_rows.iter().copied().collect();
            found.exceptions = rows.iter().copied().filter(|r| !set.contains(r)).collect();
            found.matched = rule_rows.len();
            found.formula_text = format!("{}, {}", found.formula_text, rule.text);
            found.rounding = Some(rule);
        }
    }
}

/// Rows (from 1) where a column of `range` falls outside its bounds.
fn outside_range(table: &regrex_core::Table, range: &[(String, f64, f64)]) -> Vec<usize> {
    let bounds: Vec<(usize, f64, f64)> = range
        .iter()
        .filter_map(|(name, lo, hi)| Some((table.names.iter().position(|n| n == name)?, *lo, *hi)))
        .collect();
    (0..table.n_rows())
        .filter(|&r| {
            bounds.iter().any(|&(c, lo, hi)| {
                let v = table.columns[c][r];
                v.is_finite() && (v < lo || v > hi)
            })
        })
        .map(|r| r + 1)
        .collect()
}

/// The rows `found` was checked on: no missing value in its column or in
/// the columns its formula uses.
fn checked_rows(table: &regrex_core::Table, found: &DerivedColumn) -> Vec<usize> {
    let mut used = found.inputs.clone();
    used.push(found.target);
    (0..table.n_rows())
        .filter(|&r| used.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect()
}

fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!("{n:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl RecheckReport {
    /// Pretty-printed JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report is serializable")
    }

    /// Plain text for terminals.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "{}: {} rows, formulas of {}\n",
            self.file, self.rows, self.report
        );
        // 4997 of 5000 rows is 99.9%, not 100%.
        let percent = |r: Option<f64>| {
            r.map_or("-".to_string(), |r| {
                if r < 1.0 && (100.0 * r).round() >= 100.0 {
                    format!("{:.1}%", (1000.0 * r).floor() / 10.0)
                } else {
                    format!("{:.0}%", 100.0 * r)
                }
            })
        };
        for c in &self.checks {
            let _ = write!(s, "  {:<15} {} = {}", c.status, c.column, c.formula);
            match (&c.reason, c.match_ratio) {
                (Some(reason), _) => {
                    let _ = writeln!(s, "   ({reason})");
                }
                (None, Some(_)) => {
                    let _ = writeln!(
                        s,
                        "   {} of rows (was {})",
                        percent(c.match_ratio),
                        percent(c.match_ratio_before)
                    );
                }
                _ => s.push('\n'),
            }
            if let Some(r) = &c.result {
                // A surcharge new in this file (#665).
                if let Some(line) = r.off_by_text() {
                    let _ = writeln!(s, "      {line}");
                }
                for e in r.exceptions.iter().take(3) {
                    let why = e
                        .diagnosis
                        .as_ref()
                        .map(|d| format!(" ({})", d.description))
                        .unwrap_or_default();
                    let _ = writeln!(
                        s,
                        "      row {}: {} instead of {}{why}",
                        e.row,
                        regrex_core::expr::format_number(e.actual),
                        regrex_core::expr::format_number(e.expected),
                    );
                }
                let more = r.exception_rows.len().saturating_sub(3);
                if more > 0 {
                    let _ = writeln!(s, "      and {more} more rows");
                }
            }
            if let Some(r) = c.rule.as_ref().filter(|r| r.wrong_count > 0) {
                let rows: Vec<String> = r.wrong_rows.iter().map(ToString::to_string).collect();
                let more = if r.wrong_count > r.wrong_rows.len() {
                    ", …"
                } else {
                    ""
                };
                let label = if r.wrong_count == 1 { "row" } else { "rows" };
                let _ = writeln!(s, "      breaks on {label} {}{more}", rows.join(", "));
            }
            if !c.outside_range.is_empty() {
                let n = c.outside_range.len();
                let _ = writeln!(
                    s,
                    "      {n} row{} outside the range it was found on, such as row {}",
                    if n == 1 { "" } else { "s" },
                    c.outside_range[0]
                );
            }
        }
        s
    }
}

/// The column named `name`, or the only one named so ignoring case.
fn column_ignoring_case(names: &[&str], name: &str) -> Option<usize> {
    names.iter().position(|n| *n == name).or_else(|| {
        let mut found = names
            .iter()
            .enumerate()
            .filter(|(_, n)| n.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_written_in_another_case_is_that_column() {
        let loaded =
            crate::load_bytes("t.csv", b"NET,Vat\n100,21\n200,42\n50,10.5\n10,2.1\n", None)
                .unwrap();
        let saved = serde_json::json!({
            "derived": [{ "column": "vat", "formula": "0.21 * net", "match_ratio": 1.0 }]
        });
        let r = recheck("t.csv", &loaded, &saved, "saved.json").unwrap();
        assert_eq!(r.checks[0].status, "holds", "{:?}", r.checks[0].reason);
    }

    #[test]
    fn saved_rules_are_checked_too() {
        // late = yes when delivered > due, broken on one row of four
        // (#621).
        let text = format!(
            "due,delivered,late\n{}",
            "3,5,yes\n4,2,no\n6,6,no\n8,9,yes\n".repeat(5) + "1,1,yes\n"
        );
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let saved = serde_json::json!({
            "derived": [],
            "rules": [{ "column": "late", "rule": "yes when delivered > due, else no",
                        "matched_rows": 20, "checked_rows": 20 }]
        });
        let r = recheck("t.csv", &loaded, &saved, "saved.json").unwrap();
        assert_eq!(r.checks.len(), 1);
        // 20 of 21 rows, down from all of them.
        assert_eq!(r.checks[0].status, "worse");
        assert_eq!(r.checks[0].rule.as_ref().unwrap().wrong_rows, [21]);
        let saved = serde_json::json!({
            "derived": [],
            "rules": [{ "column": "late_flag", "rule": "yes when delivered > due, else no" }]
        });
        let r = recheck("t.csv", &loaded, &saved, "saved.json").unwrap();
        assert_eq!(r.checks[0].status, "missing_columns");
    }

    #[test]
    fn a_saved_formula_per_regime_is_checked_and_fills() {
        // fee = by segment: staff: 0; retail: 0.1 * amount (#651), with a
        // broken row and a gap in the new file.
        let text = format!(
            "segment,amount,fee\n{}",
            "staff,120,0.0\nretail,45,4.5\nretail,200,20.0\nstaff,80,0.0\n".repeat(6)
                + "retail,10,9.0\nretail,30,\n"
        );
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let piece = |value: &str, formula: &str| serde_json::json!({ "value": value, "formula": formula, "per_run": false });
        let saved = serde_json::json!({
            "derived": [{
                "column": "fee", "formula": "by segment: staff: 0; retail: 0.1 * amount",
                "match_ratio": 1.0,
                "regime": { "column": "segment",
                            "pieces": [piece("staff", "0"), piece("retail", "0.1 * amount")] },
            }],
        });
        let r = recheck("t.csv", &loaded, &saved, "saved.json").unwrap();
        // 24 of 25 rows, down from all of them.
        assert_eq!(r.checks[0].status, "worse", "{:?}", r.checks[0].reason);
        assert_eq!(r.checks[0].rule.as_ref().unwrap().wrong_rows, [25]);
        let rules = crate::fill::rules_to_fill(
            &loaded,
            Some(&saved),
            regrex_core::confidence::Confidence::Likely,
        );
        let derived = saved_derived(&loaded, &saved).unwrap();
        let filled = crate::fill::fill_with_rules(
            &loaded,
            &derived,
            &rules,
            crate::fill::FillOptions {
                flag: false,
                overwrite: false,
                min_confidence: regrex_core::confidence::Confidence::Likely,
            },
        );
        assert_eq!(filled.rows[25][2], "3.0", "{:?}", filled.rows[25]);
        // The agent format has the text only (#660).
        let agent = serde_json::json!({
            "found": [{ "column": "fee", "formula": "by segment: staff: 0; retail: 0.1 * amount" }],
        });
        let r = recheck("t.csv", &loaded, &agent, "saved.json").unwrap();
        assert_eq!(r.checks[0].rule.as_ref().unwrap().wrong_rows, [25]);
    }
}
