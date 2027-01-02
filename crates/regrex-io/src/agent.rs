//! A scan report for AI agents.
//!
//! The [`ScanReport`](crate::report::ScanReport) is written for a person:
//! the formulas found and a few exceptions. An agent that reads the result
//! (through MCP or `regrex scan --agent`) can judge more: whether a formula
//! makes sense for what the columns hold, whether two near misses together
//! explain a column, which rows to search again. [`AgentReport`] gives it
//! what it needs to do that without searching again, in compact JSON:
//! every column with what it holds and whether it was searched, each
//! formula with its errors, the formulas the scan came close to accepting,
//! and the columns left unexplained with the inputs tried.
//!
//! Everything in it is computed by Regrex; deciding whether a formula is
//! plausible is left to the reader.

use crate::report::{
    DerivedJson, NearMissJson, QuickJson, RangeJson, StructureJson, TextRelationJson, WhenJson,
};
use crate::Loaded;
use regrex_core::{find_copies, inputs_tried_all, DerivedColumn, NearMiss, ScanConfig, Table};
use serde::Serialize;

/// Version of the agent report format. Fields may be added; existing ones
/// keep their meaning.
pub const AGENT_SCHEMA_VERSION: u32 = 1;

/// Rows listed in each row list of an [`AgentReport`]; the full count is
/// given beside it.
pub const MAX_ROWS: usize = 10;

/// Different values counted per column, at most.
pub const MAX_DISTINCT: usize = 1000;

/// A scan result for AI agents, see the [module](self) documentation.
#[derive(Debug, Clone, Serialize)]
pub struct AgentReport {
    /// Version of this format, see [`AGENT_SCHEMA_VERSION`].
    pub agent_schema_version: u32,
    /// The file scanned.
    pub file: String,
    /// Data rows.
    pub rows: usize,
    /// Lines above the header of a CSV file that were left out (a title,
    /// a date); absent when there were none. Row numbers count from the
    /// first row after the header.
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
    /// Every column of the file, in order.
    pub columns: Vec<AgentColumn>,
    /// How the table is laid out: groups, order and what each column is
    /// for, as in the scan report.
    pub structure: StructureJson,
    /// Relations between text columns, as in the scan report.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text_relations: Vec<TextRelationJson>,
    /// Flags and categories set by a condition on other columns, as in
    /// the scan report.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<crate::report::RuleJson>,
    /// Values written where a measurement is missing (`0`, `-999`): wrong
    /// rows whatever the column holds.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub placeholders: Vec<crate::report::PlaceholderJson>,
    /// When a second file was given, how its rows were matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<crate::JoinedJson>,
    /// For a quick scan, what was searched on a sample only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quick: Option<QuickJson>,
    /// The relative tolerance rows were matched with, as in the scan report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
    /// Columns computed from others.
    pub found: Vec<AgentFormula>,
    /// Formulas found but not reported, most rows matched first.
    pub near_misses: Vec<AgentNearMiss>,
    /// Columns searched without a formula, with the inputs tried.
    pub unexplained: Vec<AgentUnexplained>,
    /// For measurement columns with no formula, the best simple
    /// approximate relation, when it explains much of the column on
    /// held-out rows. Not a formula.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trends: Vec<crate::report::TrendJson>,
    /// Columns with no formula that are a sum of other columns plus one of
    /// a few amounts (a fee, a surcharge): `total = fare + tip + tolls +
    /// one of 0.5, 0.8 … 4.3`. Not a formula: what sets the amount isn't
    /// in the table.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub offsets: Vec<crate::report::OffsetJson>,
    /// How to read this report, in a few sentences.
    pub notes: Vec<&'static str>,
}

/// One column of the file.
#[derive(Debug, Clone, Serialize)]
pub struct AgentColumn {
    /// Its name.
    pub name: String,
    /// `number` (read as numbers, maybe converted, see `read_as`) or `text`.
    pub kind: &'static str,
    /// How its cells were read when they are not plain numbers, such as
    /// `times as minutes`.
    pub read_as: Option<String>,
    /// Different values, counted up to 1000.
    pub distinct: usize,
    /// Empty or missing cells.
    pub missing: usize,
    /// Smallest and largest values, for numbers.
    pub min: Option<f64>,
    /// See `min`.
    pub max: Option<f64>,
    /// `min` and `max` as the file writes them, for dates and times read
    /// as numbers (`2019-02-28 23:29:03`), so they need no converting back
    /// (#668).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_as_written: Option<String>,
    /// See `min_as_written`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_as_written: Option<String>,
    /// Whether every value is larger than the one before (a row number, an
    /// ID or a distance along a line).
    pub increasing: bool,
    /// Whether the scan looked for a formula for it.
    pub searched: bool,
    /// Why not, when it was not: `text`, `constant`, `flag` (two values),
    /// `copy` (the same values as another column, see `found`),
    /// `not_requested` or, in a quick scan, `not_on_sample` (no formula on
    /// the sample, so not searched on all rows).
    pub not_searched: Option<&'static str>,
}

/// A formula found for a column.
#[derive(Debug, Clone, Serialize)]
pub struct AgentFormula {
    /// The column.
    pub column: String,
    /// Its formula, with column names.
    pub formula: String,
    /// The formula written with dates, when it uses date columns (see
    /// [`crate::report::DerivedJson::with_dates`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with_dates: Option<String>,
    /// Columns it uses.
    pub inputs: Vec<String>,
    /// Size of the formula.
    pub complexity: usize,
    /// Rows it matches, within the column's rounding.
    pub matched_rows: usize,
    /// Rows checked (with no missing value).
    pub checked_rows: usize,
    /// Whether it gives the exact values (up to floating point error) on
    /// every matched row, rather than values within rounding.
    pub exact: bool,
    /// Largest absolute difference between the column and the formula on
    /// the matched rows.
    pub max_error: f64,
    /// Median absolute difference on the matched rows.
    pub median_error: f64,
    /// How sure the formula is: `sure`, `likely` or `doubtful`, and why.
    pub confidence: &'static str,
    /// Why, such as `holds on all 1000 rows` or `2 fitted constants on 40
    /// rows`.
    pub confidence_reasons: Vec<String>,
    /// When the column is a copy of another one, that column.
    pub copy_of: Option<String>,
    /// The id of the library formula it is, such as `tax_amount`.
    pub known: Option<String>,
    /// A second formula for some of the other rows, and the rule that tells
    /// them apart, if any.
    pub other: Option<AgentOther>,
    /// Further formulas for the rows that follow neither (a third tax
    /// rate), with `--max-formulas` above 2.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<AgentOther>,
    /// The values of each input, then of the column, on the rows it
    /// matches: outside them a new value is an extrapolation.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checked_range: Vec<RangeJson>,
    /// When the formula is a product with a 0/1 column, the formula where
    /// that column is 1 (it is 0 elsewhere).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenJson>,
    /// Rows that follow neither formula.
    pub wrong_count: usize,
    /// The first of them (1 = first row after the header), with what is
    /// likely wrong when Regrex could reproduce the mistake.
    pub wrong: Vec<AgentWrongRow>,
    /// The same relation solved for its other columns, as `m = target / (g
    /// * z)`; those columns are not listed apart.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub equivalent: Vec<String>,
}

/// The second formula of a column, see [`AgentFormula::other`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentOther {
    /// The formula, with column names.
    pub formula: String,
    /// Rows that follow it.
    pub rows: usize,
    /// The rule on another column that picks them out, if any.
    pub when: Option<String>,
}

fn agent_other(o: crate::report::OtherJson) -> AgentOther {
    AgentOther {
        formula: o.formula,
        rows: o.rows.len(),
        when: o.split.map(|s| s.rule),
    }
}

/// A row that breaks a formula.
#[derive(Debug, Clone, Serialize)]
pub struct AgentWrongRow {
    /// The row, 1 = first row after the header.
    pub row: usize,
    /// The value in the file.
    pub actual: Option<f64>,
    /// What the formula gives.
    pub expected: Option<f64>,
    /// The mistake that reproduces it exactly, if one does, such as `used
    /// 0.1 instead of 0.21`.
    pub likely: Option<String>,
    /// For a formula per value of a regime column, the value of this row
    /// (`Circular`), whose piece it breaks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub piece: Option<String>,
    /// For ordered data, where the row is: its group and its value of the
    /// order column (`line = L2, chainage = 1520`). Row numbers follow the
    /// file, which need not be sorted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A formula found but not reported, see [`NearMissJson`].
#[derive(Debug, Clone, Serialize)]
pub struct AgentNearMiss {
    /// The column.
    pub column: String,
    /// The formula, with column names.
    pub formula: String,
    /// Rows it matches.
    pub matched_rows: usize,
    /// Rows it was checked on.
    pub checked_rows: usize,
    /// Why it was not reported: `coverage`, `usual_value`,
    /// `no_split_rule` or `other_values` (see the JSON report docs).
    pub reason: String,
    /// The reason in words.
    pub reason_text: String,
    /// The rule on another column that picks out the rows where it holds.
    pub holds_when: Option<String>,
    /// The regime it was searched within, if any.
    pub regime: Option<String>,
    /// Rows checked where it fails.
    pub missed_count: usize,
    /// The first of them.
    pub missed_rows: Vec<usize>,
}

/// A column searched without finding a formula.
#[derive(Debug, Clone, Serialize)]
pub struct AgentUnexplained {
    /// The column.
    pub column: String,
    /// The columns tried as its inputs; a formula over others cannot have
    /// been found.
    pub inputs_tried: Vec<String>,
}

impl AgentReport {
    /// The report for a scan of `loaded` that found `derived` and
    /// `near_misses`. `columns` are the columns the scan was limited to,
    /// or empty when it checked them all.
    pub fn new(
        file: &str,
        loaded: &Loaded,
        derived: &[DerivedColumn],
        near_misses: &[NearMiss],
        columns: &[String],
    ) -> Self {
        Self::new_stopped(file, loaded, derived, near_misses, columns, &[])
    }

    /// [`AgentReport::new`] for a scan cut short by a time limit or a
    /// cancel: the `stopped` columns, listed in `partial`, are left out of
    /// `unexplained`.
    pub fn new_stopped(
        file: &str,
        loaded: &Loaded,
        derived: &[DerivedColumn],
        near_misses: &[NearMiss],
        columns: &[String],
        stopped: &[usize],
    ) -> Self {
        let table = &loaded.table;
        let config = ScanConfig::default();
        // Each relation shown for the column it computes (#456).
        let derived = &regrex_core::solved_for_their_columns(table, derived, &config);
        let copies = find_copies(table, &config);
        let requested = |name: &str| columns.is_empty() || columns.iter().any(|c| c == name);
        let out_columns = agent_columns(loaded, &copies, columns);
        let context = RowContext::new(table);
        let found = crate::report::relations(table, derived)
            .into_iter()
            .map(|(i, forms)| AgentFormula {
                equivalent: forms
                    .into_iter()
                    .map(|e| format!("{} = {}", e.column, e.formula))
                    .collect(),
                with_dates: crate::dates::with_dates(loaded, &derived[i]),
                ..formula(table, &derived[i], derived, &context)
            })
            .collect();
        let mut misses: Vec<AgentNearMiss> = near_misses
            .iter()
            .map(|m| {
                let j = NearMissJson::new(table, m);
                AgentNearMiss {
                    column: j.column,
                    formula: j.formula,
                    matched_rows: j.matched_rows,
                    checked_rows: j.checked_rows,
                    reason: j.reason,
                    reason_text: j.reason_text,
                    holds_when: j.holds_when.map(|s| s.rule),
                    regime: j.regime,
                    missed_count: j.missed_count,
                    missed_rows: j.missed_rows.into_iter().take(MAX_ROWS).collect(),
                }
            })
            .collect();
        misses.sort_by_key(|m| std::cmp::Reverse(m.matched_rows));
        let targets: Vec<usize> = (0..table.columns.len())
            .filter(|&c| requested(&table.names[c]) && !derived.iter().any(|d| d.target == c))
            .filter(|c| !stopped.contains(c))
            .collect();
        let tried = inputs_tried_all(table, &targets, &config, &copies);
        let unexplained = targets
            .iter()
            .zip(tried)
            .filter(|(_, inputs)| !inputs.is_empty())
            .map(|(&c, inputs)| AgentUnexplained {
                column: table.names[c].clone(),
                inputs_tried: inputs.iter().map(|&i| table.names[i].clone()).collect(),
            })
            .collect();
        let profile = regrex_core::profile(table);
        AgentReport {
            agent_schema_version: AGENT_SCHEMA_VERSION,
            file: file.to_string(),
            rows: table.n_rows(),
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
            columns: out_columns,
            structure: StructureJson::with_profile(table, &profile),
            text_relations: TextRelationJson::all(loaded),
            rules: crate::report::RuleJson::all(table),
            placeholders: crate::report::PlaceholderJson::with_profile(table, &profile),
            joined: None,
            quick: None,
            tolerance: None,
            found,
            near_misses: misses,
            unexplained,
            trends: crate::report::TrendJson::all(table, derived)
                .into_iter()
                .filter(|t| requested(&t.column))
                .collect(),
            offsets: regrex_core::offsets::offsets(table, derived, &unrelated_columns(table))
                .iter()
                .map(|o| crate::report::OffsetJson::new(table, o))
                .filter(|o| requested(&o.column))
                .collect(),
            notes: {
                let mut notes = NOTES.to_vec();
                if table.n_rows() < 4 {
                    notes.insert(0, FEW_ROWS_NOTE);
                }
                notes
            },
        }
    }

    /// Adds how the rows of a second file were matched.
    pub fn with_join(mut self, joined: Option<&crate::JoinedJson>) -> Self {
        self.joined = joined.cloned();
        self
    }

    /// Records the relative tolerance rows were matched with, if one was
    /// given, and says so in the notes.
    pub fn with_tolerance(mut self, tolerance: Option<f64>) -> Self {
        if tolerance.is_some() {
            self.notes.push(TOLERANCE_NOTE);
        }
        self.tolerance = tolerance;
        self
    }

    /// Adds what a quick scan left out: the columns not searched on all
    /// rows are not listed as unexplained, and their `not_searched` is
    /// `not_on_sample`.
    pub fn with_quick(mut self, table: &Table, q: &regrex_core::QuickScan) -> Self {
        let quick = QuickJson::new(table, q);
        self.unexplained
            .retain(|u| !quick.not_searched.contains(&u.column));
        for c in &mut self.columns {
            if quick.not_searched.contains(&c.name) {
                c.searched = false;
                c.not_searched = Some("not_on_sample");
            }
        }
        self.quick = Some(quick);
        self
    }

    /// Compact JSON, on one line.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("report is serializable")
    }
}

/// What each column of `loaded` holds and whether a scan of `columns`
/// (all of them when empty) searches it; `copies` is from
/// [`find_copies`].
pub(crate) fn agent_columns(
    loaded: &Loaded,
    copies: &[Option<DerivedColumn>],
    columns: &[String],
) -> Vec<AgentColumn> {
    let table = &loaded.table;
    let requested = |name: &str| columns.is_empty() || columns.iter().any(|c| c == name);
    let mut out_columns = Vec::with_capacity(loaded.header.len());
    for (i, header) in loaded.header.iter().enumerate() {
        // A column ignored on request is left out of the list.
        let bare = crate::one_line(regrex_core::units::split_header(header).0);
        if loaded
            .ignored
            .iter()
            .any(|n| n.eq_ignore_ascii_case(header) || n.eq_ignore_ascii_case(&bare))
        {
            continue;
        }
        // Text read as categories is still text for the agent.
        let numeric = table
            .names
            .iter()
            .position(|n| n == header || bare == *n)
            .filter(|&c| !table.is_category(c));
        out_columns.push(match numeric {
            Some(c) => {
                let values = &table.columns[c];
                let finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
                let distinct = distinct_numbers(&finite);
                let not_searched = if copies[c].is_some() {
                    Some("copy")
                } else if distinct <= 1 {
                    Some("constant")
                } else if distinct == 2 {
                    Some("flag")
                } else if !requested(&table.names[c]) {
                    Some("not_requested")
                } else {
                    None
                };
                let read_as = loaded
                    .converted
                    .iter()
                    .find(|(h, _)| h == header)
                    .map(|(_, how)| how.clone());
                let min = finite.iter().copied().reduce(f64::min);
                let max = finite.iter().copied().reduce(f64::max);
                let written =
                    |v: Option<f64>| crate::cells::written_as_read(v?, read_as.as_deref()?);
                AgentColumn {
                    name: table.names[c].clone(),
                    kind: "number",
                    min_as_written: written(min),
                    max_as_written: written(max),
                    read_as,
                    distinct,
                    missing: values.len() - finite.len(),
                    min,
                    max,
                    increasing: finite.len() > 1 && finite.windows(2).all(|w| w[1] > w[0]),
                    searched: not_searched.is_none(),
                    not_searched,
                }
            }
            None => {
                let cells: Vec<&str> = loaded
                    .rows
                    .iter()
                    .map(|r| r.get(i).map_or("", |s| s.trim()))
                    .collect();
                let present: Vec<&str> = cells.iter().copied().filter(|s| !s.is_empty()).collect();
                let mut seen: Vec<&str> = Vec::new();
                for s in &present {
                    if seen.len() >= MAX_DISTINCT {
                        break;
                    }
                    if !seen.contains(s) {
                        seen.push(s);
                    }
                }
                AgentColumn {
                    name: header.clone(),
                    kind: "text",
                    read_as: None,
                    distinct: seen.len(),
                    missing: cells.len() - present.len(),
                    min: None,
                    max: None,
                    min_as_written: None,
                    max_as_written: None,
                    increasing: false,
                    searched: false,
                    not_searched: Some("text"),
                }
            }
        });
    }
    out_columns
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Added to [`AgentReport::notes`] when a tolerance was given.
const TOLERANCE_NOTE: &str = "tolerance is set: a row matches when the formula is within that share of its value, not only within the column's rounding. Formulas found this way are approximate laws of measured data; exceptions may be measurement or catalogue errors.";

/// First of [`AgentReport::notes`] when the table has under 4 rows.
const FEW_ROWS_NOTE: &str = "The table has fewer than 4 rows: no formula is reported on so few, as it could not be told from chance. Give more rows.";

/// [`AgentReport::notes`].
const NOTES: [&str; 5] = [
    "Rows are numbered from 1, the first row after the header. Row lists show the first 10; the *_count fields give how many there are.",
    "A formula is reported when it matches at least 90% of the checked rows within the column's rounding. near_misses are formulas that matched fewer rows, or only rows picked out by a rule on another column: they may be real rules of part of the data, or coincidences. Judge them by what the columns mean.",
    "Text columns get no formula. A text column with few distinct values may be the category that decides which formula a row follows. text_relations lists text columns set by another, and rules the flags and categories set by conditions on other columns (grade = A when total >= 90; ...): check_formula checks such a rule as written, and fill_table fills from it.",
    "unexplained lists the inputs tried for each column: a formula using other columns cannot have been found, so it may exist.",
    "trends are approximate relations of measured columns with no formula (r2_holdout: share of the variation explained on held-out rows; typical_error: median error, in the column's units). They are correlations, not rules: never treat them as formulas.",
];

/// Different values among `finite`, counting up to [`MAX_DISTINCT`].
fn distinct_numbers(finite: &[f64]) -> usize {
    let mut seen: Vec<f64> = Vec::new();
    for &v in finite {
        if seen.len() >= MAX_DISTINCT {
            break;
        }
        if !seen.contains(&v) {
            seen.push(v);
        }
    }
    seen.len()
}

/// Where each row sits in the table's order, to say where a wrong row is
/// and what the rows around it hold.
struct RowContext {
    profile: regrex_core::Profile,
    /// Rows sorted by group and order, and each row's place in that list.
    sorted: Vec<usize>,
    place: Vec<Option<usize>>,
    group: Vec<usize>,
}

/// Rows on each side looked at for the value a stretch holds.
const NEIGHBOURS: usize = 10;

impl RowContext {
    fn new(table: &Table) -> Self {
        let profile = regrex_core::profile(table);
        let sorted = profile.sorted_rows(table).unwrap_or_default();
        let mut place = vec![None; table.n_rows()];
        for (k, &r) in sorted.iter().enumerate() {
            place[r] = Some(k);
        }
        let group = profile.group_of_rows(table);
        RowContext {
            profile,
            sorted,
            place,
            group,
        }
    }

    /// `line = L2, chainage = 1520` for row `r` (0-based).
    fn at(&self, table: &Table, r: usize) -> Option<String> {
        let order = self.profile.order?;
        let mut parts: Vec<String> = self
            .profile
            .groups
            .iter()
            .map(|&g| format!("{} = {}", table.names[g], cell(table, g, r)))
            .collect();
        parts.push(format!(
            "{} = {}",
            table.names[order],
            cell(table, order, r)
        ));
        Some(parts.join(", "))
    }

    /// The most common value of column `y` on the rows next to `r` in the
    /// order, in the same group and with the same value of column `same`:
    /// what a stretch holds where row `r` breaks it.
    /// Rows in a row around `r` (same group, same value of `same` and of
    /// `y`), `r` included.
    fn stretch_len(&self, table: &Table, y: usize, same: usize, r: usize) -> usize {
        let Some(k) = self.place[r] else {
            return 1;
        };
        let alike = |o: usize| {
            self.group[o] == self.group[r]
                && table.columns[same][o] == table.columns[same][r]
                && table.columns[y][o] == table.columns[y][r]
        };
        let before = self.sorted[..k]
            .iter()
            .rev()
            .take_while(|&&o| alike(o))
            .count();
        let after = self.sorted[k + 1..]
            .iter()
            .take_while(|&&o| alike(o))
            .count();
        before + after + 1
    }

    fn stretch_value(&self, table: &Table, y: usize, same: usize, r: usize) -> Option<f64> {
        let k = self.place[r]?;
        let lo = k.saturating_sub(NEIGHBOURS);
        let hi = (k + NEIGHBOURS + 1).min(self.sorted.len());
        let key = table.columns[same][r];
        let mut values: Vec<f64> = self.sorted[lo..hi]
            .iter()
            .copied()
            .filter(|&o| o != r && self.group[o] == self.group[r])
            .filter(|&o| table.columns[same][o] == key)
            .map(|o| table.columns[y][o])
            .filter(|v| v.is_finite())
            .collect();
        values.sort_by(f64::total_cmp);
        let mut best: Option<(f64, usize)> = None;
        for chunk in values.chunk_by(|a, b| a == b) {
            if best.is_none_or(|(_, n)| chunk.len() > n) {
                best = Some((chunk[0], chunk.len()));
            }
        }
        best.map(|(v, _)| v)
    }
}

/// A cell written out: the label of a text category, or the number.
fn cell(table: &Table, c: usize, r: usize) -> String {
    let v = table.columns[c][r];
    table
        .label(c, v)
        .map(str::to_string)
        .unwrap_or_else(|| regrex_core::expr::format_number(v))
}

/// The piece of the regime formula of `d` that row `r` belongs to, and
/// what that piece gives for the row when it can be told.
fn piece_of(
    table: &Table,
    d: &DerivedColumn,
    r: usize,
    context: &RowContext,
) -> (Option<String>, Option<f64>, Option<String>) {
    let Some(g) = &d.regime else {
        return (None, None, None);
    };
    let value = table.columns[g.column][r];
    let Some(p) = g.pieces.iter().find(|p| p.value == value) else {
        return (Some(cell(table, g.column, r)), None, None);
    };
    let mut likely = None;
    let expected = if p.steps {
        None
    } else if p.per_run {
        // A value held along each stretch: the one around the row. When
        // the row holds it too, the stretch itself is the trouble: too
        // short to be one.
        let around = matches!(p.formula, regrex_core::Expr::Param(_))
            .then(|| context.stretch_value(table, d.target, g.column, r))
            .flatten();
        if around == Some(table.columns[d.target][r]) || around.is_none() {
            let n = context.stretch_len(table, d.target, g.column, r);
            likely = Some(format!(
                "a stretch of only {n} row{} of {}",
                if n == 1 { "" } else { "s" },
                p.label
            ));
            None
        } else {
            around
        }
    } else {
        let row: Vec<f64> = table.columns.iter().map(|c| c[r]).collect();
        Some(p.formula.eval_row(&row, &[])).filter(|v| v.is_finite())
    };
    (Some(p.label.clone()), expected, likely)
}

/// [`AgentFormula`] for `d`, found in the same scan as `all`.
fn formula(
    table: &Table,
    d: &DerivedColumn,
    all: &[DerivedColumn],
    context: &RowContext,
) -> AgentFormula {
    let json = DerivedJson::with_context(table, d, all);
    let y = &table.columns[d.target];
    let missed: std::collections::HashSet<usize> = d.exceptions.iter().copied().collect();
    let mut errors: Vec<f64> = Vec::new();
    let mut exact = true;
    for (r, &actual) in y.iter().enumerate() {
        if missed.contains(&r) || !actual.is_finite() {
            continue;
        }
        // The piece of a formula per category, or of a split, the row
        // follows.
        let Some(predicted) = crate::fill::formula_value(table, d, r) else {
            continue;
        };
        let error = (predicted - actual).abs();
        exact &= error <= 1e-9 * actual.abs().max(1.0);
        errors.push(error);
    }
    errors.sort_by(f64::total_cmp);
    // An approximate relation (a slope per stretch) has no value per row
    // to compare with, but its largest error is known.
    exact &= d.within.is_none();
    let max_error = errors
        .last()
        .copied()
        .unwrap_or(0.0)
        .max(d.within.unwrap_or(0.0));
    let median_error = errors.get(errors.len() / 2).copied().unwrap_or(0.0);
    let wrong_rows: Vec<usize> = json
        .exception_rows
        .iter()
        .copied()
        .filter(|&r| !json.in_other_formula(r))
        .collect();
    let finite = |v: f64| v.is_finite().then_some(v);
    let wrong = wrong_rows
        .iter()
        .take(MAX_ROWS)
        .map(|&r| {
            let detail = json.exceptions.iter().find(|x| x.row == r);
            // Rows are numbered from 1.
            let i = r - 1;
            let (piece, piece_expected, piece_likely) = piece_of(table, d, i, context);
            AgentWrongRow {
                row: r,
                actual: detail
                    .and_then(|x| finite(x.actual))
                    .or_else(|| finite(y[i])),
                expected: detail.and_then(|x| finite(x.expected)).or(piece_expected),
                likely: detail
                    .and_then(|x| x.diagnosis.as_ref())
                    .map(|m| m.description.clone())
                    .or(piece_likely),
                piece,
                at: if d.regime.is_some() || d.steps {
                    context.at(table, i)
                } else {
                    None
                },
            }
        })
        .collect();
    AgentFormula {
        column: json.column,
        formula: json.formula,
        with_dates: None,
        inputs: json.inputs,
        complexity: json.complexity,
        matched_rows: json.matched_rows,
        checked_rows: json.checked_rows,
        exact,
        max_error,
        median_error,
        confidence: json.confidence,
        confidence_reasons: json.confidence_reasons,
        copy_of: json.copy_of,
        known: json.known.map(|k| k.id),
        other: json.other.map(agent_other),
        more: json.more_formulas.into_iter().map(agent_other).collect(),
        checked_range: json.checked_range,
        when: json.when,
        wrong_count: wrong_rows.len(),
        wrong,
        equivalent: Vec::new(),
    }
}

/// The columns a very wide table leaves out of the search, by index (see
/// [`regrex_core::unrelated_columns`]).
fn unrelated_columns(table: &Table) -> Vec<usize> {
    let unrelated = regrex_core::unrelated_columns(table);
    (0..unrelated.len()).filter(|&c| unrelated[c]).collect()
}
