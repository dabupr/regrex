//! What a table holds, without searching for formulas.
//!
//! [`Description`] is what an AI agent reads before deciding what to scan:
//! every column with what it holds, how the table is laid out (groups, the
//! order of the rows, what each column is for) and the relations between
//! its text columns. It takes about as long as reading the file.

use crate::agent::{agent_columns, AgentColumn};
use crate::report::{ConvertedJson, StructureJson, TextRelationJson};
use crate::{JoinedJson, Loaded};
use regrex_core::{find_copies, ScanConfig};
use serde::Serialize;

/// Version of the description format. Fields may be added; existing ones
/// keep their meaning.
pub const DESCRIBE_SCHEMA_VERSION: u32 = 1;

/// What a table holds, see the [module](self) documentation.
#[derive(Debug, Clone, Serialize)]
pub struct Description {
    /// Version of this format, see [`DESCRIBE_SCHEMA_VERSION`].
    pub describe_schema_version: u32,
    /// The file read.
    pub file: String,
    /// Data rows.
    pub rows: usize,
    /// Lines above the header of a CSV file that were left out (a title,
    /// a date); absent when there were none.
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
    /// Every column of the file, in order, as in the agent report:
    /// `searched` tells whether a scan would search it, and
    /// `not_searched` why not.
    pub columns: Vec<AgentColumn>,
    /// How the table is laid out and what each column is for.
    pub structure: StructureJson,
    /// Columns whose cells were read as numbers although they are not
    /// plain numbers, and how.
    pub converted_columns: Vec<ConvertedJson>,
    /// Relations between text columns.
    pub text_relations: Vec<TextRelationJson>,
    /// Flags and categories set by a condition on other columns.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<crate::report::RuleJson>,
    /// When a second file was given, how its rows were matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<JoinedJson>,
}

impl Description {
    /// Describes `loaded`, read from `file`.
    pub fn new(file: &str, loaded: &Loaded, joined: Option<&JoinedJson>) -> Self {
        let copies = find_copies(&loaded.table, &ScanConfig::default());
        Description {
            describe_schema_version: DESCRIBE_SCHEMA_VERSION,
            file: file.to_string(),
            rows: loaded.rows.len(),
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
            columns: agent_columns(loaded, &copies, &[]),
            structure: StructureJson::new(&loaded.table),
            converted_columns: loaded
                .converted
                .iter()
                .map(|(column, read_as)| ConvertedJson {
                    column: column.clone(),
                    read_as: read_as.clone(),
                })
                .collect(),
            text_relations: TextRelationJson::all(loaded),
            rules: crate::report::RuleJson::all(&loaded.table),
            joined: joined.cloned(),
        }
    }

    /// Compact JSON, on one line.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("description is serializable")
    }

    /// A few lines for a person.
    pub fn to_text(&self) -> String {
        use std::fmt::Write;
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut s = format!(
            "{}: {}, {}\n",
            self.file,
            plural(self.rows, "row", "rows"),
            plural(self.columns.len(), "column", "columns")
        );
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
        if let Some(j) = &self.joined {
            let _ = writeln!(s, "{}", j.summary());
        }
        let summary = self.structure.summary();
        if !summary.is_empty() {
            let _ = writeln!(s, "{summary}");
        }
        s.push('\n');
        let width = self
            .columns
            .iter()
            .map(|c| c.name.chars().count())
            .max()
            .unwrap_or(0);
        for c in &self.columns {
            let role = self
                .structure
                .roles
                .iter()
                .find(|r| r.column == c.name)
                .map_or(c.kind, |r| r.role.as_str());
            let distinct = if c.distinct >= crate::agent::MAX_DISTINCT {
                format!("{}+", c.distinct)
            } else {
                c.distinct.to_string()
            };
            let word = if c.distinct == 1 { "value" } else { "values" };
            let mut line = format!("  {:<width$}  {:<11}  {distinct} {word}", c.name, role);
            match (c.min, c.max) {
                _ if c.min_as_written.is_some() => {
                    let lo = c.min_as_written.as_deref().unwrap_or_default();
                    let hi = c.max_as_written.as_deref().unwrap_or_default();
                    match lo == hi {
                        true => {
                            let _ = write!(line, ", {lo}");
                        }
                        false => {
                            let _ = write!(line, ", {lo} to {hi}");
                        }
                    }
                }
                (Some(lo), Some(hi)) if lo == hi => {
                    let _ = write!(line, ", {}", fmt(lo));
                }
                (Some(lo), Some(hi)) => {
                    let _ = write!(line, ", {} to {}", fmt(lo), fmt(hi));
                }
                _ => {}
            }
            if let Some(how) = &c.read_as {
                let _ = write!(line, ", {how}");
            }
            if c.missing > 0 {
                let _ = write!(line, ", {} missing", c.missing);
            }
            let _ = writeln!(s, "{}", line.trim_end());
        }
        if !self.text_relations.is_empty() {
            s.push_str("\nText relations:\n");
            for r in &self.text_relations {
                let _ = writeln!(
                    s,
                    "  {} = {}   {}/{} rows",
                    r.column, r.formula, r.matched_rows, r.checked_rows
                );
            }
        }
        if !self.rules.is_empty() {
            s.push_str("\nFlags and categories set by a rule:\n");
            for r in &self.rules {
                let _ = writeln!(s, "  {}", r.text());
            }
        }
        s
    }
}

fn fmt(v: f64) -> String {
    regrex_core::expr::format_number(v)
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}
