//! The found formulas as code: an SQL query, a pandas function or Excel
//! formulas, so a formula can be used where the data lives without being
//! rewritten by hand (#197).
//!
//! Every kind of formula a scan reports is exported, or said plainly not to
//! be exportable, never translated wrong: plain formulas, rounding rules,
//! formulas per category and second formulas told apart by a rule on
//! another column. Formulas that link a row to the previous one, constants
//! fitted again on every run of rows and inputs read from text (dates,
//! times, numbers inside codes) are not exported.

use crate::Loaded;
use regrex_core::expr::{BinaryOp, Expr, UnaryOp};
use regrex_core::rounding::{Rounding, Rule};
use regrex_core::scan::{Condition, Split};
use regrex_core::{DerivedColumn, Table};
use serde::Serialize;

/// The language to write formulas in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// SQL that SQLite, PostgreSQL and DuckDB all run: a `SELECT` with one
    /// computed column per formula.
    Sql,
    /// Python on a pandas `DataFrame`, with NumPy.
    Python,
    /// Excel formulas for row 2, with the column letters of the file.
    Excel,
}

impl Target {
    /// `sql`, `python` or `excel`.
    pub fn name(self) -> &'static str {
        match self {
            Target::Sql => "sql",
            Target::Python => "python",
            Target::Excel => "excel",
        }
    }

    /// Parses `sql`, `python` or `excel`.
    pub fn parse(text: &str) -> Result<Target, String> {
        match text.to_ascii_lowercase().as_str() {
            "sql" => Ok(Target::Sql),
            "python" | "pandas" => Ok(Target::Python),
            "excel" | "xlsx" => Ok(Target::Excel),
            other => Err(format!(
                "unknown export {other:?}, expected sql, python or excel"
            )),
        }
    }
}

/// One derived column as code.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exported {
    /// The derived column.
    pub column: String,
    /// The expression that computes it, or `None` when it cannot be
    /// exported (see `note`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What the code leaves out, or why there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Writes each derived column's formula in `target`.
pub fn export(loaded: &Loaded, derived: &[DerivedColumn], target: Target) -> Vec<Exported> {
    export_on(loaded, &loaded.table, derived, target)
}

/// [`export`] for formulas found on `table`, the file's table with some
/// columns left out (the web app's ignored columns): the columns of
/// `derived` are indices into `table`, looked up in the file by name.
pub fn export_on(
    loaded: &Loaded,
    table: &Table,
    derived: &[DerivedColumn],
    target: Target,
) -> Vec<Exported> {
    let w = Writer {
        loaded,
        table,
        target,
    };
    derived
        .iter()
        .map(|d| {
            let column = table.names[d.target].clone();
            match w.derived(d) {
                Ok((code, note)) => Exported {
                    column,
                    code: Some(code),
                    note,
                },
                Err(why) => Exported {
                    column,
                    code: None,
                    note: Some(format!("not exportable: {why}")),
                },
            }
        })
        .collect()
}

/// The `export` field of a JSON report: `language`, `code` (from
/// [`render`]) and `columns` (each [`Exported`]).
pub fn to_json(
    loaded: &Loaded,
    derived: &[DerivedColumn],
    target: Target,
    table_name: &str,
    joined: Option<&crate::JoinedJson>,
) -> serde_json::Value {
    let exported = export(loaded, derived, target);
    serde_json::json!({
        "language": target.name(),
        "code": render_joined(&exported, target, table_name, joined),
        "columns": exported,
    })
}

/// The exported formulas as one piece of code to paste: an SQL query on
/// `table_name`, a Python function or a list of Excel formulas.
pub fn render(exported: &[Exported], target: Target, table_name: &str) -> String {
    render_joined(exported, target, table_name, None)
}

/// [`render`] for formulas found on two files matched row by row
/// (`joined`): a first comment says to match them the same way first.
pub fn render_joined(
    exported: &[Exported],
    target: Target,
    table_name: &str,
    joined: Option<&crate::JoinedJson>,
) -> String {
    let mut out = String::new();
    if let Some(j) = joined {
        let comment = match target {
            Target::Sql => "--",
            Target::Python | Target::Excel => "#",
        };
        out.push_str(&format!(
            "{comment} Found on {table_name} with the columns of {} matched on {}: \
             match the two the same way first.\n",
            j.file,
            j.keys.join(", ")
        ));
    }
    match target {
        Target::Sql => {
            out.push_str("-- Columns computed with the formulas Regrex found.\n");
            out.push_str("SELECT\n  *");
            for e in exported {
                if let Some(code) = &e.code {
                    out.push_str(&format!(
                        ",\n  {code} AS {}",
                        sql_name(&format!("{}_regrex", e.column))
                    ));
                }
            }
            out.push_str(&format!("\nFROM {};\n", sql_name(table_name)));
            for e in exported {
                if let Some(note) = &e.note {
                    out.push_str(&format!("-- {}: {note}\n", e.column));
                }
            }
        }
        Target::Python => {
            out.push_str("import numpy as np\n");
            // Columns of numbers with a unit are read with pandas.
            if exported
                .iter()
                .filter_map(|e| e.code.as_deref())
                .any(|c| c.contains("pd.to_numeric("))
            {
                out.push_str("import pandas as pd\n");
            }
            out.push_str("\n\n");
            out.push_str("def add_regrex_columns(df):\n");
            out.push_str(
                "    \"\"\"Columns computed with the formulas Regrex found, as <column>_regrex.\"\"\"\n",
            );
            out.push_str("    df = df.copy()\n");
            for e in exported {
                if let Some(note) = &e.note {
                    out.push_str(&format!("    # {}: {note}\n", e.column));
                }
                if let Some(code) = &e.code {
                    out.push_str(&format!(
                        "    df[{}] = {code}\n",
                        py_string(&format!("{}_regrex", e.column))
                    ));
                }
            }
            out.push_str("    return df\n");
        }
        Target::Excel => {
            out.push_str(&format!(
                "Formulas for row {}; fill them down.\n",
                first_row(exported)
            ));
            for e in exported {
                match &e.code {
                    Some(code) => out.push_str(&format!("{}: ={code}", e.column)),
                    None => out.push_str(&e.column),
                }
                if let Some(note) = &e.note {
                    out.push_str(&format!("  ({note})"));
                }
                out.push('\n');
            }
        }
    }
    out
}

struct Writer<'a> {
    loaded: &'a Loaded,
    table: &'a Table,
    target: Target,
}

type Code = Result<String, String>;

impl Writer<'_> {
    /// The code of a derived column and a note on what it leaves out.
    fn derived(&self, d: &DerivedColumn) -> Result<(String, Option<String>), String> {
        if d.steps {
            return Err("it links each row to the previous one".into());
        }
        // A date or a time computed as a number would be days or minutes
        // since 1970, which no spreadsheet or database reads as a date.
        let target = &self.table.names[d.target];
        if let Some((_, how)) = self.loaded.converted.iter().find(|(c, _)| c == target) {
            return Err(format!("{target} is read from text ({how})"));
        }
        let mut notes = Vec::new();
        let mut code = match &d.regime {
            Some(regime) => {
                let mut cases = Vec::new();
                for piece in &regime.pieces {
                    if piece.per_run {
                        return Err(format!(
                            "its constants change from run to run for {}",
                            piece.label
                        ));
                    }
                    if piece.steps {
                        return Err(format!(
                            "for {} it links each row to the previous one",
                            piece.label
                        ));
                    }
                    let condition = self.equals(regime.column, piece.value, &piece.label)?;
                    cases.push((condition, self.expr(&piece.formula)?));
                }
                notes.push(format!(
                    "rows with other values of {} are left empty",
                    self.table.names[regime.column]
                ));
                self.cases(&cases, &self.missing())
            }
            None => self.expr(&d.formula)?,
        };
        let mut cases = Vec::new();
        let mut unsplit = 0;
        for other in d.other_formulas() {
            match &other.split {
                Some(split) => cases.push((self.split(split)?, self.expr(&other.formula)?)),
                None => unsplit += 1,
            }
        }
        if !cases.is_empty() {
            code = self.cases(&cases, &code);
        }
        if unsplit > 0 {
            notes.push(
                "only the main formula: no rule on another column tells apart the rows of its other formula"
                    .to_string(),
            );
        }
        if let Some(rounding) = &d.rounding {
            let (rounded, note) = self.rounding(&code, rounding);
            code = rounded;
            notes.extend(note);
        } else if let Some(decimals) = self.table.decimals[d.target] {
            code = self.round(&code, decimals);
        }
        if d.within.is_some() {
            notes.push("an approximate relation".into());
        }
        let note = (!notes.is_empty()).then(|| notes.join("; "));
        Ok((code, note))
    }

    fn expr(&self, e: &Expr) -> Code {
        Ok(match e {
            Expr::Var(i) => self.column(*i)?,
            Expr::Const(c) => number(*c),
            Expr::Param(_) => return Err("it has a constant fitted on each part".into()),
            Expr::Unary(op, a) => {
                let a = self.expr(a)?;
                match (op, self.target) {
                    (UnaryOp::Neg, _) => format!("(-{a})"),
                    (UnaryOp::Square, Target::Sql) => format!("({a} * {a})"),
                    (UnaryOp::Square, Target::Python) => format!("({a} ** 2)"),
                    (UnaryOp::Square, Target::Excel) => format!("({a}^2)"),
                    (op, _) => format!("{}({a})", self.function(*op)?),
                }
            }
            Expr::Binary(op, a, b) => {
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                match (op, self.target) {
                    (BinaryOp::Add, _) => format!("({a} + {b})"),
                    (BinaryOp::Sub, _) => format!("({a} - {b})"),
                    (BinaryOp::Mul, _) => format!("({a} * {b})"),
                    // `1.0 *` keeps SQL from dividing whole numbers as such.
                    (BinaryOp::Div, Target::Sql) => format!("({a} * 1.0 / {b})"),
                    (BinaryOp::Div, _) => format!("({a} / {b})"),
                    (BinaryOp::Pow, Target::Sql) => format!("POWER({a}, {b})"),
                    (BinaryOp::Pow, Target::Python) => format!("({a} ** {b})"),
                    (BinaryOp::Pow, Target::Excel) => format!("({a}^{b})"),
                    (BinaryOp::IntDiv, Target::Sql) => format!("FLOOR({a} * 1.0 / {b})"),
                    (BinaryOp::IntDiv, Target::Python) => format!("np.floor({a} / {b})"),
                    (BinaryOp::IntDiv, Target::Excel) => format!("INT({a} / {b})"),
                    // The remainder has the sign of the divisor, as in Regrex.
                    (BinaryOp::Mod, Target::Sql) => {
                        format!("({a} - {b} * FLOOR({a} * 1.0 / {b}))")
                    }
                    (BinaryOp::Mod, Target::Python) => format!("np.mod({a}, {b})"),
                    (BinaryOp::Mod, Target::Excel) => format!("MOD({a}, {b})"),
                    (op, _) => return Err(format!("it uses {op:?}, which cannot be exported yet")),
                }
            }
        })
    }

    fn function(&self, op: UnaryOp) -> Result<&'static str, String> {
        let (sql, py, xl) = match op {
            UnaryOp::Sqrt => ("SQRT", "np.sqrt", "SQRT"),
            UnaryOp::Exp => ("EXP", "np.exp", "EXP"),
            UnaryOp::Log => ("LN", "np.log", "LN"),
            UnaryOp::Sin => ("SIN", "np.sin", "SIN"),
            UnaryOp::Cos => ("COS", "np.cos", "COS"),
            UnaryOp::Abs => ("ABS", "np.abs", "ABS"),
            UnaryOp::Neg | UnaryOp::Square => unreachable!("written as operators"),
            op => return Err(format!("it uses {op:?}, which cannot be exported yet")),
        };
        Ok(match self.target {
            Target::Sql => sql,
            Target::Python => py,
            Target::Excel => xl,
        })
    }

    /// A reference to column `i` of the table, on the value as written in
    /// the file. Columns read from text in another way (dates, times,
    /// numbers inside codes) have no such reference.
    fn column(&self, i: usize) -> Code {
        let name = &self.table.names[i];
        if let Some((_, how)) = self.loaded.converted.iter().find(|(c, _)| c == name) {
            return self
                .without_unit(name, how)
                .ok_or_else(|| format!("{name} is read from text ({how})"));
        }
        let Some(position) = self.loaded.header_position(name) else {
            return Err(format!("{name} is not a column of the file"));
        };
        // The column as the file names it, unit included (`net (EUR)`).
        let header = &self.loaded.header[position];
        Ok(match self.target {
            Target::Sql => sql_name(header),
            Target::Python => format!("df[{}]", py_string(header)),
            Target::Excel => format!(
                "{}{}",
                column_letters(
                    self.loaded
                        .file_columns
                        .get(position)
                        .copied()
                        .unwrap_or(position)
                        + self.loaded.sheet_origin.1
                ),
                excel_row(self.loaded)
            ),
        })
    }

    /// A column of numbers followed by a unit (`24.1 km`), read as the
    /// numbers: the unit is taken away and the rest read as a number.
    /// `None` for other readings (dates, times) and for numbers with a
    /// decimal comma, which the code would read wrong.
    fn without_unit(&self, name: &str, how: &str) -> Option<String> {
        let unit = how.strip_prefix("numbers in ")?;
        let position = self.loaded.header_position(name)?;
        let cells = (0..self.loaded.rows.len()).map(|r| self.loaded.rows.cell(r, position));
        if cells.clone().any(|c| c.contains(',')) {
            return None;
        }
        let header = &self.loaded.header[position];
        Some(match self.target {
            Target::Sql => format!(
                "CAST(TRIM(REPLACE({}, {}, '')) AS REAL)",
                sql_name(header),
                sql_string(unit)
            ),
            Target::Python => format!(
                "pd.to_numeric({}.astype(str).str.replace({}, \"\", regex=False).str.strip(), errors=\"coerce\")",
                format_args!("df[{}]", py_string(header)),
                py_string(unit)
            ),
            Target::Excel => format!(
                "VALUE(TRIM(SUBSTITUTE({}2, {}, \"\")))",
                column_letters(position),
                excel_string(unit)
            ),
        })
    }

    /// `column = value`, comparing the label for a text column.
    fn equals(&self, column: usize, value: f64, label: &str) -> Code {
        let left = self.column(column)?;
        let text = self.table.labels[column].is_some();
        let right = match (text, self.target) {
            (true, Target::Sql) => sql_string(label),
            (true, Target::Python) => py_string(label),
            (true, Target::Excel) => excel_string(label),
            (false, _) => number(value),
        };
        Ok(match self.target {
            Target::Sql | Target::Excel => format!("{left} = {right}"),
            Target::Python => format!("({left} == {right})"),
        })
    }

    fn split(&self, split: &Split) -> Code {
        let left = self.column(split.column)?;
        let text = self.table.labels[split.column].is_some();
        Ok(match &split.condition {
            Condition::AtMost(v) => self.compare(&left, "<=", *v),
            Condition::AtLeast(v) => self.compare(&left, ">=", *v),
            Condition::OneOf(values) => {
                let items: Vec<String> = if text {
                    split
                        .labels
                        .iter()
                        .map(|l| match self.target {
                            Target::Sql => sql_string(l),
                            Target::Python => py_string(l),
                            Target::Excel => excel_string(l),
                        })
                        .collect()
                } else {
                    values.iter().map(|v| number(*v)).collect()
                };
                if items.is_empty() {
                    return Err("its rule lists no value".into());
                }
                match self.target {
                    Target::Sql => format!("{left} IN ({})", items.join(", ")),
                    Target::Python => format!("{left}.isin([{}])", items.join(", ")),
                    Target::Excel if items.len() == 1 => format!("{left} = {}", items[0]),
                    Target::Excel => {
                        let parts: Vec<String> =
                            items.iter().map(|i| format!("{left} = {i}")).collect();
                        format!("OR({})", parts.join(", "))
                    }
                }
            }
        })
    }

    fn compare(&self, left: &str, op: &str, v: f64) -> String {
        match self.target {
            Target::Python => format!("({left} {op} {})", number(v)),
            _ => format!("{left} {op} {}", number(v)),
        }
    }

    /// The first case whose condition holds, else `otherwise`.
    fn cases(&self, cases: &[(String, String)], otherwise: &str) -> String {
        match self.target {
            Target::Sql => {
                let mut s = String::from("CASE");
                for (c, v) in cases {
                    s.push_str(&format!(" WHEN {c} THEN {v}"));
                }
                s.push_str(&format!(" ELSE {otherwise} END"));
                s
            }
            Target::Python => {
                let conditions: Vec<&str> = cases.iter().map(|(c, _)| c.as_str()).collect();
                let values: Vec<&str> = cases.iter().map(|(_, v)| v.as_str()).collect();
                format!(
                    "np.select([{}], [{}], default={otherwise})",
                    conditions.join(", "),
                    values.join(", ")
                )
            }
            Target::Excel => {
                let mut s = String::new();
                for (c, v) in cases {
                    s.push_str(&format!("IF({c}, {v}, "));
                }
                s.push_str(otherwise);
                s.push_str(&")".repeat(cases.len()));
                s
            }
        }
    }

    fn missing(&self) -> String {
        match self.target {
            Target::Sql => "NULL".into(),
            Target::Python => "np.nan".into(),
            Target::Excel => "NA()".into(),
        }
    }

    /// Rounding to the column's decimals, as Regrex checks it.
    fn round(&self, code: &str, decimals: u32) -> String {
        match self.target {
            Target::Sql => format!("ROUND({code}, {decimals})"),
            // Python's own round works on the exact value of the number;
            // np.round scales it first, and 48.175 (48.17499…) became 48.18.
            Target::Python => format!("np.vectorize(round)({code}, {decimals})"),
            Target::Excel => format!("ROUND({code}, {decimals})"),
        }
    }

    fn rounding(&self, code: &str, rounding: &Rounding) -> (String, Option<String>) {
        let d = rounding.decimals;
        let scale = number(10f64.powi(d as i32));
        let mut note = (rounding.rules.len() > 1)
            .then(|| format!("{}; only the first rule is written", rounding.text));
        let code = match rounding.rules.first() {
            None | Some(Rule::Round) => self.round(code, d),
            Some(Rule::Within(_)) => {
                note = Some(format!("{}, so no rounding is written", rounding.text));
                code.to_string()
            }
            // The product is rounded to 6 decimals first, so that 7.12 * 100
            // = 711.9999999 still gives 712 (Regrex allows the same slack).
            Some(Rule::Floor) => match self.target {
                Target::Sql => format!("(FLOOR(ROUND({code} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.floor(np.round({code} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("(INT(ROUND({code} * {scale}, 6)) / {scale})"),
            },
            Some(Rule::Ceil) => match self.target {
                Target::Sql => format!("(CEIL(ROUND({code} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.ceil(np.round({code} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("(-INT(-ROUND({code} * {scale}, 6)) / {scale})"),
            },
            Some(Rule::Truncate) => match self.target {
                Target::Sql => format!("(TRUNC(ROUND({code} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.trunc(np.round({code} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("TRUNC(ROUND({code}, {}), {d})", d + 6),
            },
            Some(Rule::Step(step)) => {
                let s = number(*step);
                match self.target {
                    Target::Sql => format!("(ROUND({code} / {s}) * {s})"),
                    Target::Python => format!("(np.vectorize(round)({code} / {s}) * {s})"),
                    Target::Excel => format!("(ROUND({code} / {s}, 0) * {s})"),
                }
            }
        };
        (code, note)
    }
}

/// A number as all three languages read it, to full precision.
fn number(v: f64) -> String {
    let text = if v != 0.0 && (v.abs() >= 1e15 || v.abs() < 1e-6) {
        format!("{v:e}")
    } else {
        format!("{v}")
    };
    if v < 0.0 {
        format!("({text})")
    } else {
        text
    }
}

fn sql_name(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn sql_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn py_string(text: &str) -> String {
    let mut s = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => s.push_str("\\\\"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn excel_string(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// The sheet row of the first row of data: 2, below the header, plus the
/// title lines above the header and the empty rows the sheet starts with.
fn excel_row(loaded: &Loaded) -> usize {
    loaded.sheet_origin.0 + loaded.lines_above_header + 2 + usize::from(loaded.second_header_line)
}

/// The row the Excel formulas of `exported` are written for: the number of
/// their first cell reference (`D4` is row 4), else 2.
fn first_row(exported: &[Exported]) -> usize {
    exported
        .iter()
        .filter_map(|e| e.code.as_deref())
        .find_map(|code| {
            let bytes = code.as_bytes();
            (1..bytes.len()).find_map(|i| {
                let starts = bytes[i - 1].is_ascii_uppercase()
                    && bytes[i].is_ascii_digit()
                    && (i < 2
                        || !bytes[i - 2].is_ascii_alphanumeric()
                        || bytes[i - 2].is_ascii_uppercase());
                starts.then(|| {
                    let digits: String =
                        code[i..].chars().take_while(char::is_ascii_digit).collect();
                    digits.parse().ok()
                })?
            })
        })
        .unwrap_or(2)
}

/// Spreadsheet letters of the column at `position` (0 is `A`, 26 is `AA`).
fn column_letters(position: usize) -> String {
    let mut n = position + 1;
    let mut letters = Vec::new();
    while n > 0 {
        let r = (n - 1) % 26;
        letters.push(char::from(b'A' + r as u8));
        n = (n - 1) / 26;
    }
    letters.iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> Loaded {
        let names: Vec<String> = ["id", "x", "y"].iter().map(|s| s.to_string()).collect();
        Loaded {
            table: Table {
                names: names[1..].to_vec(),
                columns: vec![vec![1.0, 2.0], vec![3.0, 4.0]],
                decimals: vec![None, None],
                units: vec![None, None],
                timestamps: Vec::new(),
                labels: vec![None, None],
            },
            skipped: Vec::new(),
            categories: Vec::new(),
            header: names,
            rows: Default::default(),
            sheets: Vec::new(),
            converted: Vec::new(),
            lines_above_header: 0,
            total_row_left_out: false,
            header_rows_left_out: 0,
            lines_below_data: 0,
            sheet_origin: (0, 0),
            file_columns: Vec::new(),
            second_header_line: false,
            ignored: Vec::new(),
            sheet_read: None,
            formulas_without_values: Vec::new(),
        }
    }

    fn derived(formula: &str) -> DerivedColumn {
        let names = ["x".to_string(), "y".to_string()];
        let expr = regrex_core::parse::parse_expr(formula, &["x", "y"]).unwrap();
        let mut d = DerivedColumn::new(1, expr, &names, 2, 2);
        d.formula_text = formula.to_string();
        d
    }

    /// `formula` for the last column of `loaded`.
    fn derived_on(loaded: &Loaded, formula: &str) -> DerivedColumn {
        let names = &loaded.table.names;
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let expr = regrex_core::parse::parse_expr(formula, &refs).unwrap();
        let mut d = DerivedColumn::new(names.len() - 1, expr, names, 2, 2);
        d.formula_text = formula.to_string();
        d
    }

    fn code(formula: &str, target: Target) -> String {
        export(&loaded(), &[derived(formula)], target)[0]
            .code
            .clone()
            .unwrap()
    }

    #[test]
    fn every_operator_is_written_in_each_language() {
        let cases = [
            (
                "x mod 7",
                "(\"x\" - 7 * FLOOR(\"x\" * 1.0 / 7))",
                "np.mod(df[\"x\"], 7)",
                "MOD(B2, 7)",
            ),
            (
                "x div 3",
                "FLOOR(\"x\" * 1.0 / 3)",
                "np.floor(df[\"x\"] / 3)",
                "INT(B2 / 3)",
            ),
            (
                "abs(x - 2)",
                "ABS((\"x\" - 2))",
                "np.abs((df[\"x\"] - 2))",
                "ABS((B2 - 2))",
            ),
            (
                "x^1.5",
                "POWER(\"x\", 1.5)",
                "(df[\"x\"] ** 1.5)",
                "(B2^1.5)",
            ),
            ("sqrt(x)", "SQRT(\"x\")", "np.sqrt(df[\"x\"])", "SQRT(B2)"),
            ("log(x)", "LN(\"x\")", "np.log(df[\"x\"])", "LN(B2)"),
            (
                "exp(-x)",
                "EXP((-\"x\"))",
                "np.exp((-df[\"x\"]))",
                "EXP((-B2))",
            ),
            ("x^2", "POWER(\"x\", 2)", "(df[\"x\"] ** 2)", "(B2^2)"),
        ];
        for (formula, sql, python, excel) in cases {
            assert_eq!(code(formula, Target::Sql), sql, "{formula}");
            assert_eq!(code(formula, Target::Python), python, "{formula}");
            assert_eq!(code(formula, Target::Excel), excel, "{formula}");
        }
    }

    #[test]
    fn rows_linked_to_the_previous_one_are_not_exported() {
        let mut d = derived("x");
        d.steps = true;
        let e = &export(&loaded(), &[d], Target::Sql)[0];
        assert!(e.code.is_none());
        assert!(e.note.as_deref().unwrap().starts_with("not exportable"));
    }

    #[test]
    fn inputs_read_from_text_are_not_exported() {
        let mut l = loaded();
        l.converted = vec![("x".into(), "times as minutes".into())];
        let e = &export(&l, &[derived("2 * x")], Target::Python)[0];
        assert!(e.code.is_none());
        assert!(e.note.as_deref().unwrap().contains("times as minutes"));
    }

    #[test]
    fn inputs_with_a_unit_are_exported_without_it() {
        let l =
            crate::load_bytes("w.csv", b"weight,price\n2.5 kg,5\n1 kg,2\n3 kg,6\n", None).unwrap();
        let python = &export(&l, &[derived_on(&l, "2 * weight")], Target::Python)[0];
        assert!(
            python
                .code
                .as_deref()
                .unwrap()
                .contains("pd.to_numeric(df[\"weight\"]"),
            "{python:?}"
        );
        let sql = &export(&l, &[derived_on(&l, "2 * weight")], Target::Sql)[0];
        assert!(sql
            .code
            .as_deref()
            .unwrap()
            .contains("CAST(TRIM(REPLACE(\"weight\", 'kg', '')) AS REAL)"));
        let excel = &export(&l, &[derived_on(&l, "2 * weight")], Target::Excel)[0];
        assert!(excel
            .code
            .as_deref()
            .unwrap()
            .contains("VALUE(TRIM(SUBSTITUTE(A2, \"kg\", \"\")))"));
        // With a decimal comma the code would read 2,5 wrong.
        let l =
            crate::load_bytes("w.csv", b"weight;price\n2,5 kg;5\n1 kg;2\n3 kg;6\n", None).unwrap();
        assert!(
            export(&l, &[derived_on(&l, "2 * weight")], Target::Python)[0]
                .code
                .is_none()
        );
    }

    #[test]
    fn column_letters_follow_the_spreadsheet() {
        assert_eq!(column_letters(0), "A");
        assert_eq!(column_letters(25), "Z");
        assert_eq!(column_letters(26), "AA");
        assert_eq!(column_letters(701), "ZZ");
        assert_eq!(column_letters(702), "AAA");
    }

    #[test]
    fn numbers_and_names_are_quoted() {
        assert_eq!(number(0.21), "0.21");
        assert_eq!(number(-2.0), "(-2)");
        assert_eq!(number(1e-9), "1e-9");
        assert_eq!(sql_name("a \"b\""), "\"a \"\"b\"\"\"");
        assert_eq!(py_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(sql_string("it's"), "'it''s'");
    }
}
