//! Human-readable and JSON reports.
//!
//! The JSON output is versioned with `schema_version` and is meant to be
//! stable: fields may be added, but existing ones keep their meaning.

use crate::Loaded;
use regrex_core::expr::{format_number, BinaryOp, Expr, UnaryOp};
use regrex_core::{
    diagnose_exception, find_copies, inputs_tried_all, Candidate, DerivedColumn, NearMiss,
    Rejection, ScanConfig, Table,
};
use serde::Serialize;
use std::fmt::Write;

/// Version of the JSON output format.
pub const SCHEMA_VERSION: u32 = 1;

/// Result of scanning a file, see [`regrex_core::scan()`].
#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    /// Version of this format, see [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The file that was scanned.
    pub file: String,
    /// Number of data rows.
    pub rows: usize,
    /// Numeric columns.
    pub columns: Vec<String>,
    /// Text columns left out (free text, about one value per row).
    pub skipped_columns: Vec<String>,
    /// Lines above the header of a CSV file that were left out (a title,
    /// a date, blank lines); absent when there were none.
    #[serde(skip_serializing_if = "is_zero")]
    pub lines_above_header: usize,
    /// Whether the last row of the file was left out because it holds the
    /// totals of the rows above (`Total,,26,5605.90`); absent when not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub total_row_left_out: bool,
    /// Rows that repeat the header (files joined one after another) and
    /// were left out; absent when none.
    #[serde(skip_serializing_if = "is_zero")]
    pub header_rows_left_out: usize,
    /// Notes below the data (`Source: ...`) that were left out; absent
    /// when none.
    #[serde(skip_serializing_if = "is_zero")]
    pub lines_below_data: usize,
    /// Rows (counted from 1) with more cells than the header has names,
    /// most often a comma inside a value that is not quoted; the extra
    /// cells are left out. Absent when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows_with_extra_cells: Vec<usize>,
    /// Whether the header takes two lines, joined in the column names
    /// (`Sales` over `Q1` is `Sales Q1`); absent when not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub second_header_line: bool,
    /// Columns left out on request (`--ignore`, `ignore`); absent when
    /// none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ignored_columns: Vec<String>,
    /// The sheet read in place of the first one, which has fewer than two
    /// numeric columns;
    /// absent when the first sheet, or the one asked for, was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_read: Option<String>,
    /// The sheet or table read, when the file has two or more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    /// Columns of a workbook with formulas but no saved values (a file
    /// written by a script), and their formulas; absent when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formulas_without_values: Vec<crate::report::SheetFormula>,
    /// The sheets of a workbook, or the tables of a database, when it has
    /// more than one: the others can be read with `sheet`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<String>,
    /// Text columns read as categories: they tell rows apart but are not
    /// computed with.
    pub category_columns: Vec<String>,
    /// How the table is laid out and what each column is for.
    pub structure: StructureJson,
    /// Columns that were not plain numbers but were read as numbers
    /// (`true`/`false`, times, dates, numbers with a unit), and how.
    pub converted_columns: Vec<ConvertedJson>,
    /// Columns computed from others.
    pub derived: Vec<DerivedJson>,
    /// Columns that were searched without finding a formula, with the
    /// columns tried as their inputs.
    pub not_found: Vec<NotFoundJson>,
    /// Relations between text columns: concatenations and codes that match
    /// names one to one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text_relations: Vec<TextRelationJson>,
    /// Flags and categories set by a condition on other columns
    /// (`adult_male = 1 when who = man, else 0`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RuleJson>,
    /// Values written where a measurement is missing (`0`, `-999`), found
    /// as jumps away from the rows around them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub placeholders: Vec<PlaceholderJson>,
    /// For a quick scan (`--quick`), what was searched on a sample only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick: Option<QuickJson>,
    /// When a relative tolerance was given (`--tolerance`, for measured
    /// data), a row matches when the formula is within this share of its
    /// value (0.01 = 1 %), and not only within the column's rounding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// When a second file was given (`--with`), how its rows were matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<crate::JoinedJson>,
    /// Formulas the scan found but did not report, because they hold on too
    /// few rows or only within a group: where to look next. Most rows
    /// matched first.
    pub near_misses: Vec<NearMissJson>,
    /// For measurement columns with no formula, the best simple approximate
    /// relation, when it explains much of the column on held-out rows (see
    /// [`regrex_core::trends`]). Never a formula.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trends: Vec<TrendJson>,
    /// When the scan was limited to some columns, those it does not search
    /// for a formula, and why (a category, a yes/no column, a constant).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_searched: Vec<NotSearchedJson>,
    /// On a very wide table, the columns left out of the search because
    /// they follow none of the other columns (see
    /// [`regrex_core::unrelated_in_wide_table`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unrelated: Vec<String>,
    /// Columns with no formula that are a sum of other columns plus one of
    /// a few amounts (see [`regrex_core::offsets`]): a surcharge, a fee.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub offsets: Vec<OffsetJson>,
}

/// A column that is a sum of other columns plus one of a few amounts.
#[derive(Debug, Clone, Serialize)]
pub struct OffsetJson {
    /// The column.
    pub column: String,
    /// The columns summed.
    pub inputs: Vec<String>,
    /// The amounts, most rows first, with the rows of each.
    pub amounts: Vec<AmountJson>,
    /// Rows where the column is the sum plus one of the amounts.
    pub matched_rows: usize,
    /// Rows where the column and the inputs all have values.
    pub checked_rows: usize,
}

/// One amount of an [`OffsetJson`], or of [`DerivedJson::off_by`]: what
/// the file says minus what the formula gives.
#[derive(Debug, Clone, Serialize)]
pub struct AmountJson {
    /// The amount.
    pub amount: f64,
    /// Rows with it.
    pub rows: usize,
}

impl OffsetJson {
    /// The JSON of `o`, found in `table`.
    pub fn new(table: &Table, o: &regrex_core::offsets::Offset) -> Self {
        OffsetJson {
            column: table.names[o.target].clone(),
            inputs: o.inputs.iter().map(|&c| table.names[c].clone()).collect(),
            amounts: o
                .amounts
                .iter()
                .map(|&(amount, rows)| AmountJson { amount, rows })
                .collect(),
            matched_rows: o.matched,
            checked_rows: o.checked,
        }
    }

    /// `total = fare + tip + tolls + one of 3.3, 3.8 or 0.8   6377/6433 rows`.
    pub fn text(&self) -> String {
        let amounts: Vec<String> = self
            .amounts
            .iter()
            .map(|a| format_number(a.amount))
            .collect();
        let (last, rest) = amounts
            .split_last()
            .expect("an offset has two amounts or more");
        format!(
            "{} = {} + one of {} or {}   {}/{} rows",
            self.column,
            self.inputs.join(" + "),
            rest.join(", "),
            last,
            self.matched_rows,
            self.checked_rows
        )
    }
}

/// A column asked for that the scan does not search for a formula.
#[derive(Debug, Clone, Serialize)]
pub struct NotSearchedJson {
    /// The column.
    pub column: String,
    /// Why: `category`, `flag` or `constant`.
    pub reason: &'static str,
    /// The same in words, with where to look instead.
    pub note: String,
}

impl NotSearchedJson {
    /// Why the scan does not search column `c` of `table` for a formula, or
    /// `None` when it does.
    pub fn new(table: &Table, c: usize) -> Option<Self> {
        let name = &table.names[c];
        let mut values: Vec<f64> = table.columns[c]
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .collect();
        values.sort_by(f64::total_cmp);
        values.dedup();
        let (reason, note) = if table.is_category(c) {
            (
                "category",
                format!(
                    "{name} is text read as {} labels, so no formula computes it",
                    values.len()
                ),
            )
        } else if values.len() <= 1 {
            (
                "constant",
                format!("{name} has the same value on every row"),
            )
        } else if values.len() == 2 {
            (
                "flag",
                format!(
                    "{name} is a yes/no column (2 values), so it is not searched for a formula"
                ),
            )
        } else {
            return None;
        };
        Some(NotSearchedJson {
            column: name.clone(),
            reason,
            note,
        })
    }
}

/// An approximate trend of a column with no formula.
#[derive(Debug, Clone, Serialize)]
pub struct TrendJson {
    /// The column.
    pub column: String,
    /// The trend, such as `49.7 * flipper_length_mm - 5780`, with 3
    /// significant digits.
    pub formula: String,
    /// The columns it follows.
    pub inputs: Vec<String>,
    /// Share of the column's variation it explains on held-out rows (R²).
    pub r2_holdout: f64,
    /// Median absolute error on held-out rows, in the column's units.
    pub typical_error: f64,
    /// Rows it was fitted and judged on.
    pub rows: usize,
}

impl TrendJson {
    /// The trends of the columns of `table` that `derived` does not explain.
    pub fn all(table: &Table, derived: &[DerivedColumn]) -> Vec<TrendJson> {
        Self::with_profile(table, derived, &regrex_core::profile(table))
    }

    /// [`TrendJson::all`] with the profile of `table` already made.
    pub fn with_profile(
        table: &Table,
        derived: &[DerivedColumn],
        profile: &regrex_core::Profile,
    ) -> Vec<TrendJson> {
        regrex_core::trends::trends_with_profile(table, derived, profile)
            .iter()
            .map(|t| TrendJson {
                column: table.names[t.target].clone(),
                formula: t.formula(&table.names),
                inputs: t.inputs.iter().map(|&i| table.names[i].clone()).collect(),
                r2_holdout: (t.r2 * 1000.0).round() / 1000.0,
                typical_error: crate::report::significant(t.typical_error, 3),
                rows: t.rows,
            })
            .collect()
    }

    /// `body_mass_g ≈ 49.7 * flipper_length_mm - 5780   explains 76%,
    /// typical error ±390`.
    pub fn text(&self) -> String {
        format!(
            "{} ≈ {}   explains {:.0}%, typical error ±{}",
            self.column,
            self.formula,
            100.0 * self.r2_holdout,
            regrex_core::expr::format_number(self.typical_error)
        )
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// `v` rounded to `digits` significant digits.
pub(crate) fn significant(v: f64, digits: i32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let scale = 10f64.powi(digits - 1 - v.abs().log10().floor() as i32);
    (v * scale).round() / scale
}

/// Rows of a column holding a value written for a missing one (see
/// [`regrex_core::placeholders`]).
#[derive(Debug, Clone, Serialize)]
pub struct PlaceholderJson {
    /// The column.
    pub column: String,
    /// The placeholder, such as `0` or `-999`.
    pub value: f64,
    /// How many rows hold it where it stands for a missing value.
    pub count: usize,
    /// The first of them (1 = first row after the header).
    pub rows: Vec<usize>,
    /// For ordered data, the values on both sides of the first run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub between: Option<[f64; 2]>,
    /// Other columns empty on all these rows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also_missing: Vec<String>,
}

impl PlaceholderJson {
    /// The placeholders of every column of `table`.
    pub fn all(table: &Table) -> Vec<PlaceholderJson> {
        Self::with_profile(table, &regrex_core::profile(table))
    }

    /// [`PlaceholderJson::all`] with the profile of `table` already made.
    pub fn with_profile(table: &Table, profile: &regrex_core::Profile) -> Vec<PlaceholderJson> {
        regrex_core::placeholders::find(table, profile)
            .into_iter()
            .map(|p| PlaceholderJson {
                column: table.names[p.column].clone(),
                value: p.value,
                count: p.count,
                rows: p.rows.iter().map(|r| r + 1).collect(),
                between: p.between.map(|(a, b)| [a, b]),
                also_missing: p
                    .also_missing
                    .iter()
                    .map(|&c| table.names[c].clone())
                    .collect(),
            })
            .collect()
    }

    /// One line for people.
    pub fn text(&self) -> String {
        let shown: Vec<String> = self.rows.iter().take(8).map(|r| r.to_string()).collect();
        let more = if self.count > shown.len() {
            ", …"
        } else {
            ""
        };
        let mut s = format!(
            "{} = {} on {} row{} ({}{more}): looks like a placeholder for a missing value",
            self.column,
            format_number(self.value),
            self.count,
            if self.count == 1 { "" } else { "s" },
            shown.join(", ")
        );
        if let Some([a, b]) = self.between {
            let side = |v: f64| {
                if v.is_finite() {
                    format_number(v)
                } else {
                    "-".to_string()
                }
            };
            s += &format!(", between {} and {}", side(a), side(b));
        }
        if !self.also_missing.is_empty() {
            s += &format!("; {} empty on the same rows", self.also_missing.join(", "));
        }
        s
    }
}

/// How a quick scan was done (see [`regrex_core::progressive`]).
#[derive(Debug, Clone, Serialize)]
pub struct QuickJson {
    /// Rows of the sample every column was searched on.
    pub sample_rows: usize,
    /// With 95% confidence, a formula that matched every sampled row is
    /// broken by less than this share of all rows (3 / sample_rows).
    pub max_broken_share: f64,
    /// Columns without a formula on the sample, not searched on all rows.
    pub not_searched: Vec<String>,
    /// Formulas found on the sample that did not hold on all rows.
    pub dropped: Vec<String>,
}

impl QuickJson {
    /// What the quick scan `q` of `table` searched on its sample only.
    pub fn new(table: &Table, q: &regrex_core::QuickScan) -> Self {
        let names = &table.names;
        QuickJson {
            sample_rows: q.sample_rows,
            max_broken_share: q.sample_bound(),
            not_searched: q.not_searched.iter().map(|&c| names[c].clone()).collect(),
            dropped: q
                .dropped
                .iter()
                .map(|d| format!("{} = {}", names[d.target], d.formula_text))
                .collect(),
        }
    }
}

/// A relation between text columns (see [`crate::text_relations()`]).
#[derive(Debug, Clone, Serialize)]
pub struct TextRelationJson {
    /// The column explained.
    pub column: String,
    /// What holds, as in `line + "|" + track` or `set by code`.
    pub formula: String,
    /// The other columns of the relation.
    pub inputs: Vec<String>,
    /// Rows where it holds.
    pub matched_rows: usize,
    /// Rows where every column of the relation has a value.
    pub checked_rows: usize,
}

impl TextRelationJson {
    /// The relations between the text columns of `loaded`.
    pub fn all(loaded: &Loaded) -> Vec<Self> {
        crate::text_relations(loaded)
            .into_iter()
            .map(|r| TextRelationJson {
                column: r.column,
                formula: r.formula,
                inputs: r.inputs,
                matched_rows: r.matched,
                checked_rows: r.checked,
            })
            .collect()
    }
}

/// A flag or a category set by a condition on other columns (see
/// [`regrex_core::rules`]).
#[derive(Debug, Clone, Serialize)]
pub struct RuleJson {
    /// The column set by the rule.
    pub column: String,
    /// The rule: `1 when sibsp = 0 and parch = 0, else 0`, or `child when
    /// age < 16; otherwise man when sex = male; woman when sex = female`.
    pub rule: String,
    /// The columns the rule reads.
    pub inputs: Vec<String>,
    /// Rows where it holds.
    pub matched_rows: usize,
    /// Rows where the column and the inputs the rule needs are known.
    pub checked_rows: usize,
    /// How many rows break it.
    pub wrong_count: usize,
    /// The first rows that break it (from 1, the first row after the
    /// header).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wrong_rows: Vec<usize>,
    /// For a rule that was checked (`check --formula`): what the first
    /// rows that break it hold, what the rule says they should, and the
    /// values the rule reads there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wrong: Vec<RuleMiss>,
}

/// A row that breaks a checked rule.
#[derive(Debug, Clone, Serialize)]
pub struct RuleMiss {
    /// The row, from 1 (the first row after the header).
    pub row: usize,
    /// What the column holds.
    pub actual: String,
    /// What the rule says.
    pub expected: String,
    /// The values the rule reads on the row, by column.
    pub values: std::collections::BTreeMap<String, String>,
}

impl RuleJson {
    /// The rules that set the flags and categories of `table`.
    pub fn all(table: &regrex_core::Table) -> Vec<Self> {
        regrex_core::rules::find_rules(table, &[])
            .into_iter()
            .map(|r| RuleJson {
                column: table.names[r.column].clone(),
                rule: r.text,
                inputs: r.inputs.iter().map(|&i| table.names[i].clone()).collect(),
                matched_rows: r.matched,
                checked_rows: r.checked,
                wrong_count: r.wrong.len(),
                wrong_rows: r
                    .wrong
                    .iter()
                    .take(crate::agent::MAX_ROWS)
                    .map(|w| w + 1)
                    .collect(),
                wrong: Vec::new(),
            })
            .collect()
    }

    /// [`RuleJson::all`], with the labels of a flag written `True` and
    /// `False` in the file given as the file writes them, not as 1 and 0
    /// (#671).
    pub fn of(loaded: &crate::Loaded) -> Vec<Self> {
        let mut rules = Self::all(&loaded.table);
        for rule in &mut rules {
            let Some(words) = flag_words(loaded, &rule.column) else {
                continue;
            };
            let word = |label: &str| match label {
                "1" => words.0.clone(),
                "0" => words.1.clone(),
                other => other.to_string(),
            };
            let (cases, otherwise) = match rule.rule.rsplit_once(", else ") {
                Some((cases, last)) => (cases, Some(last)),
                None => (rule.rule.as_str(), None),
            };
            let mut text: Vec<String> = cases
                .split("; ")
                .map(|case| match case.split_once(" when ") {
                    Some((label, condition)) => format!("{} when {condition}", word(label)),
                    None => case.to_string(),
                })
                .collect();
            if let Some(last) = otherwise {
                let cases = text.join("; ");
                text = vec![format!("{cases}, else {}", word(last))];
            }
            rule.rule = text.join("; ");
        }
        rules
    }

    /// One line of text: `alone = 1 when sibsp = 0 and parch = 0, else 0`,
    /// with the rows that break it.
    pub fn text(&self) -> String {
        if self.wrong_count == 0 {
            format!("{} = {}", self.column, self.rule)
        } else {
            let rows: Vec<String> = self.wrong_rows.iter().map(ToString::to_string).collect();
            let more = if self.wrong_count > self.wrong_rows.len() {
                ", …"
            } else {
                ""
            };
            format!(
                "{} = {}   ({}/{} rows; breaks on row {}{more})",
                self.column,
                self.rule,
                self.matched_rows,
                self.checked_rows,
                rows.join(", ")
            )
        }
    }
}

/// How column `name` writes true and false, when every filled cell is one
/// of the two words (`True`, `FALSE`, `true`).
fn flag_words(loaded: &crate::Loaded, name: &str) -> Option<(String, String)> {
    let position = loaded.header_position(name)?;
    let (mut yes, mut no) = (None, None);
    for r in 0..loaded.rows.len() {
        let cell = loaded.rows.cell(r, position).trim();
        if crate::cells::is_missing(cell) {
            continue;
        }
        if cell.eq_ignore_ascii_case("true") {
            yes.get_or_insert_with(|| cell.to_string());
        } else if cell.eq_ignore_ascii_case("false") {
            no.get_or_insert_with(|| cell.to_string());
        } else {
            return None;
        }
    }
    // A column of one word still names the other the same way.
    match (yes, no) {
        (None, None) => None,
        (Some(y), None) => Some((y.clone(), same_case(&y, "false"))),
        (None, Some(n)) => Some((same_case(&n, "true"), n)),
        (Some(y), Some(n)) => Some((y, n)),
    }
}

/// `word` in the case `like` is written in: `TRUE` gives `FALSE`.
fn same_case(like: &str, word: &str) -> String {
    if like.chars().all(|c| c.is_ascii_uppercase()) {
        word.to_ascii_uppercase()
    } else if like.starts_with(|c: char| c.is_ascii_uppercase()) {
        let mut w = word.to_string();
        w[..1].make_ascii_uppercase();
        w
    } else {
        word.to_string()
    }
}

/// How the table is laid out (see [`mod@regrex_core::profile`]).
#[derive(Debug, Clone, Serialize)]
pub struct StructureJson {
    /// Columns that split the rows into independent sequences.
    pub groups: Vec<String>,
    /// The column that orders the rows within each group.
    pub order: Option<String>,
    /// What each column is for, in column order.
    pub roles: Vec<RoleJson>,
}

/// What one column is for.
#[derive(Debug, Clone, Serialize)]
pub struct RoleJson {
    /// The column.
    pub column: String,
    /// `measurement`, `regime`, `group key`, `order`, `code`,
    /// `identifier`, `flag` or `constant`.
    pub role: String,
    /// Whether the column is text read as categories.
    pub category: bool,
    /// Different values.
    pub distinct: usize,
    /// Average run of equal values along the order, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean_run: Option<f64>,
}

impl StructureJson {
    /// The structure of `table`.
    pub fn new(table: &regrex_core::Table) -> Self {
        Self::with_profile(table, &regrex_core::profile(table))
    }

    /// [`StructureJson::new`] with the profile of `table` already made.
    pub fn with_profile(table: &regrex_core::Table, p: &regrex_core::Profile) -> Self {
        let names = &table.names;
        StructureJson {
            groups: p.groups.iter().map(|&g| names[g].clone()).collect(),
            order: p.order.map(|o| names[o].clone()),
            roles: p
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| RoleJson {
                    column: names[i].clone(),
                    role: c.role.name().to_string(),
                    category: c.category,
                    distinct: c.distinct,
                    mean_run: c.mean_run.map(|r| (r * 10.0).round() / 10.0),
                })
                .collect(),
        }
    }

    /// One or two lines for people, such as `Rows: grouped by line, track,
    /// in order of pk. Regimes: curve_type.`
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(order) = &self.order {
            if self.groups.is_empty() {
                parts.push(format!("Rows in order of {order}."));
            } else {
                parts.push(format!(
                    "Rows grouped by {}, in order of {order}.",
                    self.groups.join(", ")
                ));
            }
        }
        // Numbers with few values are codes for the profile, but in a
        // summary they would read as if they were not computed with.
        let with = |role: &str| -> Vec<String> {
            self.roles
                .iter()
                .filter(|r| r.role == role && (r.category || role == "regime"))
                .map(|r| r.column.clone())
                .collect()
        };
        for (role, label) in [
            ("regime", "Regimes"),
            ("code", "Codes"),
            ("identifier", "Identifiers"),
        ] {
            let cols = with(role);
            if !cols.is_empty() {
                parts.push(format!("{label}: {}.", cols.join(", ")));
            }
        }
        parts.join(" ")
    }
}

/// Rows of a near miss listed in [`NearMissJson::missed_rows`].
pub const MAX_MISSED_ROWS: usize = 20;

/// A formula found but not reported, see [`regrex_core::NearMiss`].
#[derive(Debug, Clone, Serialize)]
pub struct NearMissJson {
    /// The column it computes.
    pub column: String,
    /// The formula, using column names.
    pub formula: String,
    /// Columns the formula uses.
    pub inputs: Vec<String>,
    /// Weighted complexity of the formula.
    pub complexity: usize,
    /// Rows where it holds.
    pub matched_rows: usize,
    /// Rows it was checked on.
    pub checked_rows: usize,
    /// `matched_rows / checked_rows`.
    pub match_ratio: f64,
    /// Why it was not reported: `coverage` (too few rows match),
    /// `usual_value` (right mostly on the column's most common value) or
    /// `no_split_rule` (a second formula for the rows that break the first
    /// one, with no rule on another column to tell them apart) or
    /// `other_values` (the column holds one value, often 0, on most rows,
    /// and this formula is for the others).
    pub reason: String,
    /// The reason in words.
    pub reason_text: String,
    /// A rule on another column that picks out the rows where it holds,
    /// if one exists: the formula may be right for that group.
    pub holds_when: Option<SplitJson>,
    /// The value of the regime column (such as the kind of track section)
    /// it was searched within, when the scan searched each regime apart.
    pub regime: Option<String>,
    /// Number of checked rows where it does not hold.
    pub missed_count: usize,
    /// The first [`MAX_MISSED_ROWS`] of them (1 = first row after the
    /// header).
    pub missed_rows: Vec<usize>,
}

impl NearMissJson {
    /// Builds the JSON for a near miss found in `table`.
    pub fn new(table: &Table, m: &NearMiss) -> Self {
        let names = &table.names;
        let percent = |x: f64| format!("{}%", (100.0 * x).floor());
        let reason_text = match &m.reason {
            Rejection::Coverage { needed } => format!(
                "holds on {} of the rows, {} needed",
                percent(m.match_ratio()),
                percent(*needed)
            ),
            Rejection::UsualValue => {
                "right mostly where the column has its most common value".to_string()
            }
            Rejection::OtherValues { usual, rows } => format!(
                "only for the rows that are not {} ({rows} rows are)",
                format_number(*usual)
            ),
            Rejection::NoSplitRule { main } => format!(
                "fits the rows that break {} = {main}, but no other column tells them apart",
                names[m.target]
            ),
        };
        NearMissJson {
            column: names[m.target].clone(),
            formula: m.formula_text.clone(),
            inputs: m.inputs.iter().map(|&i| names[i].clone()).collect(),
            complexity: m.complexity,
            matched_rows: m.matched,
            checked_rows: m.checked,
            match_ratio: m.match_ratio(),
            reason: m.reason.code().to_string(),
            reason_text,
            holds_when: m.holds_when.as_ref().map(|split| SplitJson {
                column: names[split.column].clone(),
                rule: split.text(names),
                accuracy: split.accuracy,
            }),
            regime: None,
            missed_count: m.missed.len(),
            missed_rows: m
                .missed
                .iter()
                .take(MAX_MISSED_ROWS)
                .map(|r| r + 1)
                .collect(),
        }
    }

    /// `cant = 120000 / radius   holds on 60% of the rows, 90% needed;
    /// holds where kind = 1`.
    pub fn summary(&self) -> String {
        let mut s = format!("{} = {}   {}", self.column, self.formula, self.reason_text);
        if let Some(split) = &self.holds_when {
            let _ = write!(s, "; holds where {}", split.rule);
        }
        s
    }
}

/// A column searched without finding a formula.
#[derive(Debug, Clone, Serialize)]
pub struct NotFoundJson {
    /// The column.
    pub column: String,
    /// The columns tried as its inputs (the ones that predict it best).
    /// A formula over other columns cannot have been found.
    pub inputs_tried: Vec<String>,
}

/// A column read as numbers although its cells are not plain numbers.
#[derive(Debug, Clone, Serialize)]
pub struct ConvertedJson {
    /// The column, as written in the file.
    pub column: String,
    /// How its cells were read, such as `times as minutes`.
    pub read_as: String,
}

/// One derived column in a [`ScanReport`].
#[derive(Debug, Clone, Serialize)]
pub struct DerivedJson {
    /// The derived column.
    pub column: String,
    /// Its formula, using column names.
    pub formula: String,
    /// Columns the formula uses.
    pub inputs: Vec<String>,
    /// Weighted complexity of the formula.
    pub complexity: usize,
    /// Rows that follow the formula.
    pub matched_rows: usize,
    /// Rows that could be checked (no missing values).
    pub checked_rows: usize,
    /// `matched_rows / checked_rows`.
    pub match_ratio: f64,
    /// How sure the formula is: `sure`, `likely` or `doubtful` (see
    /// [`regrex_core::confidence`]).
    pub confidence: &'static str,
    /// Why, in short phrases such as `holds on all 1000 rows` or `2 fitted
    /// constants on 40 rows`.
    pub confidence_reasons: Vec<String>,
    /// The reasons that lowered the confidence, worst first; empty when
    /// sure. Shown in the text report.
    #[serde(skip)]
    pub confidence_caveats: Vec<String>,
    /// Data rows (1 = first row after the header) that break the formula.
    pub exception_rows: Vec<usize>,
    /// Details of the first [`MAX_EXCEPTION_DETAILS`] exceptions.
    pub exceptions: Vec<ExceptionJson>,
    /// When most rows that break the formula miss it by one of a few fixed
    /// amounts (a surcharge the formula leaves out), those amounts, most
    /// rows first; empty otherwise.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off_by: Vec<AmountJson>,
    /// The well-known formula this is, if it is one.
    pub known: Option<KnownJson>,
    /// A second formula that many of the exceptions follow, when the column
    /// mixes two kinds of rows.
    pub other: Option<OtherJson>,
    /// Further formulas, after `other`, for rows that follow neither (a
    /// third tax rate), when the scan looked for more than two formulas
    /// per column (`--max-formulas`). Same shape as `other`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more_formulas: Vec<OtherJson>,
    /// When the column is a copy of another one (the same values, maybe
    /// shifted or scaled, such as `serial + 1` or `1000 * km`), that column.
    pub copy_of: Option<String>,
    /// When the formula changes with a regime column (a curve type, a
    /// region), that column and one piece per value; `formula` then sums
    /// them up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regime: Option<RegimeJson>,
    /// Whether the formula links each row to the previous one, in the
    /// order of the table (a running total, a chainage along coordinates).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub between_rows: bool,
    /// For an approximate relation, the largest error on the matched rows;
    /// absent when the formula holds exactly, up to rounding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<f64>,
    /// How the column is written when it is not plain rounding of the
    /// formula, such as `truncated to 2 decimals`, `rounded up to whole
    /// numbers` or `in steps of 0.05`; `formula` then ends with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rounding: Option<String>,
    /// The same relation solved for its other columns (`m = target / (g *
    /// z)` next to `target = m * g * z`), which are not listed apart; see
    /// [`regrex_core::same_relations`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub equivalent: Vec<EquivalentJson>,
    /// For each input of the formula, then the column itself, the smallest
    /// and largest value on the rows that follow the formula: a new value
    /// outside it is an extrapolation.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checked_range: Vec<RangeJson>,
    /// When the formula is a product with a column of 0 and 1 (an on/off
    /// state), the same relation said as a condition: `formula` when that
    /// column is 1, and 0 when it is 0. A product with a flag reads like
    /// physics; `-124 when brake_on = 1, else 0` says what the data holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenJson>,
    /// When the formula uses dates (read as days or minutes since
    /// 1970-01-01), the same formula written with a date near the data and
    /// differences in days, hours, minutes or seconds, for a reader:
    /// `2024-03-01 00:00 + 2 min * km` for `ts = 2 * km + 28487520`.
    /// `formula` stays the one to check or export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with_dates: Option<String>,
}

/// The values one column takes on the rows a formula holds on.
#[derive(Debug, Clone, Serialize)]
pub struct RangeJson {
    /// The column.
    pub column: String,
    /// Its smallest value.
    pub min: f64,
    /// Its largest value.
    pub max: f64,
}

/// [`DerivedJson::checked_range`] of `d`.
fn checked_range(table: &Table, d: &DerivedColumn) -> Vec<RangeJson> {
    let columns: Vec<usize> = d.inputs.iter().copied().chain([d.target]).collect();
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|r| d.exceptions.binary_search(r).is_err())
        .filter(|&r| columns.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    columns
        .iter()
        // A text category is read as codes 0, 1, 2… in the order its labels
        // come: no range to extrapolate from, and another file numbers them
        // in another order (#672).
        .filter(|&&c| table.labels.get(c).is_none_or(Option::is_none))
        .filter_map(|&c| {
            let values = rows.iter().map(|&r| table.columns[c][r]);
            let min = values.clone().fold(f64::INFINITY, f64::min);
            let max = values.fold(f64::NEG_INFINITY, f64::max);
            (min <= max).then(|| RangeJson {
                column: table.names[c].clone(),
                min,
                max,
            })
        })
        .collect()
}

/// A formula that holds only where a 0/1 column is 1, see
/// [`DerivedJson::when`].
#[derive(Debug, Clone, Serialize)]
pub struct WhenJson {
    /// The 0/1 column.
    pub column: String,
    /// The formula on the rows where it is 1.
    pub formula: String,
    /// The formula on the rows where it is 0, when it is not 0 (`price`
    /// for `final = price * (1 - 0.1 * member)`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<String>,
}

impl WhenJson {
    /// `-124 when brake_on = 1, else 0`.
    pub fn text(&self) -> String {
        let otherwise = self.otherwise.as_deref().unwrap_or("0");
        format!(
            "{} when {} = 1, else {otherwise}",
            self.formula, self.column
        )
    }
}

/// `e` with column `var` set to `value`, its constant parts worked out and
/// `x * 1`, `x + 0` and the like taken away.
fn with_value(e: &Expr, var: usize, value: f64) -> Expr {
    fn fold(e: &Expr, var: usize, value: f64) -> Expr {
        match e {
            Expr::Var(c) if *c == var => Expr::Const(value),
            Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
            Expr::Unary(op, a) => match fold(a, var, value) {
                Expr::Const(c) => Expr::Const(op.apply(c)),
                a => Expr::unary(*op, a),
            },
            Expr::Binary(op, a, b) => {
                let (a, b) = (fold(a, var, value), fold(b, var, value));
                match (op, &a, &b) {
                    (_, Expr::Const(x), Expr::Const(y)) => Expr::Const(op.apply(*x, *y)),
                    (BinaryOp::Mul, Expr::Const(z), _) | (BinaryOp::Mul, _, Expr::Const(z))
                        if *z == 0.0 =>
                    {
                        Expr::Const(0.0)
                    }
                    (BinaryOp::Mul, Expr::Const(one), x) | (BinaryOp::Mul, x, Expr::Const(one))
                        if *one == 1.0 =>
                    {
                        x.clone()
                    }
                    (BinaryOp::Add, Expr::Const(z), x)
                    | (BinaryOp::Add | BinaryOp::Sub, x, Expr::Const(z))
                        if *z == 0.0 =>
                    {
                        x.clone()
                    }
                    (BinaryOp::Div, x, Expr::Const(one)) if *one == 1.0 => x.clone(),
                    _ => Expr::binary(*op, a, b),
                }
            }
        }
    }
    regrex_core::simplify::merge_like_terms(&fold(e, var, value))
}

/// [`DerivedJson::when`] of `d`: its formula is a column holding only 0
/// and 1 times the rest, such as `-124 * brake_on` or `light_on + light_on
/// * code` (`1 + code` when `light_on = 1`).
fn when_flag(table: &Table, d: &DerivedColumn) -> Option<WhenJson> {
    if d.copy || d.regime.is_some() || d.steps || d.rounding.is_some() {
        return None;
    }
    let is_flag = |c: usize| {
        let (mut zero, mut one) = (false, false);
        for &v in &table.columns[c] {
            if v == 0.0 {
                zero = true;
            } else if v == 1.0 {
                one = true;
            } else if v.is_finite() {
                return false;
            }
        }
        zero && one
    };
    d.inputs
        .iter()
        .copied()
        .filter(|&c| is_flag(c))
        .find_map(|flag| {
            let Some(rest) = factor_out(&d.formula, flag) else {
                // Else the formula for each value of the flag, when both
                // read simpler: `final = -0.1 * price * (member - 10)` is
                // `0.9 * price` when member = 1, else `price`.
                // From the formula as written, whose constants are rounded
                // the way a person reads them (`0.1`, not `0.099997`).
                let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
                let written = regrex_core::parse::parse_expr(&d.formula_text, &names)
                    .unwrap_or_else(|_| d.formula.clone());
                let (one, zero) = (
                    with_value(&written, flag, 1.0),
                    with_value(&written, flag, 0.0),
                );
                let size = d.formula.complexity();
                return (one.complexity() < size
                    && zero.complexity() < size
                    && one.has_vars()
                    && one.to_string() != zero.to_string())
                .then(|| WhenJson {
                    column: table.names[flag].clone(),
                    formula: one.display_with(&table.names).to_string(),
                    otherwise: Some(zero.display_with(&table.names).to_string()),
                });
            };
            // `flag` alone is a copy, not a condition.
            (!rest.vars().contains(&flag) && !matches!(rest, Expr::Const(1.0))).then(|| WhenJson {
                column: table.names[flag].clone(),
                formula: rest.display_with(&table.names).to_string(),
                otherwise: None,
            })
        })
}

/// `e` divided by column `flag`, when every term of `e` is a product with
/// it: `-124 * flag` gives `-124`, `flag + flag * x` gives `1 + x`.
fn factor_out(e: &Expr, flag: usize) -> Option<Expr> {
    let has = |e: &Expr| e.vars().contains(&flag);
    match e {
        Expr::Var(c) if *c == flag => Some(Expr::Const(1.0)),
        Expr::Binary(BinaryOp::Mul, a, b) => {
            let (with, without) = match (has(a), has(b)) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => return None,
            };
            Some(match factor_out(with, flag)? {
                Expr::Const(1.0) => (**without).clone(),
                rest if has(a) => Expr::binary(BinaryOp::Mul, rest, (**b).clone()),
                rest => Expr::binary(BinaryOp::Mul, (**a).clone(), rest),
            })
        }
        Expr::Binary(BinaryOp::Div, a, b) if !has(b) => Some(Expr::binary(
            BinaryOp::Div,
            factor_out(a, flag)?,
            (**b).clone(),
        )),
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => Some(Expr::binary(
            *op,
            factor_out(a, flag)?,
            factor_out(b, flag)?,
        )),
        Expr::Unary(UnaryOp::Neg, a) => Some(Expr::unary(UnaryOp::Neg, factor_out(a, flag)?)),
        _ => None,
    }
}

/// Another form of the relation of a [`DerivedJson`].
#[derive(Debug, Clone, Serialize)]
pub struct EquivalentJson {
    /// The column it is solved for.
    pub column: String,
    /// The formula, with column names.
    pub formula: String,
}

/// `value` rounded to the decimals column `c` is written with, when they
/// are known: what the file would hold if the formula were followed.
fn as_written(table: &Table, c: usize, value: f64) -> f64 {
    match table.decimals.get(c).copied().flatten() {
        Some(d) if d <= 12 && value.is_finite() => {
            let scale = 10f64.powi(d as i32);
            let rounded = (value * scale).round() / scale;
            if rounded.is_finite() {
                rounded
            } else {
                value
            }
        }
        _ => value,
    }
}

/// Most inputs of another form of a relation that is still listed.
const ALSO_MAX_INPUTS: usize = 6;

/// The formulas of `derived` to list, each with the other forms of its
/// relation (see [`regrex_core::same_relations`]), by index in `derived`.
pub fn relations(table: &Table, derived: &[DerivedColumn]) -> Vec<(usize, Vec<EquivalentJson>)> {
    let same = shown_relations(table, derived);
    (0..derived.len())
        .filter(|&i| same[i].is_none())
        .map(|i| {
            let mut forms: Vec<EquivalentJson> = (0..derived.len())
                .filter(|&j| same[j] == Some(i))
                // A row total of twelve months solved for each month says
                // nothing the total does not (#582).
                .filter(|&j| derived[j].inputs.len() <= ALSO_MAX_INPUTS)
                .map(|j| EquivalentJson {
                    column: table.names[derived[j].target].clone(),
                    formula: regrex_core::solved_form_text(table, &derived[i], &derived[j])
                        .unwrap_or_else(|| derived[j].formula_text.clone()),
                })
                .collect();
            forms.extend(solved_forms(table, derived, i));
            (i, forms)
        })
        .collect()
}

/// [`regrex_core::same_relations`], with each relation shown in a form
/// that is a well-known formula when one of its forms is: `bmi = w / h^2`
/// (body mass index), not `w = bmi * h^2`, which is simpler to write (#549).
pub fn shown_relations(table: &Table, derived: &[DerivedColumn]) -> Vec<Option<usize>> {
    let mut same = regrex_core::same_relations(table, derived);
    let known: Vec<bool> = (0..derived.len())
        .map(|i| {
            let in_a_group = same[i].is_some() || same.contains(&Some(i));
            in_a_group && known_column(table, &derived[i]).is_some()
        })
        .collect();
    for i in 0..derived.len() {
        if same[i].is_some() || known[i] {
            continue;
        }
        let Some(j) = (0..derived.len()).find(|&j| same[j] == Some(i) && known[j]) else {
            continue;
        };
        for s in same.iter_mut() {
            if *s == Some(i) {
                *s = Some(j);
            }
        }
        same[j] = None;
        same[i] = Some(j);
    }
    same
}

/// Formula `i` solved for each of its inputs that has empty cells and no
/// formula of its own (`Total = (1 - Descuento) * Unidades * Precio` next
/// to `Descuento = 1 - Total / (Unidades * Precio)`): the form
/// `regrex fill` fills that column with.
fn solved_forms(table: &Table, derived: &[DerivedColumn], i: usize) -> Vec<EquivalentJson> {
    let d = &derived[i];
    // A truncated or stepped result is not undone by solving the formula.
    if d.regime.is_some() || d.steps || d.other.is_some() || d.copy || d.rounding.is_some() {
        return Vec::new();
    }
    d.inputs
        .iter()
        .filter(|&&var| {
            var != d.target
                && !derived.iter().any(|o| o.target == var)
                && table.columns[var].iter().any(|v| !v.is_finite())
        })
        .filter_map(|&var| {
            let solved = regrex_core::simplify::solve_for(
                &d.formula,
                var,
                regrex_core::Expr::Var(d.target),
            )?;
            Some(EquivalentJson {
                column: table.names[var].clone(),
                formula: solved.display_with(&table.names).to_string(),
            })
        })
        .collect()
}

/// A formula per value of a regime column.
#[derive(Debug, Clone, Serialize)]
pub struct RegimeJson {
    /// The regime column.
    pub column: String,
    /// One piece per value.
    pub pieces: Vec<PieceJson>,
}

/// The formula for the rows with one value of the regime column.
#[derive(Debug, Clone, Serialize)]
pub struct PieceJson {
    /// The value, as written in the file.
    pub value: String,
    /// The formula, such as `0`, `0.21 * net`, `constant per run` or
    /// `c0 + c1 * pk, constants per run`.
    pub formula: String,
    /// Whether the constants are fitted again on each run of consecutive
    /// rows (each curve, each section).
    pub per_run: bool,
    /// Rows with this value.
    pub rows: usize,
    /// Rows the formula reproduces.
    pub matched_rows: usize,
    /// Runs of consecutive rows, for `per_run` pieces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<usize>,
    /// For an approximate piece, its largest error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<f64>,
}

/// A second formula for some rows of a derived column.
#[derive(Debug, Clone, Serialize)]
pub struct OtherJson {
    /// The formula, using column names.
    pub formula: String,
    /// Data rows (1 = first row after the header) that follow it.
    pub rows: Vec<usize>,
    /// A rule on another column that tells these rows apart, if one exists.
    pub split: Option<SplitJson>,
}

/// A rule that separates the rows of two formulas.
#[derive(Debug, Clone, Serialize)]
pub struct SplitJson {
    /// The column the rule is about.
    pub column: String,
    /// The rule, such as `year >= 2023` or `region in {2, 3}`.
    pub rule: String,
    /// Fraction of the rows of both formulas it classifies correctly.
    pub accuracy: f64,
}

impl OtherJson {
    /// `0.1 * net (24 rows, where year >= 2023)`.
    pub fn summary(&self) -> String {
        let n = self.rows.len();
        let rows = if n == 1 {
            "1 row".to_string()
        } else {
            format!("{n} rows")
        };
        match &self.split {
            Some(split) => format!("{} ({rows}, where {})", self.formula, split.rule),
            None => format!("{} ({rows})", self.formula),
        }
    }
}

/// A row that does not follow the formula of its column.
#[derive(Debug, Clone, Serialize)]
pub struct ExceptionJson {
    /// Data row (1 = first row after the header).
    pub row: usize,
    /// The value in the file.
    pub actual: f64,
    /// The value the formula gives, rounded to the decimals the column is
    /// written with when they are known.
    pub expected: f64,
    /// The most likely mistake that gives the value in the file, if a simple
    /// one does.
    pub diagnosis: Option<DiagnosisJson>,
}

impl DerivedJson {
    /// `most of them are off by a fixed amount: +0.5 on 1510 rows, …`, when
    /// [`DerivedJson::off_by`] has amounts.
    pub fn off_by_text(&self) -> Option<String> {
        if self.off_by.is_empty() {
            return None;
        }
        let amounts: Vec<String> = self
            .off_by
            .iter()
            .map(|a| format!("{} on {} rows", signed(a.amount), a.rows))
            .collect();
        Some(format!(
            "most of them are off by a fixed amount: {} (a term the formula leaves out?)",
            amounts.join(", ")
        ))
    }
}

/// A well-known formula that a result matches, from the built-in library
/// (`regrex-formulas`).
#[derive(Debug, Clone, Serialize)]
pub struct KnownJson {
    /// Library id, such as `kinetic_energy`.
    pub id: String,
    /// Name, such as `Kinetic energy`.
    pub name: String,
    /// Domain id, such as `physics`.
    pub domain: String,
    /// What it computes, when the library says.
    pub description: Option<String>,
    /// The library's expression, with its own symbols (`0.5 * m * v^2`).
    pub expression: String,
    /// What the formula computes, with its symbol and unit.
    pub output: KnownQuantityJson,
    /// Each variable of the formula and the column or value that gives it.
    pub variables: Vec<KnownQuantityJson>,
    /// A library constant with another value in the data, such as `g = 10`.
    pub changed_constant: Option<ChangedConstantJson>,
    /// Whether the result is exactly the library formula (every variable is a
    /// column and constants have their usual values).
    pub exact: bool,
    /// Where the formula comes from.
    pub source_title: String,
    /// Link to read more about it.
    pub source_url: Option<String>,
}

/// A quantity of a [`KnownJson`] formula.
#[derive(Debug, Clone, Serialize)]
pub struct KnownQuantityJson {
    /// Symbol in the library expression.
    pub symbol: String,
    /// What it is.
    pub name: String,
    /// Its unit in the library.
    pub unit: String,
    /// The column that gives it, if any.
    pub column: Option<String>,
    /// The fixed value it takes in the data, if it is not a column.
    pub value: Option<f64>,
}

/// A library constant with another value, in a [`KnownJson`].
#[derive(Debug, Clone, Serialize)]
pub struct ChangedConstantJson {
    /// Constant id, such as `g`.
    pub id: String,
    /// Its usual value.
    pub library_value: f64,
    /// The value the data uses.
    pub value: f64,
}

impl KnownJson {
    /// Looks up a function of some named columns in the built-in library.
    pub fn identify(
        candidate: &dyn Fn(&[f64]) -> f64,
        input_names: &[String],
        output_name: &str,
    ) -> Option<KnownJson> {
        use regrex_formulas::{Binding, Library};
        let names: Vec<&str> = input_names.iter().map(String::as_str).collect();
        let found = Library::builtin().identify(candidate, &names, Some(output_name));
        let m = found.into_iter().next()?;
        let f = m.formula;
        let quantity =
            |q: &regrex_formulas::Quantity, column: Option<String>, value| KnownQuantityJson {
                symbol: q.symbol.clone(),
                name: q.name.clone(),
                unit: q.unit.clone(),
                column,
                value,
            };
        Some(KnownJson {
            id: f.id.clone(),
            name: f.name.clone(),
            domain: f.domain.clone(),
            description: f.description.clone(),
            expression: f.expr_text.clone(),
            output: quantity(&f.output, Some(output_name.to_string()), None),
            variables: f
                .variables
                .iter()
                .zip(&m.variables)
                .map(|(q, b)| match b {
                    Binding::Input(i) => quantity(q, Some(input_names[*i].clone()), None),
                    Binding::Value(v) => quantity(q, None, Some(*v)),
                })
                .collect(),
            exact: m.is_exact(),
            changed_constant: m.changed_constant.map(|c| ChangedConstantJson {
                id: c.id,
                library_value: c.library_value,
                value: c.value,
            }),
            source_title: f.source.title.clone(),
            source_url: f.source.url.clone(),
        })
    }

    /// One line for text output: `kinetic energy (physics)`, with what
    /// differs from the library.
    pub fn summary(&self) -> String {
        let mut s = format!("known formula: {}", self.name);
        let fixed: Vec<String> = self
            .variables
            .iter()
            .filter_map(|v| {
                v.value
                    .map(|x| format!("{} = {}", v.symbol, format_number(x)))
            })
            .collect();
        if !fixed.is_empty() {
            s += &format!(" with {}", fixed.join(", "));
        }
        if let Some(c) = &self.changed_constant {
            s += &format!(
                " but {} = {} instead of {}",
                c.id,
                format_number(c.value),
                format_number(c.library_value)
            );
        }
        s
    }
}

/// Fewest exceptions for [`fixed_amounts`] to look at.
const MIN_FIXED_AMOUNT_ROWS: usize = 20;

/// The few amounts most exceptions of `d` miss it by, when at most 6 amounts,
/// each on 3 rows or more, cover 80% of them (#665).
fn fixed_amounts(table: &Table, d: &DerivedColumn) -> Vec<AmountJson> {
    let wrong: Vec<usize> = d
        .exceptions
        .iter()
        .copied()
        .filter(|&r| !d.in_other_formula(r))
        .collect();
    if wrong.len() < MIN_FIXED_AMOUNT_ROWS || d.regime.is_some() || d.steps || d.within.is_some() {
        return Vec::new();
    }
    // Differences in millionths, so 0.5 and 0.5000001 are one; a map, as a
    // wrong formula on many rows misses each by another amount.
    let mut by_amount: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    let mut row = vec![0.0; table.columns.len()];
    for &r in &wrong {
        for (v, c) in row.iter_mut().zip(&table.columns) {
            *v = c[r];
        }
        let actual = table.columns[d.target][r];
        let expected = as_written(table, d.target, d.formula.eval_row(&row, &[]));
        let diff = ((actual - expected) * 1e6).round();
        if diff.is_finite() && diff != 0.0 && diff.abs() < 1e15 {
            *by_amount.entry(diff as i64).or_default() += 1;
        }
    }
    let mut counts: Vec<(f64, usize)> = by_amount
        .into_iter()
        .map(|(a, n)| (a as f64 / 1e6, n))
        .collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.total_cmp(&b.0)));
    // A miss of one cent (one unit of the last decimal) is rounding, not a
    // surcharge; a whole number off by 1 may be either.
    let step = table.decimals[d.target]
        .filter(|&k| k > 0)
        .map_or(0.0, |k| 10f64.powi(-(k as i32)));
    counts.retain(|&(amount, n)| n >= 3 && amount.abs() > step * 1.000_001);
    counts.truncate(6);
    let covered: usize = counts.iter().map(|&(_, n)| n).sum();
    if covered * 5 < wrong.len() * 4 {
        return Vec::new();
    }
    counts
        .into_iter()
        .map(|(amount, rows)| AmountJson { amount, rows })
        .collect()
}

/// A mistake that explains an exception, see [`regrex_core::diagnose`].
#[derive(Debug, Clone, Serialize)]
pub struct DiagnosisJson {
    /// Kind of mistake: `rounding`, `typo`, `sign`, `factor`,
    /// `wrong_constant`, `wrong_variable`, `swapped_variables`,
    /// `missing_operation`, `missing_term`, `wrong_operation`,
    /// `swapped_operands`, `other_cell`, `midnight` or `other_formula` (the
    /// row follows the second formula of a column that mixes two kinds of
    /// rows).
    pub kind: String,
    /// What went wrong, such as `used 0.1 instead of 0.21`.
    pub description: String,
    /// The formula the row follows instead, when the mistake is in the formula.
    pub formula: Option<String>,
}

/// At most this many exceptions are detailed in a report.
pub const MAX_EXCEPTION_DETAILS: usize = 100;

impl DerivedJson {
    /// Whether data row `r` (1 = first row after the header) follows one of
    /// the other formulas, so it is no mistake.
    pub fn in_other_formula(&self, r: usize) -> bool {
        self.other
            .iter()
            .chain(&self.more_formulas)
            .any(|o| o.rows.binary_search(&r).is_ok())
    }

    /// `   [likely: 40 rows]` after a formula that is not sure, or nothing.
    pub fn caveat_text(&self) -> String {
        if self.confidence_caveats.is_empty() {
            return String::new();
        }
        format!(
            "   [{}: {}]",
            self.confidence,
            self.confidence_caveats.join(", ")
        )
    }

    /// Converts a [`DerivedColumn`] found in `table`.
    pub fn new(table: &Table, d: &DerivedColumn) -> Self {
        Self::with_context(table, d, &[])
    }

    /// Like [`DerivedJson::new`], with every column found in the same scan,
    /// so a wrong cell that breaks several formulas is blamed only once.
    pub fn with_context(table: &Table, d: &DerivedColumn, all: &[DerivedColumn]) -> Self {
        let names = &table.names;
        let other_json = |o: &regrex_core::scan::OtherFormula| OtherJson {
            formula: o.formula_text.clone(),
            rows: o.rows.iter().map(|r| r + 1).collect(),
            split: o.split.as_ref().map(|split| SplitJson {
                column: names[split.column].clone(),
                rule: split.text(names),
                accuracy: split.accuracy,
            }),
        };
        let other = d.other.as_ref().map(other_json);
        let more_formulas = d.more.iter().map(other_json).collect();
        // A piecewise formula has no single expected value to compare with.
        let details = if d.regime.is_some() || d.steps {
            0
        } else {
            MAX_EXCEPTION_DETAILS
        };
        let off_by = fixed_amounts(table, d);
        let exceptions = d
            .exceptions
            .iter()
            .take(details)
            .map(|&r| {
                let row: Vec<f64> = table.columns.iter().map(|c| c[r]).collect();
                let follows_other = other
                    .as_ref()
                    .filter(|o| o.rows.binary_search(&(r + 1)).is_ok());
                let expected = as_written(table, d.target, d.formula.eval_row(&row, &[]));
                let diff = ((table.columns[d.target][r] - expected) * 1e6).round() / 1e6;
                // One of the amounts many rows share: no typo of its own.
                let shared = off_by.iter().find(|a| (a.amount - diff).abs() <= 1e-9);
                let diagnosis = match (follows_other, shared) {
                    (_, Some(a)) if follows_other.is_none() => Some(DiagnosisJson {
                        kind: "fixed_amount".to_string(),
                        description: format!("off by {}, as {} rows are", signed(a.amount), a.rows),
                        formula: None,
                    }),
                    (follows_other, _) => match follows_other {
                        Some(o) => Some(DiagnosisJson {
                            kind: "other_formula".to_string(),
                            description: format!("follows the other formula, {}", o.summary()),
                            formula: Some(o.formula.clone()),
                        }),
                        None => diagnose_exception(table, d, all, r, &ScanConfig::default())
                            .into_iter()
                            .next()
                            .map(|m| DiagnosisJson {
                                kind: m.kind.id().to_string(),
                                description: m.description,
                                formula: m.formula.map(|f| f.display_with(names).to_string()),
                            }),
                    },
                };
                ExceptionJson {
                    row: r + 1,
                    actual: table.columns[d.target][r],
                    // An approximate formula misses by less than its
                    // error: it keeps every digit.
                    expected: match d.within {
                        Some(_) => d.formula.eval_row(&row, &[]),
                        None => as_written(table, d.target, d.formula.eval_row(&row, &[])),
                    },
                    diagnosis,
                }
            })
            .collect();
        let sure = regrex_core::confidence::assess(d);
        let when = when_flag(table, d);
        DerivedJson {
            column: names[d.target].clone(),
            formula: faithful_text(table, d),
            inputs: d.inputs.iter().map(|&i| names[i].clone()).collect(),
            complexity: d.complexity,
            matched_rows: d.matched,
            checked_rows: d.checked,
            match_ratio: d.match_ratio(),
            confidence: sure.level.as_str(),
            confidence_reasons: sure.reasons,
            confidence_caveats: sure.caveats,
            exception_rows: d.exceptions.iter().map(|r| r + 1).collect(),
            exceptions,
            off_by,
            // A product with an on/off state is no law of physics, even when
            // it has the shape of one.
            // A copy in other units (`kelvin = celsius + 273.15`) is named
            // as a conversion; a plain copy is not (#583).
            known: if d.copy && matches!(d.formula, regrex_core::Expr::Var(_))
                || d.regime.is_some()
                || d.steps
                || when.is_some()
            {
                None
            } else {
                known_column(table, d)
            },
            other,
            more_formulas,
            copy_of: d
                .copy
                .then(|| d.inputs.first().map(|&i| names[i].clone()))
                .flatten(),
            regime: d.regime.as_ref().map(|g| RegimeJson {
                column: names[g.column].clone(),
                pieces: g
                    .pieces
                    .iter()
                    .map(|p| PieceJson {
                        value: p.label.clone(),
                        formula: p.text.clone(),
                        per_run: p.per_run,
                        rows: p.rows,
                        matched_rows: p.matched,
                        runs: p.per_run.then_some(p.runs),
                        within: p.within,
                    })
                    .collect(),
            }),
            between_rows: d.steps,
            within: d.within,
            rounding: d.rounding.as_ref().map(|r| r.text.clone()),
            equivalent: Vec::new(),
            checked_range: checked_range(table, d),
            when,
            with_dates: None,
        }
    }
}

/// Looks up a fitted formula in the library, on the inputs it uses: the
/// library matches a formula of `price` and `qty` only when given those
/// two, not every input the fit was offered.
fn known_candidate(expr: &regrex_core::Expr, inputs: &[String], target: &str) -> Option<KnownJson> {
    if picks_a_branch(expr) {
        return None;
    }
    let used = expr.vars();
    let names: Vec<String> = used.iter().map(|&v| inputs[v].clone()).collect();
    let candidate = |values: &[f64]| {
        let mut row = vec![0.0; inputs.len()];
        for (k, &v) in used.iter().enumerate() {
            row[v] = values[k];
        }
        expr.eval_row(&row, &[])
    };
    KnownJson::identify(&candidate, &names, target)
}

/// The text of `d`'s formula, with enough digits in its constants that it
/// gives back the values of the formula: `0.0166667 * start - 485094` on
/// dates of 29 million minutes is off by about 1, so it is written
/// `0.0166666666667 * start - 485094` instead. Six digits are enough for
/// nearly every formula, and kept then.
fn faithful_text(table: &Table, d: &DerivedColumn) -> String {
    let names = &table.names;
    let plain = d.formula.display_with(names).to_string();
    if d.formula_text != plain {
        return d.formula_text.clone();
    }
    let step = table
        .decimals
        .get(d.target)
        .copied()
        .flatten()
        .map_or(0.0, |k| 0.5 * 10f64.powi(-(k as i32)));
    let held: std::collections::HashSet<usize> = d.exceptions.iter().copied().collect();
    let rows: Vec<Vec<f64>> = (0..table.n_rows())
        .filter(|r| !held.contains(r))
        .map(|r| table.columns.iter().map(|c| c[r]).collect::<Vec<f64>>())
        .filter(|row| d.inputs.iter().all(|&i| row[i].is_finite()))
        .take(200)
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let gives_back = |text: &str| {
        let Ok(e) = regrex_core::parse::parse_expr(text, &refs) else {
            return false;
        };
        rows.iter().all(|row| {
            let (want, got) = (d.formula.eval_row(row, &[]), e.eval_row(row, &[]));
            !want.is_finite() || (want - got).abs() <= (0.1 * step).max(1e-9 * want.abs())
        })
    };
    if gives_back(&plain) {
        return plain;
    }
    [9, 12, 15, 17]
        .iter()
        .map(|&k| d.formula.display_with(names).with_digits(k).to_string())
        .find(|t| gives_back(t))
        .unwrap_or(plain)
}

/// A column of a workbook that holds a formula but no saved value.
#[derive(Debug, Clone, Serialize)]
pub struct SheetFormula {
    /// The column.
    pub column: String,
    /// Its formula, in column names when it only uses cells of its own row
    /// (`Quantitat * Preu`), else as written in the sheet (`=SUM(C4:C28)`).
    pub formula: String,
}

impl SheetFormula {
    /// The formulas of `loaded`'s columns that have no saved values.
    pub fn of(loaded: &Loaded) -> Vec<SheetFormula> {
        loaded
            .formulas_without_values
            .iter()
            .map(|(column, formula)| SheetFormula {
                column: column.clone(),
                formula: formula.clone(),
            })
            .collect()
    }
}

/// Whether `e` takes the larger or smaller of two parts. The library is
/// matched at a few points where one part is always the larger, so
/// `max(hours * rate, 1.5 * rate * (hours - 13.33))` would be named
/// "Gross pay (hours × rate)"; none of its formulas picks a branch (#605).
fn picks_a_branch(e: &regrex_core::Expr) -> bool {
    use regrex_core::expr::BinaryOp;
    match e {
        regrex_core::Expr::Binary(op, a, b) => {
            matches!(op, BinaryOp::Max | BinaryOp::Min) || picks_a_branch(a) || picks_a_branch(b)
        }
        regrex_core::Expr::Unary(_, a) => picks_a_branch(a),
        _ => false,
    }
}

/// Looks up the formula of a derived column in the library.
fn known_column(table: &Table, d: &DerivedColumn) -> Option<KnownJson> {
    // The library is matched on random real inputs, where `x div 100` looks
    // like `0.01 * x`; none of its formulas uses whole-number arithmetic.
    if d.formula.has_integer_ops() || picks_a_branch(&d.formula) {
        return None;
    }
    let n = table.columns.len();
    let candidate = |values: &[f64]| {
        let mut row = vec![0.0; n];
        for (k, &c) in d.inputs.iter().enumerate() {
            row[c] = values[k];
        }
        d.formula.eval_row(&row, &[])
    };
    let names: Vec<String> = d.inputs.iter().map(|&i| table.names[i].clone()).collect();
    KnownJson::identify(&candidate, &names, &table.names[d.target])
}

/// The searched columns of `table` missing from `derived`, with the inputs
/// a scan with the default settings tries for them.
fn not_found(
    table: &Table,
    derived: &[DerivedColumn],
    stopped: &[usize],
    unrelated: &[usize],
) -> Vec<NotFoundJson> {
    let config = ScanConfig::default();
    let copies = find_copies(table, &config);
    // A column whose search was cut short is in `partial`, not here: its
    // search may have found a formula given the time.
    let targets: Vec<usize> = (0..table.columns.len())
        .filter(|&c| !derived.iter().any(|d| d.target == c) && !stopped.contains(&c))
        .filter(|c| !unrelated.contains(c))
        .collect();
    let tried = inputs_tried_all(table, &targets, &config, &copies);
    targets
        .iter()
        .zip(tried)
        .filter(|(_, inputs)| !inputs.is_empty())
        .map(|(&c, inputs)| NotFoundJson {
            column: table.names[c].clone(),
            inputs_tried: inputs.iter().map(|&i| table.names[i].clone()).collect(),
        })
        .collect()
}

/// The results of four independent parts of a report, each on a thread of
/// its own where there are threads (not in WebAssembly).
fn side_by_side<A: Send, B: Send, C: Send, D: Send>(
    a: impl FnOnce() -> A + Send,
    b: impl FnOnce() -> B + Send,
    c: impl FnOnce() -> C + Send,
    d: impl FnOnce() -> D + Send,
) -> (A, B, C, D) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::thread::scope(|s| {
            let (a, b, c) = (s.spawn(a), s.spawn(b), s.spawn(c));
            let d = d();
            // A panic in a part is the report's own.
            let join = std::panic::resume_unwind;
            (
                a.join().unwrap_or_else(|e| join(e)),
                b.join().unwrap_or_else(|e| join(e)),
                c.join().unwrap_or_else(|e| join(e)),
                d,
            )
        })
    }
    #[cfg(target_arch = "wasm32")]
    {
        (a(), b(), c(), d())
    }
}

impl ScanReport {
    /// Builds the report for `derived` columns found in `loaded`.
    pub fn new(file: &str, loaded: &Loaded, derived: &[DerivedColumn]) -> Self {
        Self::new_stopped(file, loaded, derived, &[])
    }

    /// [`ScanReport::new`] for a scan cut short by a time limit or a
    /// cancel: the `stopped` columns are left out of `not_found`.
    pub fn new_stopped(
        file: &str,
        loaded: &Loaded,
        derived: &[DerivedColumn],
        stopped: &[usize],
    ) -> Self {
        let names = &loaded.table.names;
        let table = &loaded.table;
        // Each relation shown for the column it computes (#456).
        let derived =
            &regrex_core::solved_for_their_columns(table, derived, &ScanConfig::default());
        // The parts of the report don't depend on each other: on 2 million
        // rows each takes a second or more, so they're made side by side.
        // The profile is made once for the structure, the placeholders and
        // the trends (3 s on 2 million rows).
        let unrelated_ones = regrex_core::unrelated_columns(table);
        let unrelated: Vec<usize> = (0..table.columns.len())
            .filter(|&c| unrelated_ones[c] && !derived.iter().any(|d| d.target == c))
            .collect();
        let (text_relations, not_found, rules, (profile, trends)) = side_by_side(
            || TextRelationJson::all(loaded),
            || not_found(table, derived, stopped, &unrelated),
            || RuleJson::of(loaded),
            || {
                let profile = regrex_core::profile(table);
                let trends = TrendJson::with_profile(table, derived, &profile);
                (profile, trends)
            },
        );
        // An approximation (`within 1`) of a column that a relation of the
        // text gives on every row (`year = year of date`) is a curve
        // through it, not a formula (#383).
        // So is a formula of a date (`year = 1.90449e-6 * date + 1969.5`)
        // for the year, month or day of that date: it holds only on the
        // dates of the file.
        let exactly = |d: &DerivedColumn| {
            text_relations.iter().any(|t| {
                t.column == names[d.target]
                    && t.matched_rows == t.checked_rows
                    && (d.within.is_some()
                        || crate::text_relations::is_date_part(&t.formula)
                            && t.inputs
                                .iter()
                                .any(|i| d.inputs.iter().any(|&c| names[c] == *i)))
            })
        };
        ScanReport {
            schema_version: SCHEMA_VERSION,
            file: file.to_string(),
            rows: loaded.table.n_rows(),
            columns: names.clone(),
            skipped_columns: loaded.skipped.clone(),
            lines_above_header: loaded.lines_above_header,
            total_row_left_out: loaded.total_row_left_out,
            header_rows_left_out: loaded.header_rows_left_out,
            lines_below_data: loaded.lines_below_data,
            rows_with_extra_cells: loaded.rows_with_extra_cells.clone(),
            second_header_line: loaded.second_header_line,
            ignored_columns: loaded.ignored.clone(),
            sheet_read: loaded.sheet_read.clone(),
            sheet: loaded.sheet.clone(),
            formulas_without_values: crate::report::SheetFormula::of(loaded),
            sheets: crate::other_sheets(loaded),
            category_columns: loaded.categories.clone(),
            structure: StructureJson::with_profile(&loaded.table, &profile),
            converted_columns: loaded
                .converted
                .iter()
                .map(|(column, read_as)| ConvertedJson {
                    column: column.clone(),
                    read_as: read_as.clone(),
                })
                .collect(),
            derived: relations(&loaded.table, derived)
                .into_iter()
                .filter(|(i, _)| !exactly(&derived[*i]))
                .map(|(i, equivalent)| DerivedJson {
                    equivalent,
                    with_dates: crate::dates::with_dates(loaded, &derived[i]),
                    ..DerivedJson::with_context(&loaded.table, &derived[i], derived)
                })
                .collect(),
            not_found,
            text_relations,
            rules,
            placeholders: PlaceholderJson::with_profile(&loaded.table, &profile),
            quick: None,
            tolerance: None,
            joined: None,
            near_misses: Vec::new(),
            trends,
            not_searched: Vec::new(),
            unrelated: unrelated.iter().map(|&c| names[c].clone()).collect(),
            offsets: regrex_core::offsets::offsets(table, derived, &unrelated)
                .iter()
                .map(|o| OffsetJson::new(table, o))
                .collect(),
        }
    }

    /// Adds how the rows of a second file were matched.
    pub fn with_join(mut self, joined: Option<&crate::JoinedJson>) -> Self {
        self.joined = joined.cloned();
        self
    }

    /// Adds what a quick scan left out; the columns not searched on all
    /// rows are not listed as searched without a formula.
    pub fn with_quick(mut self, table: &regrex_core::Table, q: &regrex_core::QuickScan) -> Self {
        let quick = QuickJson::new(table, q);
        self.not_found
            .retain(|m| !quick.not_searched.contains(&m.column));
        self.quick = Some(quick);
        self
    }

    /// Records the relative tolerance rows were matched with, if one was
    /// given.
    pub fn with_tolerance(mut self, tolerance: Option<f64>) -> Self {
        self.tolerance = tolerance;
        self
    }

    /// Adds the near misses of the scan ([`regrex_core::scan_detailed`]).
    pub fn with_near_misses(mut self, table: &Table, near_misses: &[NearMiss]) -> Self {
        self.near_misses = near_misses
            .iter()
            .map(|m| NearMissJson::new(table, m))
            .collect();
        self.near_misses
            .sort_by_key(|m| std::cmp::Reverse(m.matched_rows));
        self
    }

    /// Keeps in [`ScanReport::not_found`] only the given columns, when the
    /// scan was limited to them.
    ///
    /// Names are compared as written: give the table's own names (see
    /// [`ScanReport::with_requested`]).
    pub fn only_columns(mut self, columns: &[String]) -> Self {
        self.not_found.retain(|m| columns.contains(&m.column));
        self.near_misses.retain(|m| columns.contains(&m.column));
        self.trends.retain(|t| columns.contains(&t.column));
        self.rules.retain(|r| columns.contains(&r.column));
        self
    }

    /// When the scan was limited to `columns` (the table's own names), keeps
    /// only what is about them, as [`ScanReport::only_columns`], and says
    /// which of them are not searched for a formula and why.
    pub fn with_requested(self, table: &Table, columns: &[String]) -> Self {
        let mut report = self.only_columns(columns);
        report.not_searched = columns
            .iter()
            .filter_map(|name| table.names.iter().position(|n| n == name))
            .filter_map(|c| NotSearchedJson::new(table, c))
            .collect();
        for n in &mut report.not_searched {
            if n.reason == "constant" {
                continue;
            }
            if report.rules.iter().any(|r| r.column == n.column) {
                n.note.push_str("; the rule that sets it is under rules");
            } else {
                n.note
                    .push_str(", and no rule on the other columns was found to set it");
            }
        }
        report
    }

    /// Pretty-printed JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report is serializable")
    }

    /// A Mermaid flowchart: an arrow from each input to each derived column,
    /// labelled with the formula.
    pub fn to_mermaid(&self) -> String {
        let id = |name: &str| {
            let i = self.columns.iter().position(|c| c == name).unwrap_or(0);
            format!("c{i}")
        };
        let mut s = String::from("```mermaid\nflowchart LR\n");
        for (i, name) in self.columns.iter().enumerate() {
            let _ = writeln!(s, "  c{i}[\"{}\"]", name.replace('"', "'"));
        }
        for d in &self.derived {
            let label = format!("{} = {}", d.column, d.formula).replace('"', "'");
            for input in &d.inputs {
                let _ = writeln!(s, "  {} -->|\"{label}\"| {}", id(input), id(&d.column));
            }
        }
        s.push_str("```\n");
        s
    }

    /// The text relations, for [`ScanReport::to_text`].
    fn text_relations_text(&self) -> String {
        let mut s = String::new();
        if !self.text_relations.is_empty() {
            let _ = writeln!(s, "\nText relations:");
            for r in &self.text_relations {
                let rows = if r.matched_rows == r.checked_rows {
                    String::new()
                } else {
                    format!(" ({}/{} rows)", r.matched_rows, r.checked_rows)
                };
                let _ = writeln!(s, "  {} = {}{rows}", r.column, r.formula);
            }
        }
        s
    }

    /// Plain-text table for terminals.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "{}: {} {}, {} numeric columns",
            self.file,
            self.rows,
            if self.rows == 1 { "row" } else { "rows" },
            self.columns.len() - self.category_columns.len()
        );
        if !self.category_columns.is_empty() {
            let _ = writeln!(
                s,
                "Text read as categories: {}",
                self.category_columns.join(", ")
            );
        }
        if self.lines_above_header > 0 {
            let _ = writeln!(
                s,
                "Lines above the header left out: {}",
                self.lines_above_header
            );
        }
        if self.total_row_left_out {
            let _ = writeln!(
                s,
                "Last row left out: a summary of the rows above (totals or averages)"
            );
        }
        if let (Some(read), Some(first)) = (&self.sheet_read, self.sheets.first()) {
            let (part, _) = crate::part_words(&self.file);
            let _ = writeln!(
                s,
                "Read the {part} {read}: {first} has fewer than two numeric columns."
            );
        }
        if !self.ignored_columns.is_empty() {
            let _ = writeln!(s, "Ignored: {}", self.ignored_columns.join(", "));
        }
        if self.second_header_line {
            let _ = writeln!(s, "Header on two lines: the names join them");
        }
        if self.lines_below_data > 0 {
            let _ = writeln!(
                s,
                "Notes below the data left out: {}",
                self.lines_below_data
            );
        }
        if let Some(first) = self.rows_with_extra_cells.first() {
            let n = self.rows_with_extra_cells.len();
            let rows = if n == 1 {
                format!("row {first} has")
            } else if n >= 100 {
                format!("100 or more rows (row {first} first) have")
            } else {
                format!("{n} rows (row {first} first) have")
            };
            let _ = writeln!(
                s,
                "Warning: {rows} more cells than there are column names; the extra cells are left out. A comma inside a value (1,234.50) needs the value in quotes, or the cells after it move"
            );
        }
        if self.header_rows_left_out > 0 {
            let _ = writeln!(
                s,
                "Rows that repeat the header left out: {}",
                self.header_rows_left_out
            );
        }
        if !self.formulas_without_values.is_empty() {
            let _ = writeln!(
                s,
                "Formulas with no saved values (open and save the file in Excel or LibreOffice to read their values):"
            );
            for f in &self.formulas_without_values {
                let _ = writeln!(s, "  {} = {}", f.column, f.formula);
            }
        }
        if !self.sheets.is_empty() {
            let sheets: Vec<String> = self
                .sheets
                .iter()
                .map(|n| {
                    if self.sheet.as_ref() == Some(n) {
                        format!("{n} (read)")
                    } else {
                        n.clone()
                    }
                })
                .collect();
            let (_, parts) = crate::part_words(&self.file);
            let _ = writeln!(
                s,
                "{parts}: {}. Pick another with --sheet.",
                sheets.join(", ")
            );
        }
        // Columns of formulas with no values are told about above.
        let skipped: Vec<&str> = self
            .skipped_columns
            .iter()
            .map(String::as_str)
            .filter(|c| !self.formulas_without_values.iter().any(|f| f.column == *c))
            .collect();
        if !skipped.is_empty() {
            let _ = writeln!(s, "Skipped (free text): {}", skipped.join(", "));
        }
        if let Some(t) = self.tolerance {
            let _ = writeln!(
                s,
                "Rows match when within {}% of the value",
                crate::report::percent(t)
            );
        }
        let summary = self.structure.summary();
        if !summary.is_empty() {
            let _ = writeln!(s, "{summary}");
        }
        if let Some(q) = &self.quick {
            let _ = writeln!(
                s,
                "Quick scan: every column searched on {} of {} rows, formulas confirmed on all rows.",
                q.sample_rows, self.rows
            );
            if !q.not_searched.is_empty() {
                let _ = writeln!(
                    s,
                    "Not searched on all rows (no formula on the sample): {}",
                    q.not_searched.join(", ")
                );
            }
            if !q.dropped.is_empty() {
                let _ = writeln!(
                    s,
                    "Found on the sample but not on all rows: {}",
                    q.dropped.join("; ")
                );
            }
        }
        if !self.converted_columns.is_empty() {
            let list: Vec<String> = self
                .converted_columns
                .iter()
                .map(|c| format!("{} ({})", c.column, c.read_as))
                .collect();
            let _ = writeln!(s, "Read as numbers: {}", list.join(", "));
        }
        let _ = writeln!(s);
        if self.derived.is_empty() && self.rows < 4 {
            let _ = writeln!(
                s,
                "No derived columns found: a formula needs at least 4 rows to be told from chance."
            );
            return s;
        } else if self.derived.is_empty() {
            // A column set by a rule is found, just not by a formula.
            if self.rules.is_empty() && self.text_relations.is_empty() {
                let _ = writeln!(s, "No derived columns found.");
            } else {
                let _ = writeln!(s, "No formulas found.");
            }
            s += &self.text_relations_text();
            s += &self.rules_text();
            s += &self.offsets_text();
            s += &self.near_misses_text();
            s += &self.trends_text();
            return s;
        }
        let (copies, main): (Vec<&DerivedJson>, Vec<&DerivedJson>) =
            self.derived.iter().partition(|d| d.copy_of.is_some());
        if main.is_empty() {
            let _ = writeln!(s, "No derived columns found other than copies.");
        }
        let width = main
            .iter()
            .map(|d| d.column.chars().count())
            .max()
            .unwrap_or(0);
        let fwidth = main
            .iter()
            .filter(|d| d.regime.is_none())
            .map(|d| d.formula.chars().count())
            .max()
            .unwrap_or(0);
        for d in main {
            if let Some(g) = &d.regime {
                // One line per piece: `  Clothoid  1 / (c0 + c1 * pk), ...`.
                let _ = write!(
                    s,
                    "  {:<width$} = by {}   {}/{} rows{}",
                    d.column,
                    g.column,
                    d.matched_rows,
                    d.checked_rows,
                    d.caveat_text()
                );
                let lw = g
                    .pieces
                    .iter()
                    .map(|p| p.value.chars().count())
                    .max()
                    .unwrap_or(0);
                for p in &g.pieces {
                    let runs = p.runs.map(|n| format!(", {n} runs")).unwrap_or_default();
                    let _ = write!(
                        s,
                        "\n  {:width$}     {:<lw$}  {}   ({}/{} rows{runs})",
                        "", p.value, p.formula, p.matched_rows, p.rows
                    );
                }
                let _ = writeln!(s);
                continue;
            }
            let _ = write!(
                s,
                "  {:<width$} = {:<fwidth$}   {}/{} rows{}",
                d.column,
                d.formula,
                d.matched_rows,
                d.checked_rows,
                d.caveat_text()
            );
            let mut known = d
                .known
                .as_ref()
                .map(|k| format!("\n  {:width$}   {}", "", k.summary()))
                .unwrap_or_default();
            if let Some(w) = &d.when {
                let about = if d.within.is_some() { "about " } else { "" };
                let _ = write!(known, "\n  {:width$}   that is: {about}{}", "", w.text());
            }
            if let Some(dates) = &d.with_dates {
                let _ = write!(
                    known,
                    "\n  {:width$}   with dates: {} = {dates}",
                    "", d.column
                );
            }
            for o in d.other.iter().chain(&d.more_formulas) {
                let _ = write!(known, "\n  {:width$}   other rows: {}", "", o.summary());
            }
            if !d.equivalent.is_empty() {
                let forms: Vec<String> = d
                    .equivalent
                    .iter()
                    .map(|e| format!("{} = {}", e.column, e.formula))
                    .collect();
                let _ = write!(known, "\n  {:width$}   also: {}", "", forms.join(", "));
            }
            // Dates and times as the file writes them, not as minutes or days.
            let read_as = self
                .converted_columns
                .iter()
                .find(|c| c.column == d.column)
                .map(|c| c.read_as.as_str());
            let value = |v: f64| {
                read_as
                    .and_then(|how| crate::cells::written_as_read(v, how))
                    .unwrap_or_else(|| format_number(v))
            };
            let why = |x: &ExceptionJson| {
                x.diagnosis
                    .as_ref()
                    .map(|m| format!(" ({})", m.description))
                    .unwrap_or_default()
            };
            if let [only] = d.exceptions.as_slice() {
                let _ = writeln!(
                    s,
                    "   exception: row {} is {}, formula gives {}{}",
                    only.row,
                    value(only.actual),
                    value(only.expected),
                    why(only)
                );
                if !known.is_empty() {
                    let _ = writeln!(s, "{}", known.trim_start_matches('\n'));
                }
                continue;
            }
            // Rows that follow the other formula are not exceptions to report.
            let wrong: Vec<usize> = d
                .exception_rows
                .iter()
                .copied()
                .filter(|&r| !d.in_other_formula(r))
                .collect();
            if !wrong.is_empty() {
                let shown: Vec<String> = wrong.iter().take(10).map(|r| r.to_string()).collect();
                let more = wrong.len().saturating_sub(10);
                let _ = write!(s, "   exceptions: row {}", shown.join(", "));
                if more > 0 {
                    let _ = write!(s, " and {more} more");
                }
                if let Some(line) = d.off_by_text() {
                    let _ = write!(s, "\n      {line}");
                }
                // Explain the first few, when there is something to say.
                for x in d
                    .exceptions
                    .iter()
                    .filter(|x| {
                        x.diagnosis
                            .as_ref()
                            .is_some_and(|m| m.kind != "other_formula")
                    })
                    .take(5)
                {
                    let _ = write!(
                        s,
                        "\n      row {}: {} instead of {}{}",
                        x.row,
                        value(x.actual),
                        value(x.expected),
                        why(x)
                    );
                }
            }
            let _ = writeln!(s, "{known}");
        }
        if !copies.is_empty() {
            let _ = writeln!(s, "\nCopies of other columns:");
            s += &copies_text(&copies);
        }
        s += &self.text_relations_text();
        s += &self.rules_text();
        if !self.placeholders.is_empty() {
            let _ = writeln!(s, "\nPlaceholders for missing values:");
            for p in &self.placeholders {
                let _ = writeln!(s, "  {}", p.text());
            }
        }
        s += &self.offsets_text();
        s += &self.near_misses_text();
        s += &self.trends_text();
        s
    }

    /// The sums with an amount of a few values, or nothing.
    fn offsets_text(&self) -> String {
        if self.offsets.is_empty() {
            return String::new();
        }
        let mut s = String::from("\nSums plus one of a few amounts (a fee, a surcharge):\n");
        for o in &self.offsets {
            let _ = writeln!(s, "  {}", o.text());
        }
        s
    }

    /// The rules that set flags and categories, and the columns asked for
    /// that are not searched, or nothing.
    fn rules_text(&self) -> String {
        let mut s = String::new();
        if !self.rules.is_empty() {
            let _ = writeln!(s, "\nFlags and categories set by a rule:");
            for r in &self.rules {
                let _ = writeln!(s, "  {}", r.text());
            }
        }
        for n in &self.not_searched {
            if !self.rules.iter().any(|r| r.column == n.column) {
                let _ = writeln!(s, "\nNot searched: {}.", n.note);
            }
        }
        if !self.unrelated.is_empty() {
            const SHOWN: usize = 10;
            let mut names = self.unrelated[..self.unrelated.len().min(SHOWN)].join(", ");
            if self.unrelated.len() > SHOWN {
                let _ = write!(names, " and {} more", self.unrelated.len() - SHOWN);
            }
            let _ = writeln!(
                s,
                "\nNot searched: {} {} that no other column follows, on a table this wide ({names}).",
                self.unrelated.len(),
                if self.unrelated.len() == 1 { "column" } else { "columns" },
            );
        }
        s
    }

    /// The trends, one per line, or nothing when there are none.
    fn trends_text(&self) -> String {
        if self.trends.is_empty() {
            return String::new();
        }
        let mut s = String::from("\nTrends (approximate, not formulas):\n");
        for t in &self.trends {
            let _ = writeln!(s, "  {}", t.text());
        }
        s
    }

    /// The near misses, one per line, or nothing when there are none.
    fn near_misses_text(&self) -> String {
        if self.near_misses.is_empty() {
            return String::new();
        }
        let mut s = String::from("\nAlmost (not reported, worth a look):\n");
        for m in &self.near_misses {
            let _ = writeln!(s, "  {}", m.summary());
        }
        s
    }
}

/// One line per copied column: `a = b = c`, then the shifted or scaled
/// copies, `d = a + 1, e = a + 2`.
fn copies_text(copies: &[&DerivedJson]) -> String {
    let mut originals: Vec<&str> = Vec::new();
    for d in copies {
        let original = d.copy_of.as_deref().unwrap_or_default();
        if !originals.contains(&original) {
            originals.push(original);
        }
    }
    let differ = |d: &DerivedJson| {
        if d.exception_rows.is_empty() {
            String::new()
        } else {
            format!(" ({}/{} rows)", d.matched_rows, d.checked_rows)
        }
    };
    let mut s = String::new();
    for original in originals {
        let group = copies
            .iter()
            .filter(|d| d.copy_of.as_deref() == Some(original));
        let (same, changed): (Vec<&&DerivedJson>, Vec<&&DerivedJson>) =
            group.partition(|d| d.formula == original);
        let mut parts: Vec<String> = Vec::new();
        if !same.is_empty() {
            let mut line = original.to_string();
            for d in same {
                let _ = write!(line, " = {}{}", d.column, differ(d));
            }
            parts.push(line);
        }
        parts.extend(
            changed
                .iter()
                .map(|d| format!("{} = {}{}", d.column, d.formula, differ(d))),
        );
        let _ = writeln!(s, "  {}", parts.join(", "));
        for d in &changed {
            if let Some(known) = &d.known {
                let _ = writeln!(s, "    {}: {}", d.column, known.summary());
            }
            if let Some(dates) = &d.with_dates {
                let _ = writeln!(s, "    with dates: {} = {dates}", d.column);
            }
        }
    }
    s
}

/// Candidate formulas for one column, see [`regrex_core::search()`].
#[derive(Debug, Clone, Serialize)]
pub struct FitReport {
    /// Version of this format, see [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The column explained.
    pub target: String,
    /// Columns used as inputs.
    pub inputs: Vec<String>,
    /// Rows used (rows with missing values are left out).
    pub rows: usize,
    /// How the formulas are ranked: `r2` (squared error, the default) or
    /// `within_1pct` (share of rows within 1 %, for positive values that
    /// span several orders of magnitude, such as periods of planets from
    /// hours to centuries, where the largest values and the outliers decide
    /// the squared error).
    pub ranked_by: &'static str,
    /// Formulas, best first.
    pub candidates: Vec<CandidateJson>,
    /// The rule that sets the column from the inputs, when it takes a few
    /// values set by conditions (`4.99 when subtotal < 50, else 0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleJson>,
}

/// One formula in a [`FitReport`].
#[derive(Debug, Clone, Serialize)]
pub struct CandidateJson {
    /// The formula, using column names.
    pub formula: String,
    /// Weighted complexity.
    pub complexity: usize,
    /// Mean squared error.
    pub mse: f64,
    /// Coefficient of determination.
    pub r2: f64,
    /// Largest absolute error.
    pub max_abs_error: f64,
    /// Whether the formula is exact (up to floating point error).
    pub exact: bool,
    /// Share of rows (0 to 1) the formula reproduces within 1 %.
    pub within_1pct: f64,
    /// The well-known formula this is, if it is one.
    pub known: Option<KnownJson>,
}

impl FitReport {
    /// Builds the report for candidate formulas of `target`.
    pub fn new(target: &str, inputs: &[String], rows: usize, found: &[Candidate]) -> Self {
        FitReport {
            schema_version: SCHEMA_VERSION,
            target: target.to_string(),
            inputs: inputs.to_vec(),
            rows,
            ranked_by: "r2",
            rule: None,
            candidates: found
                .iter()
                .map(|c| CandidateJson {
                    formula: c.expr.display_with(inputs).to_string(),
                    complexity: c.complexity,
                    mse: c.mse,
                    r2: c.r2,
                    max_abs_error: c.max_abs_error,
                    exact: c.exact,
                    within_1pct: c.within_1pct,
                    known: known_candidate(&c.expr, inputs, target),
                })
                .collect(),
        }
    }

    /// Says that the candidates are ranked by the share of rows they
    /// reproduce within 1 % (see [`regrex_core::SearchConfig::relative`]).
    pub fn ranked_within_1pct(mut self, relative: bool) -> Self {
        if relative {
            self.ranked_by = "within_1pct";
        }
        self
    }

    /// Pretty-printed JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report is serializable")
    }

    /// Plain-text table for terminals.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "{} from {} ({} rows)\n",
            self.target,
            self.inputs.join(", "),
            self.rows
        );
        if let Some(r) = &self.rule {
            let _ = writeln!(
                s,
                "  Set by a rule: {} = {}   {}/{} rows\n",
                r.column, r.rule, r.matched_rows, r.checked_rows
            );
        }
        if self.ranked_by == "within_1pct" {
            let _ = writeln!(
                s,
                "  {} spans several orders of magnitude: ranked by the rows within 1 %, not by R²\n",
                self.target
            );
        }
        let _ = writeln!(
            s,
            "  {:>10}  {:>10}  {:>9}  formula",
            "complexity", "R²", "within 1%"
        );
        for c in &self.candidates {
            let mark = if c.exact { "  (exact)" } else { "" };
            let known = c
                .known
                .as_ref()
                .map(|k| format!("  [{}]", k.summary()))
                .unwrap_or_default();
            let _ = writeln!(
                s,
                "  {:>10}  {:>10.6}  {:>8.0}%  {} = {}{mark}{known}",
                c.complexity,
                c.r2,
                100.0 * c.within_1pct,
                self.target,
                c.formula
            );
        }
        s
    }
}

/// A share written as a percentage without useless decimals: `0.05` is
/// `5`, `0.005` is `0.5`.
pub(crate) fn percent(share: f64) -> String {
    regrex_core::expr::format_number(share * 100.0)
}

/// `+0.5` or `-1`.
fn signed(v: f64) -> String {
    if v > 0.0 {
        format!("+{}", format_number(v))
    } else {
        format_number(v)
    }
}
