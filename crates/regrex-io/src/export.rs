//! The found formulas as code: an SQL query, a pandas function or Excel
//! formulas, so a formula can be used where the data lives without being
//! rewritten by hand (#197).
//!
//! Every kind of formula a scan reports is exported, or said plainly not to
//! be exportable, never translated wrong: plain formulas, rounding rules,
//! formulas per category and second formulas told apart by a rule on
//! another column. Dates and times are exported as the minutes or days the
//! scan read them as (not in SQL, where each database counts them in its
//! own way). Formulas that link a row to the previous one, constants fitted
//! again on every run of rows and numbers read from inside codes are not
//! exported.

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

/// Writes each derived column's formula in `target`, then each rule the
/// table's flags and categories follow (#617).
pub fn export(loaded: &Loaded, derived: &[DerivedColumn], target: Target) -> Vec<Exported> {
    let mut out = export_on(loaded, &loaded.table, derived, target);
    let rules = crate::report::RuleJson::all(&loaded.table);
    // Excel formulas go into the columns themselves; SQL and Python add
    // `_regrex` columns that read the file's, and make no loop.
    let (rules, circular) = if target == Target::Excel {
        let written: Vec<&DerivedColumn> = derived
            .iter()
            .filter(|d| {
                let column = &loaded.table.names[d.target];
                out.iter().any(|e| e.column == *column && e.code.is_some())
            })
            .collect();
        without_circular_rules(&loaded.table, &written, rules)
    } else {
        (rules, Vec::new())
    };
    out.extend(export_rules(loaded, &loaded.table, &rules, target));
    out.extend(circular);
    out.extend(export_lookups(loaded, target));
    out
}

/// Most decimals a column is rounded to in exported code (#670).
const MAX_ROUNDED: u32 = 9;

/// The columns `d` reads: those of its formula, of its other formulas,
/// and of its regime with the pieces' formulas.
fn reads_of(d: &DerivedColumn) -> Vec<usize> {
    let mut out = d.formula.vars();
    for o in d.other_formulas() {
        out.extend(o.formula.vars());
    }
    if let Some(r) = &d.regime {
        out.push(r.column);
        for p in &r.pieces {
            out.extend(p.formula.vars());
        }
    }
    out
}

/// `rules` less those that would make a circular reference in a sheet with
/// a formula exported before them, or with an earlier rule (`segment = retail when
/// fee >= 1` beside `fee = by segment: …`), each with a note instead (#659).
fn without_circular_rules(
    table: &Table,
    derived: &[&DerivedColumn],
    rules: Vec<crate::report::RuleJson>,
) -> (Vec<crate::report::RuleJson>, Vec<Exported>) {
    let name = |c: usize| table.names[c].as_str();
    // (column computed, columns it reads)
    let mut sets: Vec<(String, Vec<String>)> = derived
        .iter()
        .map(|d| {
            let reads = reads_of(d)
                .into_iter()
                .map(|c| name(c).to_string())
                .collect();
            (name(d.target).to_string(), reads)
        })
        .collect();
    let (mut kept, mut left_out) = (Vec::new(), Vec::new());
    for r in rules {
        let loop_with = sets
            .iter()
            .find(|(set, reads)| r.inputs.contains(set) && reads.contains(&r.column))
            .map(|(set, _)| set.clone());
        match loop_with {
            Some(other) => left_out.push(Exported {
                column: r.column.clone(),
                code: None,
                note: Some(format!(
                    "left out: {other} is computed from {}, so this rule would make a circular reference",
                    r.column
                )),
            }),
            None => {
                sets.push((r.column.clone(), r.inputs.clone()));
                kept.push(r);
            }
        }
    }
    (kept, left_out)
}

/// The key pandas reads file column `header` by, quoted: `"net"`, or
/// `"Unnamed: 0"` for a column the file left unnamed (#656).
fn py_key(loaded: &Loaded, header: &str) -> String {
    let renamed = loaded.header_position(header).and_then(|i| {
        loaded
            .pandas_names
            .iter()
            .find(|(c, _)| *c == i)
            .map(|(_, n)| n.as_str())
    });
    py_string(renamed.unwrap_or(header))
}

/// Values a lookup may have to be written out (`CASE … END` with one
/// branch per value).
const MAX_LOOKUP: usize = 60;

/// Writes each text column set by another (`region = set by country`) as
/// the lookup the rows give: `CASE "country" WHEN 'ES' THEN 'EU' … END`,
/// `df["country"].map({...})`, `SWITCH(B2, "ES", "EU", …)` (#636).
pub fn export_lookups(loaded: &Loaded, target: Target) -> Vec<Exported> {
    let literal = |t: &str| match target {
        Target::Sql => sql_string(t),
        Target::Python => py_string(t),
        Target::Excel => excel_string(t),
    };
    let mut out = Vec::new();
    for relation in crate::text_relations(loaded) {
        let Some(key) = relation.formula.strip_prefix("set by ") else {
            continue;
        };
        if relation.matched != relation.checked || relation.checked == 0 {
            continue;
        }
        let (Some(at), Some(by)) = (
            loaded.header_position(&relation.column),
            loaded.header_position(key),
        ) else {
            continue;
        };
        let mut pairs: Vec<(String, String)> = Vec::new();
        for r in 0..loaded.rows.len() {
            let (k, v) = (
                loaded.rows.cell(r, by).trim(),
                loaded.rows.cell(r, at).trim(),
            );
            if crate::cells::is_missing(k) || crate::cells::is_missing(v) {
                continue;
            }
            if !pairs.iter().any(|(a, _)| a == k) {
                pairs.push((k.to_string(), v.to_string()));
            }
        }
        pairs.sort();
        let column = relation.column.clone();
        if pairs.len() > MAX_LOOKUP {
            out.push(Exported {
                column,
                code: None,
                note: Some(format!(
                    "not exportable: set by {key} through {} values, more than {MAX_LOOKUP} to write out",
                    pairs.len()
                )),
            });
            continue;
        }
        let header = &loaded.header[by];
        let code = match target {
            Target::Sql => {
                let mut s = format!("CASE {}", sql_name(header));
                for (k, v) in &pairs {
                    s.push_str(&format!(" WHEN {} THEN {}", literal(k), literal(v)));
                }
                s.push_str(" END");
                s
            }
            Target::Python => {
                let items: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("{}: {}", literal(k), literal(v)))
                    .collect();
                format!(
                    "df[{}].astype(str).str.strip().map({{{}}})",
                    py_key(loaded, header),
                    items.join(", ")
                )
            }
            Target::Excel => {
                let w = Writer {
                    loaded,
                    table: &loaded.table,
                    target,
                };
                let items: Vec<String> = pairs
                    .iter()
                    .map(|(k, v)| format!("{}, {}", literal(k), literal(v)))
                    .collect();
                format!("SWITCH({}, {}, NA())", w.column_cell(by), items.join(", "))
            }
        };
        out.push(Exported {
            column,
            code: Some(code),
            note: None,
        });
    }
    out
}

/// Writes each rule (`grade = A when total >= 90; …`) in `target`: a
/// `CASE` in SQL, `np.select` in Python, nested `IF`s in Excel.
pub fn export_rules(
    loaded: &Loaded,
    table: &Table,
    rules: &[crate::report::RuleJson],
    target: Target,
) -> Vec<Exported> {
    let w = Writer {
        loaded,
        table,
        target,
    };
    rules
        .iter()
        .map(|r| {
            let code = w.rule(&r.column, &r.rule);
            let breaks = (r.wrong_count > 0).then(|| {
                format!(
                    "the rule breaks on {} of {} rows",
                    r.wrong_count, r.checked_rows
                )
            });
            match code {
                Ok(code) => Exported {
                    column: r.column.clone(),
                    code: Some(code),
                    note: breaks,
                },
                Err(why) => Exported {
                    column: r.column.clone(),
                    code: None,
                    note: Some(format!("not exportable: {why}")),
                },
            }
        })
        .collect()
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
    // A formula that is another one rearranged (`net = gross - vat` beside
    // `gross = net + vat`) is left out, as in the report: written into a
    // sheet, the two would make a circular reference.
    let same = crate::report::shown_relations(table, derived);
    derived
        .iter()
        .zip(&same)
        .filter(|(_, same)| same.is_none())
        .map(|(d, _)| {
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

/// The `export` field of a checked formula or rule (MCP `check_formula`):
/// `language`, `code` and `columns`, as [`to_json`] gives them.
pub fn checked_to_json(
    exported: &[Exported],
    target: Target,
    table_name: &str,
) -> serde_json::Value {
    serde_json::json!({
        "language": target.name(),
        "code": render(exported, target, table_name),
        "columns": exported,
    })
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
            let codes = || exported.iter().filter_map(|e| e.code.as_deref());
            let numbers = codes().any(|c| c.contains("_number("));
            let durations = codes().any(|c| c.contains("_minutes("));
            out.push_str("import numpy as np\n");
            if durations {
                out.push_str("import re\n");
            }
            // Columns of numbers with a unit, written as text, or of dates are read with pandas.
            if numbers
                || codes().any(|c| {
                    c.contains("pd.to_numeric(")
                        || c.contains("pd.to_datetime(")
                        || c.contains("pd.to_timedelta(")
                })
            {
                out.push_str("import pandas as pd\n");
            }
            out.push_str("\n\n");
            if numbers {
                out.push_str(PY_NUMBER);
            }
            if durations {
                out.push_str(PY_MINUTES);
            }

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
        // A date or a time computed as a number is days or minutes since
        // 1970 (or since midnight): it is turned back into a date or a time
        // at the end, where the language can (see `as_written`).
        let target = &self.table.names[d.target];
        let target_how = self.converted(target);
        if let Some(how) = target_how {
            if self.as_written("x", how).is_none() {
                return Err(format!("{target} is read from text ({how})"));
            }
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
        } else if let Some(decimals) = self.table.decimals[d.target].filter(|&k| k <= MAX_ROUNDED) {
            code = self.round(&code, decimals);
        }
        if d.within.is_some() {
            notes.push("an approximate relation".into());
        }
        if let Some(how) = target_how {
            let (written, note) = self
                .as_written(&code, how)
                .expect("checked above")
                .map_err(|why| format!("{target} {why}"))?;
            code = written;
            notes.push(note.into());
        }
        let note = (!notes.is_empty()).then(|| notes.join("; "));
        Ok((code, note))
    }

    /// How column `name` was read from text (`times as minutes`), when it
    /// was. The file may name it with its unit (`Mass (g)` for `Mass`).
    fn converted(&self, name: &str) -> Option<&str> {
        let header = self
            .loaded
            .header_position(name)
            .map(|p| &self.loaded.header[p]);
        self.loaded
            .converted
            .iter()
            .find(|(c, _)| c == name || Some(c) == header)
            .map(|(_, how)| how.as_str())
    }

    /// `code`, the minutes or days a date or time column was read as, turned
    /// back into a date or a time, with a note on how it comes out. `None`
    /// for columns read from text in another way; an error in SQL, where
    /// each database counts dates and times in its own way.
    fn as_written(&self, code: &str, how: &str) -> Option<Result<(String, &'static str), String>> {
        use crate::cells::{DATES_NOTE, DATE_TIMES_NOTE, TIMES_NOTE};
        let (python, excel, note) = match how {
            DATES_NOTE => (
                format!("pd.Timestamp(\"1970-01-01\") + pd.to_timedelta({code}, unit=\"D\")"),
                format!("DATE(1970, 1, 1) + {code}"),
                "a date: format the Excel cells as dates",
            ),
            DATE_TIMES_NOTE => (
                format!("pd.Timestamp(\"1970-01-01\") + pd.to_timedelta({code}, unit=\"min\")"),
                format!("DATE(1970, 1, 1) + {code} / 1440"),
                "a date and time: format the Excel cells as date and time",
            ),
            TIMES_NOTE => (
                format!("pd.to_timedelta({code}, unit=\"min\").round(\"ms\")"),
                format!("{code} / 1440"),
                "a time: format the Excel cells as times",
            ),
            _ => return None,
        };
        Some(match self.target {
            Target::Sql => {
                Err("holds dates or times, which each database counts in its own way".into())
            }
            Target::Python => Ok((python, note)),
            Target::Excel => Ok((excel, note)),
        })
    }

    fn expr(&self, e: &Expr) -> Code {
        Ok(self.term(e)?.0)
    }

    /// The code of an expression with as few brackets as a person would
    /// write, and how tightly it binds (see [`Tight`]): `100 - 100 * G2 / F2`.
    fn term(&self, e: &Expr) -> Result<(String, Tight), String> {
        use Tight::*;
        // An operand in brackets when it binds more loosely than needed.
        let at = |(code, tight): (String, Tight), need: Tight| {
            if tight < need {
                format!("({code})")
            } else {
                code
            }
        };
        // As the report writes it: `days * principal * rate / 365`, not
        // `0.0027397260273972603 * days * principal * rate`.
        if let Some((n, rest)) = regrex_core::expr::leading_one_over_whole(e) {
            return self.term(&Expr::binary(BinaryOp::Div, rest, Expr::Const(n)));
        }
        Ok(match e {
            Expr::Var(i) => (self.column(*i)?, Atom),
            Expr::Const(c) if *c < 0.0 => (format!("-{}", number(-c)), Negated),
            Expr::Const(c) => (number(*c), Atom),
            Expr::Param(_) => return Err("it has a constant fitted on each part".into()),
            Expr::Unary(op, a) => {
                let a = self.term(a)?;
                match (op, self.target) {
                    (UnaryOp::Neg, _) => (format!("-{}", at(a, Atom)), Negated),
                    (UnaryOp::Square, Target::Sql) => {
                        let a = at(a, Atom);
                        (format!("{a} * {a}"), Product)
                    }
                    (UnaryOp::Square, Target::Python) => (format!("{} ** 2", at(a, Atom)), Power),
                    (UnaryOp::Square, Target::Excel) => (format!("{}^2", at(a, Atom)), Power),
                    (op, _) => (format!("{}({})", self.function(*op)?, a.0), Atom),
                }
            }
            // `a + -2` is written `a - 2`, and `a - -2` is `a + 2`.
            Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) if matches!(**b, Expr::Const(c) if c < 0.0) =>
            {
                let Expr::Const(c) = **b else { unreachable!() };
                let sign = if *op == BinaryOp::Add { "-" } else { "+" };
                (
                    format!("{} {sign} {}", at(self.term(a)?, Sum), number(-c)),
                    Sum,
                )
            }
            // `-1 * x / y + 1` is written `1 - x / y`.
            Expr::Binary(BinaryOp::Add, a, b) if minus_one_times(a).is_some() => {
                let x = minus_one_times(a).expect("checked");
                self.term(&Expr::binary(BinaryOp::Sub, (**b).clone(), x))?
            }
            Expr::Binary(BinaryOp::Add, a, b) if minus_one_times(b).is_some() => {
                let x = minus_one_times(b).expect("checked");
                self.term(&Expr::binary(BinaryOp::Sub, (**a).clone(), x))?
            }
            Expr::Binary(op, a, b) => {
                let (a, b) = (self.term(a)?, self.term(b)?);
                // A right operand that is negated keeps its brackets: `a - (-b)`.
                let right = |b: (String, Tight), need: Tight| {
                    if b.1 == Negated {
                        format!("({})", b.0)
                    } else {
                        at(b, need)
                    }
                };
                match (op, self.target) {
                    (BinaryOp::Add, _) => (format!("{} + {}", at(a, Sum), right(b, Sum)), Sum),
                    (BinaryOp::Sub, _) => (format!("{} - {}", at(a, Sum), right(b, Product)), Sum),
                    (BinaryOp::Mul, _) => (
                        format!("{} * {}", at(a, Product), right(b, Product)),
                        Product,
                    ),
                    // `1.0 *` keeps SQL from dividing whole numbers as such.
                    (BinaryOp::Div, Target::Sql) => (
                        format!("{} * 1.0 / {}", at(a, Product), right(b, Negated)),
                        Product,
                    ),
                    (BinaryOp::Div, _) => (
                        format!("{} / {}", at(a, Product), right(b, Negated)),
                        Product,
                    ),
                    (BinaryOp::Pow, Target::Sql) => (format!("POWER({}, {})", a.0, b.0), Atom),
                    (BinaryOp::Pow, Target::Python) => {
                        (format!("{} ** {}", at(a, Atom), right(b, Atom)), Power)
                    }
                    (BinaryOp::Pow, Target::Excel) => {
                        (format!("{}^{}", at(a, Atom), right(b, Atom)), Power)
                    }
                    (BinaryOp::IntDiv, Target::Sql) => (
                        format!("FLOOR({} * 1.0 / {})", at(a, Product), right(b, Negated)),
                        Atom,
                    ),
                    (BinaryOp::IntDiv, Target::Python) => (
                        format!("np.floor({} / {})", at(a, Product), right(b, Negated)),
                        Atom,
                    ),
                    (BinaryOp::IntDiv, Target::Excel) => (
                        format!("INT({} / {})", at(a, Product), right(b, Negated)),
                        Atom,
                    ),
                    // The remainder has the sign of the divisor, as in Regrex.
                    (BinaryOp::Mod, Target::Sql) => {
                        let (a, b) = (at(a, Atom), at(b, Atom));
                        (format!("({a} - {b} * FLOOR({a} * 1.0 / {b}))"), Atom)
                    }
                    (BinaryOp::Mod, Target::Python) => (format!("np.mod({}, {})", a.0, b.0), Atom),
                    (BinaryOp::Mod, Target::Excel) => (format!("MOD({}, {})", a.0, b.0), Atom),
                    (BinaryOp::Max, Target::Sql | Target::Excel) => {
                        (format!("MAX({}, {})", a.0, b.0), Atom)
                    }
                    (BinaryOp::Min, Target::Sql | Target::Excel) => {
                        (format!("MIN({}, {})", a.0, b.0), Atom)
                    }
                    (BinaryOp::Max, Target::Python) => {
                        (format!("np.maximum({}, {})", a.0, b.0), Atom)
                    }
                    (BinaryOp::Min, Target::Python) => {
                        (format!("np.minimum({}, {})", a.0, b.0), Atom)
                    }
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
        if let Some(how) = self.converted(name) {
            if let Some(code) = self.date_column(name, how) {
                return code;
            }
            if how == "values without their ± uncertainty" && self.target == Target::Python {
                let header = &self.loaded.header[self
                    .loaded
                    .header_position(name)
                    .ok_or_else(|| format!("{name} is not a column of the file"))?];
                return Ok(format!(
                    "pd.to_numeric(df[{}].astype(str).str.split(r\"±|\\+/?-\").str[0].str.strip(\" (\"), errors=\"coerce\")",
                    py_key(self.loaded, header)
                ));
            }
            if how == "durations as minutes" {
                let header = &self.loaded.header[self
                    .loaded
                    .header_position(name)
                    .ok_or_else(|| format!("{name} is not a column of the file"))?];
                return match self.target {
                    Target::Python => Ok(format!("_minutes(df[{}])", py_key(self.loaded, header))),
                    _ => Err(format!("{name} holds durations written as text (2h 30m), which {} can't read as numbers", if self.target == Target::Sql { "SQL" } else { "Excel" })),
                };
            }
            return self
                .without_unit(name, how)
                .ok_or_else(|| format!("{name} is read from text ({how})"));
        }
        let Some(position) = self.loaded.header_position(name) else {
            return Err(format!("{name} is not a column of the file"));
        };
        // The column as the file names it, unit included (`net (EUR)`).
        let header = &self.loaded.header[position];
        // Cells such as `21 %`, `$1,234.50` or `(396.83)` are numbers to
        // Regrex but text to the code: Python reads them with `_number`.
        let category = self.table.labels.get(i).is_some_and(Option::is_some);
        if let Some(example) = (!category)
            .then(|| self.written_as_text(position))
            .flatten()
        {
            return match self.target {
                Target::Python if self.comma_decimal() => Ok(format!(
                    "_number(df[{}], \",\")",
                    py_key(self.loaded, header)
                )),
                Target::Python => Ok(format!("_number(df[{}])", py_key(self.loaded, header))),
                Target::Sql | Target::Excel => Err(format!(
                    "{name} is written as text, such as {example:?}: convert it to numbers first"
                )),
            };
        }
        Ok(match self.target {
            Target::Sql => sql_name(header),
            Target::Python => format!("df[{}]", py_key(self.loaded, header)),
            Target::Excel => self.column_cell(position),
        })
    }

    /// The spreadsheet cell of the first data row of the file's column at
    /// `position`, such as `B2`.
    fn column_cell(&self, position: usize) -> String {
        format!(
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
        )
    }

    /// The first cell of the column at `position` that is not a plain
    /// number (`21 %`, `1,234.5`), if any: code reading the file sees text.
    /// A spreadsheet reads `1.234,5`, `2,50` and `21%` as numbers in the
    /// user's language, so only other signs (`$`, brackets, `21 %`) count there.
    fn written_as_text(&self, position: usize) -> Option<&str> {
        let rows = &self.loaded.rows;
        let plain = |c: &str| match self.target {
            // A spreadsheet reads `21%` as 0.21, as Regrex does.
            Target::Excel => {
                let c = c.strip_suffix('%').unwrap_or(c);
                c.chars()
                    .all(|ch| ch.is_ascii_digit() || "+-.,eE".contains(ch))
                    && !c.ends_with('-')
                    && crate::parse_number_with(c, false).is_some()
            }
            Target::Sql | Target::Python => c.parse::<f64>().is_ok(),
        };
        (0..rows.len())
            .map(|r| rows.cell(r, position).trim())
            .find(|c| !crate::cells::is_missing(c) && !plain(c))
    }

    /// Whether the file writes decimals with a comma (`1,5`).
    fn comma_decimal(&self) -> bool {
        self.loaded
            .rows
            .iter()
            .any(|r| r.iter().any(crate::clearly_decimal_comma))
    }

    /// A column of dates (or dates with times), as Regrex reads it: days
    /// (minutes) since 1970-01-01. Python reads dates written as
    /// `2024-03-01` or `2024-03-01 07:02`; a spreadsheet counts days from
    /// its own start. SQL has no common way. `None` when `how` is not a
    /// date reading.
    fn date_column(&self, name: &str, how: &str) -> Option<Code> {
        let minutes = match how {
            crate::cells::DATES_NOTE => false,
            crate::cells::DATE_TIMES_NOTE => true,
            crate::cells::TIMES_NOTE => return self.time_column(name),
            _ => return None,
        };
        let position = self.loaded.header_position(name)?;
        let header = &self.loaded.header[position];
        Some(match self.target {
            Target::Sql => Err(format!(
                "{name} holds dates, which each database counts in its own way"
            )),
            Target::Python => {
                let iso = (0..self.loaded.rows.len())
                    .map(|r| self.loaded.rows.cell(r, position).trim())
                    .filter(|c| !crate::cells::is_missing(c))
                    .all(iso_date);
                if !iso {
                    return Some(Err(format!(
                        "{name} holds dates that are not written as 2024-03-01, which pandas may read in another order"
                    )));
                }
                let unit = if minutes { "minutes" } else { "days" };
                Ok(format!(
                    "((pd.to_datetime(df[{}]) - pd.Timestamp(\"1970-01-01\")) / pd.Timedelta({unit}=1))",
                    py_key(self.loaded, header)
                ))
            }
            Target::Excel => {
                let cell = self.column_cell(position);
                Ok(if minutes {
                    format!("(({cell} - DATE(1970, 1, 1)) * 1440)")
                } else {
                    format!("({cell} - DATE(1970, 1, 1))")
                })
            }
        })
    }

    /// A column of times or durations (`08:15`, `25:30:10`), read as
    /// minutes: a spreadsheet holds a time as a part of a day, pandas reads
    /// it as a timedelta. Only times written as hours, minutes and seconds
    /// with colons are exported; `8:15 PM` and the like are not.
    fn time_column(&self, name: &str) -> Option<Code> {
        let position = self.loaded.header_position(name)?;
        let header = &self.loaded.header[position];
        Some(match self.target {
            Target::Sql => Err(format!(
                "{name} holds times, which each database reads in its own way"
            )),
            Target::Python => {
                let plain = (0..self.loaded.rows.len())
                    .map(|r| self.loaded.rows.cell(r, position).trim())
                    .filter(|c| !crate::cells::is_missing(c))
                    .all(plain_time);
                if !plain {
                    return Some(Err(format!(
                        "{name} holds times that are not written as 08:15 or 08:15:30"
                    )));
                }
                Ok(format!(
                    "(pd.to_timedelta(df[{}].astype(str).str.strip().str.replace(r\"^(\\d+:\\d\\d)$\", r\"\\1:00\", regex=True).str.replace(r\"^(\\d+:\\d\\d\\.\\d+)$\", r\"0:\\1\", regex=True)) / pd.Timedelta(minutes=1))",
                    py_key(self.loaded, header)
                ))
            }
            Target::Excel => Ok(format!("({} * 1440)", self.column_cell(position))),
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
                format_args!("df[{}]", py_key(self.loaded, header)),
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

    /// The code of a rule for column `column`.
    fn rule(&self, column: &str, text: &str) -> Code {
        use crate::rule_check::{Atom, Cmp, Label, Operand, Parsed};
        let rule = Parsed::new(self.table, Some(column), text)?;
        let text_column = |c: usize| self.table.labels.get(c).is_some_and(Option::is_some);
        let literal = |t: &str| match self.target {
            Target::Sql => sql_string(t),
            Target::Python => py_string(t),
            Target::Excel => excel_string(t),
        };
        // A value beside a text column is text; else a number when it is
        // one.
        let value = |t: &str, text: bool| match t.parse::<f64>() {
            Ok(v) if !text => number(v),
            _ => literal(t),
        };
        // A flag the file writes as true and false is a boolean: `TRUE`,
        // not 1, in Excel, where `TRUE = 1` does not hold (#654).
        // `1`, or `True` as a rule on such a column may say (#671).
        let flag_value = |t: &str| -> Option<f64> {
            match t.trim().to_ascii_lowercase().as_str() {
                "true" => Some(1.0),
                "false" => Some(0.0),
                other => other.parse().ok(),
            }
        };
        let truth = |v: f64| -> Option<String> {
            let yes = match v {
                1.0 => true,
                0.0 => false,
                _ => return None,
            };
            Some(
                match (self.target, yes) {
                    (Target::Python, true) => "True",
                    (Target::Python, false) => "False",
                    (_, true) => "TRUE",
                    (_, false) => "FALSE",
                }
                .to_string(),
            )
        };
        let operand = |o: &Operand, text: bool| -> Code {
            match o {
                // Compared with TRUE or FALSE as the file writes it.
                Operand::Column(c) if self.boolean(*c) => self.flag_column(*c),
                Operand::Column(c) => self.column(*c),
                Operand::Number(v) if text => Ok(literal(&regrex_core::expr::format_number(*v))),
                Operand::Number(v) => Ok(number(*v)),
                Operand::Formula(_, e) => self.expr(e),
                Operand::Text(t) => Ok(literal(t)),
            }
        };
        let op = |c: Cmp| match (c, self.target) {
            (Cmp::Lt, _) => "<",
            (Cmp::Le, _) => "<=",
            (Cmp::Gt, _) => ">",
            (Cmp::Ge, _) => ">=",
            (Cmp::Eq, Target::Python) => "==",
            (Cmp::Eq, _) => "=",
            (Cmp::Ne, Target::Python) => "!=",
            (Cmp::Ne, _) => "<>",
        };
        let both = |parts: Vec<String>| -> String {
            if parts.len() == 1 {
                return parts.into_iter().next().unwrap_or_default();
            }
            match self.target {
                Target::Sql => parts.join(" AND "),
                Target::Python => parts.join(" & "),
                Target::Excel => format!("AND({})", parts.join(", ")),
            }
        };
        let atom = |a: &Atom| -> Code {
            match a {
                // Dates compared with dates, all written as 2024-03-01,
                // need no count of days: `"paid" > "due"` (#617).
                Atom::Compare(parts, cmps)
                    if parts.len() == 2
                        && parts.iter().all(
                            |p| matches!(p, Operand::Column(c) if self.iso_dates(*c).is_some()),
                        ) =>
                {
                    let codes: Vec<String> = parts
                        .iter()
                        .filter_map(|p| match p {
                            Operand::Column(c) => self.iso_dates(*c),
                            _ => None,
                        })
                        .collect();
                    let s = format!("{} {} {}", codes[0], op(cmps[0]), codes[1]);
                    Ok(match self.target {
                        Target::Python => format!("({s})"),
                        _ => s,
                    })
                }
                Atom::Compare(parts, cmps) => {
                    let text = parts
                        .iter()
                        .any(|p| matches!(p, Operand::Column(c) if text_column(*c)));
                    let flag = parts
                        .iter()
                        .any(|p| matches!(p, Operand::Column(c) if self.boolean(*c)));
                    let codes = parts
                        .iter()
                        .map(|p| match p {
                            Operand::Number(v) if flag => {
                                truth(*v).map_or_else(|| operand(p, text), Ok)
                            }
                            Operand::Text(t) if flag => flag_value(t)
                                .and_then(truth)
                                .map_or_else(|| operand(p, text), Ok),
                            _ => operand(p, text),
                        })
                        .collect::<Result<Vec<_>, String>>()?;
                    let mut each: Vec<String> = cmps
                        .iter()
                        .enumerate()
                        .map(|(i, &c)| {
                            let s = format!("{} {} {}", codes[i], op(c), codes[i + 1]);
                            match self.target {
                                Target::Python => format!("({s})"),
                                _ => s,
                            }
                        })
                        .collect();
                    // Excel reads an empty cell as 0, so `D2 < 16` holds
                    // on a row with no age; the rule does not (#655).
                    if self.target == Target::Excel && !text {
                        let guards: Vec<String> = parts
                            .iter()
                            .zip(&codes)
                            .filter_map(|(p, code)| match p {
                                Operand::Column(c) if self.has_gaps(*c) && self.boolean(*c) => {
                                    Some(format!("NOT(ISBLANK({code}))"))
                                }
                                Operand::Column(c) if self.has_gaps(*c) => {
                                    Some(format!("ISNUMBER({code})"))
                                }
                                _ => None,
                            })
                            .collect();
                        each.splice(0..0, guards);
                    }
                    Ok(both(each))
                }
                Atom::In(o, set, negated) => {
                    let text = matches!(o, Operand::Column(c) if text_column(*c));
                    let left = operand(o, text)?;
                    let flag = matches!(o, Operand::Column(c) if self.boolean(*c));
                    let items: Vec<String> = set
                        .iter()
                        .map(
                            |v| match flag_value(v).and_then(|x| truth(x).filter(|_| flag)) {
                                Some(t) => t,
                                None => value(v, text),
                            },
                        )
                        .collect();
                    Ok(match (self.target, negated) {
                        (Target::Sql, false) => format!("{left} IN ({})", items.join(", ")),
                        (Target::Sql, true) => format!("{left} NOT IN ({})", items.join(", ")),
                        (Target::Python, false) => format!("{left}.isin([{}])", items.join(", ")),
                        (Target::Python, true) => format!("~{left}.isin([{}])", items.join(", ")),
                        (Target::Excel, _) => {
                            let eq: Vec<String> =
                                items.iter().map(|i| format!("{left} = {i}")).collect();
                            let any = if eq.len() == 1 {
                                eq[0].clone()
                            } else {
                                format!("OR({})", eq.join(", "))
                            };
                            if *negated {
                                format!("NOT({any})")
                            } else {
                                any
                            }
                        }
                    })
                }
            }
        };
        let text = text_column(rule.column);
        let flag = self.boolean(rule.column);
        let label = |l: &Label| -> Code {
            match &l.formula {
                Some(e) => self.expr(e),
                None => Ok(flag_value(&l.text)
                    .and_then(|v| truth(v).filter(|_| flag))
                    .unwrap_or_else(|| value(&l.text, text))),
            }
        };
        let cases = rule
            .branches
            .iter()
            .map(|b| {
                let conditions = b.all.iter().map(atom).collect::<Result<Vec<_>, String>>()?;
                Ok((both(conditions), label(&b.label)?))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let otherwise = match &rule.otherwise {
            Some(l) => label(l)?,
            // NumPy puts no NaN among text labels.
            None if text && self.target == Target::Python => "None".into(),
            None => self.missing(),
        };
        Ok(self.cases(&cases, &otherwise))
    }

    /// Whether column `c` has empty cells.
    fn has_gaps(&self, c: usize) -> bool {
        self.table.columns[c].iter().any(|v| !v.is_finite())
    }

    /// Column `c`, a flag written as true and false, as it is in the file.
    fn flag_column(&self, c: usize) -> Code {
        let name = &self.table.names[c];
        let position = self
            .loaded
            .header_position(name)
            .ok_or_else(|| format!("{name} is not a column of the file"))?;
        let header = &self.loaded.header[position];
        Ok(match self.target {
            Target::Sql => sql_name(header),
            Target::Python => format!("df[{}]", py_key(self.loaded, header)),
            Target::Excel => self.column_cell(position),
        })
    }

    /// Whether the file writes column `c` as `true` and `false` (any case).
    fn boolean(&self, c: usize) -> bool {
        let Some(position) = self.loaded.header_position(&self.table.names[c]) else {
            return false;
        };
        let mut any = false;
        for r in 0..self.loaded.rows.len() {
            let cell = self.loaded.rows.cell(r, position).trim();
            if crate::cells::is_missing(cell) {
                continue;
            }
            if !cell.eq_ignore_ascii_case("true") && !cell.eq_ignore_ascii_case("false") {
                return false;
            }
            any = true;
        }
        any
    }

    /// Column `c` as dates that compare as such, when it holds dates
    /// (no times) all written as 2024-03-01: the column itself in SQL and
    /// Excel, `pd.to_datetime` in Python.
    fn iso_dates(&self, c: usize) -> Option<String> {
        let name = &self.table.names[c];
        if self.converted(name) != Some(crate::cells::DATES_NOTE) {
            return None;
        }
        let position = self.loaded.header_position(name)?;
        let iso = (0..self.loaded.rows.len())
            .map(|r| self.loaded.rows.cell(r, position).trim())
            .filter(|c| !crate::cells::is_missing(c))
            .all(iso_date);
        if !iso {
            return None;
        }
        let header = &self.loaded.header[position];
        Some(match self.target {
            Target::Sql => sql_name(header),
            Target::Python => format!("pd.to_datetime(df[{}])", py_key(self.loaded, header)),
            Target::Excel => self.column_cell(position),
        })
    }

    fn missing(&self) -> String {
        match self.target {
            Target::Sql => "NULL".into(),
            Target::Python => "np.nan".into(),
            Target::Excel => "NA()".into(),
        }
    }

    /// Rounding to the column's decimals, as Regrex checks it. A column
    /// written with more than [`MAX_ROUNDED`] decimals holds floats as a
    /// program prints them (`7.083333333333333`): rounding it is no rule.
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
        // Multiplied or divided below, so a sum needs its brackets.
        let x = bracketed(code);
        let code = match rounding.rules.first() {
            None | Some(Rule::Round) => self.round(code, d),
            Some(Rule::Within(_)) => {
                note = Some(format!("{}, so no rounding is written", rounding.text));
                code.to_string()
            }
            // The product is rounded to 6 decimals first, so that 7.12 * 100
            // = 711.9999999 still gives 712 (Regrex allows the same slack).
            Some(Rule::Floor) => match self.target {
                Target::Sql => format!("(FLOOR(ROUND({x} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.floor(np.round({x} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("(INT(ROUND({x} * {scale}, 6)) / {scale})"),
            },
            Some(Rule::Ceil) => match self.target {
                Target::Sql => format!("(CEIL(ROUND({x} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.ceil(np.round({x} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("(-INT(-ROUND({x} * {scale}, 6)) / {scale})"),
            },
            Some(Rule::Truncate) => match self.target {
                Target::Sql => format!("(TRUNC(ROUND({x} * {scale}, 6)) / {scale})"),
                Target::Python => format!("(np.trunc(np.round({x} * {scale}, 6)) / {scale})"),
                Target::Excel => format!("TRUNC(ROUND({code}, {}), {d})", d + 6),
            },
            Some(Rule::Step(step)) => {
                let s = number(*step);
                match self.target {
                    Target::Sql => format!("(ROUND({x} / {s}) * {s})"),
                    Target::Python => format!("(np.vectorize(round)({x} / {s}) * {s})"),
                    Target::Excel => format!("(ROUND({x} / {s}, 0) * {s})"),
                }
            }
        };
        (code, note)
    }
}

/// How tightly a piece of code binds, loosest first: a sum must be put in
/// brackets to be multiplied, a product to be divided by.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tight {
    Sum,
    Product,
    /// `-x`: Excel reads `-x^2` as `(-x)^2`, so a power of it keeps brackets.
    Negated,
    Power,
    /// A column, a number or a function call.
    Atom,
}

/// Code put in brackets unless it is a single name, number or cell.
fn bracketed(code: &str) -> String {
    let single = code
        .chars()
        .all(|c| c.is_alphanumeric() || "_.\"'[]$".contains(c));
    if single {
        code.to_string()
    } else {
        format!("({code})")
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

/// Reads cells written as text the way Regrex reads them: `21 %` is 0.21,
/// `(396.83)` and `123.45-` are negative, currency signs, units and
/// thousands separators are left out.
const PY_NUMBER: &str = r#"def _number(column, decimal="."):
    """Numbers written as text, as Regrex reads them: 21 %, $1,234.50, (396.83), 123.45-."""
    text = column.astype(str).str.strip()
    negative = text.str.match(r"^\(.*\)$") | text.str.startswith("-") | text.str.endswith("-")
    percent = text.str.endswith("%")
    digits = text.str.replace(r"[^0-9.,]", "", regex=True)
    if decimal == ",":
        digits = digits.str.replace(".", "", regex=False).str.replace(",", ".", regex=False)
    else:
        digits = digits.str.replace(",", "", regex=False)
    value = pd.to_numeric(digits, errors="coerce")
    value = value.where(~negative, -value)
    return value.where(~percent, value / 100)


"#;

/// Reads durations written as text the way Regrex does (see
/// `cells::parse_duration`), in minutes.
const PY_MINUTES: &str = r#"_PER_UNIT = {
    "d": 1440, "day": 1440, "days": 1440,
    "h": 60, "hr": 60, "hrs": 60, "hour": 60, "hours": 60,
    "m": 1, "min": 1, "mins": 1, "minute": 1, "minutes": 1,
    "s": 1 / 60, "sec": 1 / 60, "secs": 1 / 60, "second": 1 / 60, "seconds": 1 / 60,
}


def _minutes(column):
    """Durations written as text, as Regrex reads them, in minutes: 2h 30m, 45 min, 1 day 3 hours."""
    def one(text):
        text = str(text).strip()
        parts = re.findall(r"(\d+(?:\.\d+)?)\s*([A-Za-z]+)", text)
        if not parts:
            return float("nan")
        total = sum(float(n) * _PER_UNIT.get(unit.lower(), float("nan")) for n, unit in parts)
        return -total if text.startswith("-") else total
    return column.map(one)


"#;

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

/// Whether `cell` is a date written as `2024-03-01`, maybe with a time
/// (`2024-03-01 07:02`, `2024-03-01T07:02:05`).
fn iso_date(cell: &str) -> bool {
    let b = cell.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    if !(digits(0..4)
        && b.get(4) == Some(&b'-')
        && digits(5..7)
        && b.get(7) == Some(&b'-')
        && digits(8..10))
    {
        return false;
    }
    match b.get(10) {
        None => true,
        Some(b' ' | b'T') => {
            let time = &cell[11..];
            let mut parts = time.split(':');
            let two = |p: Option<&str>| {
                p.is_some_and(|p| p.len() == 2 && p.bytes().all(|c| c.is_ascii_digit()))
            };
            two(parts.next())
                && two(parts.next())
                && parts.next().is_none_or(|sec| {
                    let whole = sec.split('.').next().unwrap_or("");
                    whole.len() == 2 && sec.bytes().all(|c| c.is_ascii_digit() || c == b'.')
                })
                && parts.next().is_none()
        }
        _ => false,
    }
}

/// Whether `cell` is a time or duration written `8:15`, `08:15:30` or
/// `125:00:10.5`: hours, then minutes and maybe seconds of two digits; or a
/// lap time, `1:24.857`: minutes, then seconds with a fraction.
fn plain_time(cell: &str) -> bool {
    if let Some((minutes, seconds)) = cell.split_once(':').filter(|(_, s)| !s.contains(':')) {
        if let Some((whole, fraction)) = seconds.split_once('.') {
            return (1..=3).contains(&minutes.len())
                && minutes.bytes().all(|c| c.is_ascii_digit())
                && whole.len() == 2
                && whole.bytes().all(|c| c.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.bytes().all(|c| c.is_ascii_digit());
        }
    }
    let mut parts = cell.split(':');
    let hours = parts.next().unwrap_or("");
    let two = |p: &str| p.len() == 2 && p.bytes().all(|c| c.is_ascii_digit());
    (1..=3).contains(&hours.len())
        && hours.bytes().all(|c| c.is_ascii_digit())
        && parts.next().is_some_and(two)
        && parts.next().is_none_or(|sec| {
            let (whole, fraction) = sec.split_once('.').unwrap_or((sec, "0"));
            two(whole) && !fraction.is_empty() && fraction.bytes().all(|c| c.is_ascii_digit())
        })
        && parts.next().is_none()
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

/// `x` for a term `-1 * x` (also `-1 * x / y` and `-1 * x * y`, as
/// `x / y` and `x * y`).
fn minus_one_times(e: &Expr) -> Option<Expr> {
    match e {
        Expr::Binary(BinaryOp::Mul, a, b) if matches!(**a, Expr::Const(c) if c == -1.0) => {
            Some((**b).clone())
        }
        Expr::Binary(op @ (BinaryOp::Mul | BinaryOp::Div), a, b) => {
            minus_one_times(a).map(|x| Expr::binary(*op, x, (**b).clone()))
        }
        _ => None,
    }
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
            rows_with_extra_cells: Vec::new(),
            sheet_origin: (0, 0),
            file_columns: Vec::new(),
            pandas_names: Vec::new(),
            second_header_line: false,
            ignored: Vec::new(),
            sheet_read: None,
            sheet: None,
            formulas_without_values: Vec::new(),
        }
    }

    #[test]
    fn a_flag_written_true_and_false_is_a_boolean() {
        // alone = TRUE when sibsp = 0 and parch = 0 (#654), and a rule
        // that reads it.
        let mut text = String::from("sibsp,parch,alone,label\n");
        for i in 0..40usize {
            let (s, p) = (i % 3, i % 2);
            let alone = s == 0 && p == 0;
            let label = if alone { "solo" } else { "group" };
            text.push_str(&format!(
                "{s},{p},{},{label}\n",
                if alone { "True" } else { "False" }
            ));
        }
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let rule = |column: &str, rule: &str| crate::report::RuleJson {
            column: column.into(),
            rule: rule.into(),
            inputs: Vec::new(),
            matched_rows: 40,
            checked_rows: 40,
            wrong_count: 0,
            wrong_rows: Vec::new(),
            wrong: Vec::new(),
        };
        let rules = [
            rule("alone", "1 when sibsp = 0 and parch = 0, else 0"),
            rule("label", "solo when alone = 1, else group"),
        ];
        let code = |t: Target| {
            export_rules(&loaded, &loaded.table, &rules, t)
                .into_iter()
                .map(|e| e.code.unwrap_or_else(|| panic!("{:?}", e.note)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            code(Target::Excel),
            [
                "IF(AND(A2 = 0, B2 = 0), TRUE, FALSE)",
                "IF(C2 = TRUE, \"solo\", \"group\")"
            ]
        );
        assert!(
            code(Target::Python)[0].ends_with("[True], default=False)"),
            "{:?}",
            code(Target::Python)
        );
        assert!(
            code(Target::Sql)[1].contains("\"alone\" = TRUE"),
            "{:?}",
            code(Target::Sql)
        );
    }

    #[test]
    fn excel_rules_skip_empty_cells_as_the_rule_does() {
        // who = child when age < 16; otherwise by sex, with ages missing
        // (#655): Excel reads an empty age as 0, a child.
        let mut text = String::from("age,sex,who\n");
        for i in 0..60usize {
            let age = (i * 7) % 60 + 1;
            let sex = if i % 2 == 0 { "male" } else { "female" };
            let who = match (age < 16, sex) {
                (true, _) => "child",
                (false, "male") => "man",
                _ => "woman",
            };
            let age = if i % 9 == 0 {
                String::new()
            } else {
                age.to_string()
            };
            text.push_str(&format!("{age},{sex},{who}\n"));
        }
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let rule = crate::report::RuleJson {
            column: "who".into(),
            rule: "child when age < 16; otherwise man when sex = male; woman when sex = female"
                .into(),
            inputs: Vec::new(),
            matched_rows: 60,
            checked_rows: 60,
            wrong_count: 0,
            wrong_rows: Vec::new(),
            wrong: Vec::new(),
        };
        let code = export_rules(&loaded, &loaded.table, &[rule], Target::Excel)
            .remove(0)
            .code
            .unwrap();
        assert!(
            code.starts_with("IF(AND(ISNUMBER(A2), A2 < 16), \"child\""),
            "{code}"
        );
    }

    #[test]
    fn python_reads_unnamed_and_repeated_columns_as_pandas_names_them() {
        // A blank name (the index pandas writes) and a name given twice
        // (#656).
        let mut text = String::from(",a,a,b\n");
        for i in 0..30 {
            text.push_str(&format!("{i},{},{},{}\n", i + 1, 2 * (i + 1), 3 * i));
        }
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(
            loaded.pandas_names,
            [(0, "Unnamed: 0".to_string()), (2, "a.1".to_string())]
        );
        let table = &loaded.table;
        let col = |n: &str| table.names.iter().position(|x| x == n).unwrap();
        let (unnamed, second) = (col("column1"), col("a_2"));
        let d = |target: usize, formula: Expr| {
            regrex_core::check_formula(table, target, &formula, &regrex_core::ScanConfig::default())
        };
        let times = |k: f64, c: usize| {
            Expr::Binary(
                regrex_core::expr::BinaryOp::Mul,
                Box::new(Expr::Const(k)),
                Box::new(Expr::Var(c)),
            )
        };
        let derived = [
            d(col("b"), times(3.0, unnamed)),
            d(second, times(2.0, col("a"))),
        ];
        let code: Vec<String> = export_on(&loaded, table, &derived, Target::Python)
            .into_iter()
            .map(|e| e.code.unwrap_or_default())
            .collect();
        assert!(code[0].contains(r#"df["Unnamed: 0"]"#), "{code:?}");
        assert!(code[1].contains(r#"df["a"]"#), "{code:?}");
        let reads_second = [d(col("b"), times(1.5, second))];
        let code = export_on(&loaded, table, &reads_second, Target::Python).remove(0);
        assert!(code.code.unwrap_or_default().contains(r#"df["a.1"]"#));
    }

    #[test]
    fn a_text_column_set_by_another_is_a_lookup() {
        // region = set by country (#636).
        let codes = [
            ("AR", "SA"),
            ("BR", "SA"),
            ("CL", "SA"),
            ("CN", "AS"),
            ("DE", "EU"),
            ("ES", "EU"),
            ("FR", "EU"),
            ("IN", "AS"),
            ("IT", "EU"),
            ("JP", "AS"),
            ("KR", "AS"),
        ];
        let mut text = String::from("country,amount,region\n");
        for i in 0..200usize {
            let (c, r) = codes[i * 7 % codes.len()];
            text.push_str(&format!("{c},{},{r}\n", 10 + i % 90));
        }
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let sql = export_lookups(&loaded, Target::Sql);
        assert_eq!(sql.len(), 1, "{sql:?}");
        let code = sql[0].code.as_deref().unwrap();
        assert!(
            code.starts_with("CASE \"country\" WHEN 'AR' THEN 'SA' WHEN 'BR'"),
            "{code}"
        );
        assert!(code.ends_with("WHEN 'KR' THEN 'AS' END"), "{code}");
        let py = export_lookups(&loaded, Target::Python);
        assert!(
            py[0]
                .code
                .as_deref()
                .unwrap()
                .contains(".map({\"AR\": \"SA\""),
            "{py:?}"
        );
        let xl = export_lookups(&loaded, Target::Excel);
        assert!(
            xl[0]
                .code
                .as_deref()
                .unwrap()
                .starts_with("SWITCH(A2, \"AR\", \"SA\""),
            "{xl:?}"
        );
    }

    #[test]
    fn rules_are_exported_in_each_language() {
        // grade bands and a flag by a text column (#617).
        let text = format!(
            "total,sex,grade,alone\n{}",
            "55,m,F,1\n72,f,C,0\n91,m,A,1\n40,f,F,0\n".repeat(4)
        );
        let loaded = crate::load_bytes("t.csv", text.as_bytes(), None).unwrap();
        let rule = |column: &str, rule: &str| crate::report::RuleJson {
            column: column.into(),
            rule: rule.into(),
            inputs: Vec::new(),
            matched_rows: 3,
            checked_rows: 3,
            wrong_count: 0,
            wrong_rows: Vec::new(),
            wrong: Vec::new(),
        };
        let rules = [
            rule(
                "grade",
                "F when total < 60; C when 60 <= total < 90; A when total >= 90",
            ),
            rule("alone", "1 when sex in {m, x}, else 0"),
        ];
        let code = |target| -> Vec<String> {
            export_rules(&loaded, &loaded.table, &rules, target)
                .into_iter()
                .map(|e| e.code.unwrap_or_else(|| e.note.unwrap_or_default()))
                .collect()
        };
        assert_eq!(
            code(Target::Sql),
            [
                "CASE WHEN \"total\" < 60 THEN 'F' WHEN 60 <= \"total\" AND \"total\" < 90 THEN 'C' WHEN \"total\" >= 90 THEN 'A' ELSE NULL END",
                "CASE WHEN \"sex\" IN ('m', 'x') THEN 1 ELSE 0 END",
            ]
        );
        assert_eq!(
            code(Target::Python)[0],
            "np.select([(df[\"total\"] < 60), (60 <= df[\"total\"]) & (df[\"total\"] < 90), (df[\"total\"] >= 90)], [\"F\", \"C\", \"A\"], default=None)"
        );
        assert_eq!(
            code(Target::Excel)[1],
            "IF(OR(B2 = \"m\", B2 = \"x\"), 1, 0)"
        );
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
    fn a_term_times_minus_one_is_subtracted() {
        use regrex_core::{BinaryOp, Expr};
        let names = ["x".to_string(), "y".to_string()];
        let term = Expr::binary(
            BinaryOp::Mul,
            Expr::Const(-1.0),
            Expr::binary(BinaryOp::Div, Expr::Var(0), Expr::Const(2.0)),
        );
        let expr = Expr::binary(BinaryOp::Add, term, Expr::Const(1.0));
        let d = DerivedColumn::new(1, expr, &names, 2, 2);
        let code = export(&loaded(), &[d], Target::Excel)[0]
            .code
            .clone()
            .unwrap();
        assert_eq!(code, "1 - B2 / 2");
    }

    #[test]
    fn one_over_a_count_divides() {
        // A fitted 1/365 is exported as the report writes it (#519).
        use regrex_core::{BinaryOp, Expr};
        let names = ["x".to_string(), "y".to_string()];
        let expr = Expr::binary(BinaryOp::Mul, Expr::Const(1.0 / 365.0), Expr::Var(0));
        let d = DerivedColumn::new(1, expr, &names, 2, 2);
        let code = export(&loaded(), &[d], Target::Excel)[0]
            .code
            .clone()
            .unwrap();
        assert_eq!(code, "B2 / 365");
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
                "ABS(\"x\" - 2)",
                "np.abs(df[\"x\"] - 2)",
                "ABS(B2 - 2)",
            ),
            ("x^1.5", "POWER(\"x\", 1.5)", "df[\"x\"] ** 1.5", "B2^1.5"),
            ("sqrt(x)", "SQRT(\"x\")", "np.sqrt(df[\"x\"])", "SQRT(B2)"),
            ("log(x)", "LN(\"x\")", "np.log(df[\"x\"])", "LN(B2)"),
            ("exp(-x)", "EXP(-\"x\")", "np.exp(-df[\"x\"])", "EXP(-B2)"),
            ("x^2", "POWER(\"x\", 2)", "df[\"x\"] ** 2", "B2^2"),
            // Brackets only where a person would write them.
            (
                "100 - 100 * y / x",
                "100 - 100 * \"y\" * 1.0 / \"x\"",
                "100 - 100 * df[\"y\"] / df[\"x\"]",
                "100 - 100 * C2 / B2",
            ),
            (
                "(x + y) * 2 - (x - y)",
                "(\"x\" + \"y\") * 2 - (\"x\" - \"y\")",
                "(df[\"x\"] + df[\"y\"]) * 2 - (df[\"x\"] - df[\"y\"])",
                "(B2 + C2) * 2 - (B2 - C2)",
            ),
            (
                "x / (y * 2)",
                "\"x\" * 1.0 / (\"y\" * 2)",
                "df[\"x\"] / (df[\"y\"] * 2)",
                "B2 / (C2 * 2)",
            ),
            ("(-x)^2", "POWER(-\"x\", 2)", "(-df[\"x\"]) ** 2", "(-B2)^2"),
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
        l.converted = vec![("x".into(), "numbers inside codes".into())];
        let e = &export(&l, &[derived("2 * x")], Target::Python)[0];
        assert!(e.code.is_none());
        assert!(e.note.as_deref().unwrap().contains("numbers inside codes"));
    }

    #[test]
    fn date_inputs_are_exported_as_days_or_minutes_since_1970() {
        let csv = b"start,end,minutes\n2024-03-01 07:02,2024-03-01 08:56,114\n2024-03-01 09:10,2024-03-01 09:40,30\n2024-03-02 23:50,2024-03-03 00:20,30\n";
        let l = crate::load_bytes("t.csv", csv, None).unwrap();
        let d = derived_on(&l, "end - start");
        let code = |t| export(&l, std::slice::from_ref(&d), t)[0].code.clone();
        let python = code(Target::Python).unwrap();
        assert!(python.contains("pd.to_datetime(df[\"end\"])"), "{python}");
        assert!(python.contains("pd.Timedelta(minutes=1)"), "{python}");
        assert_eq!(
            code(Target::Excel).unwrap(),
            "ROUND(((B2 - DATE(1970, 1, 1)) * 1440) - ((A2 - DATE(1970, 1, 1)) * 1440), 0)"
        );
        assert!(code(Target::Sql).is_none());
        assert!(render(
            &export(&l, std::slice::from_ref(&d), Target::Python),
            Target::Python,
            "t"
        )
        .contains("import pandas as pd"));
        // Dates written day first could be read the other way round by pandas.
        let l = crate::load_bytes("t.csv", b"start,end,days\n31/01/2024,02/02/2024,2\n28/02/2024,05/03/2024,6\n15/03/2024,16/03/2024,1\n", None).unwrap();
        let d = derived_on(&l, "end - start");
        assert!(export(&l, std::slice::from_ref(&d), Target::Python)[0]
            .code
            .is_none());
        assert!(export(&l, std::slice::from_ref(&d), Target::Excel)[0]
            .code
            .is_some());
    }

    #[test]
    fn time_inputs_are_exported_as_minutes() {
        let csv = b"start,end,minutes\n07:02,08:56,114\n09:10,09:40,30\n9:05,10:20:30,75.5\n";
        let l = crate::load_bytes("t.csv", csv, None).unwrap();
        let d = derived_on(&l, "end - start");
        let code = |t| export(&l, std::slice::from_ref(&d), t)[0].code.clone();
        let python = code(Target::Python).unwrap();
        assert!(python.contains("pd.to_timedelta(df[\"end\"]"), "{python}");
        assert!(code(Target::Excel)
            .unwrap()
            .contains("(B2 * 1440) - (A2 * 1440)"));
        assert!(code(Target::Sql).is_none());
        assert!(render(
            &export(&l, std::slice::from_ref(&d), Target::Python),
            Target::Python,
            "t"
        )
        .contains("import pandas as pd"));
        assert!(plain_time("125:00:10.5") && !plain_time("8:15 PM") && !plain_time("8:5"));
        assert!(plain_time("1:24.857") && !plain_time("1:24."));
    }

    #[test]
    fn date_and_time_columns_computed_by_a_formula_are_written_back() {
        let csv =
            b"start,minutes,end\n07:02,114,08:56\n09:10,30,09:40\n09:05,75,10:20\n11:00,60,12:00\n";
        let l = crate::load_bytes("t.csv", csv, None).unwrap();
        let d = derived_on(&l, "start + minutes");
        let code = |t| export(&l, std::slice::from_ref(&d), t)[0].clone();
        let excel = code(Target::Excel);
        assert_eq!(
            excel.code.as_deref(),
            Some("ROUND((A2 * 1440) + B2, 0) / 1440")
        );
        assert!(excel.note.unwrap().contains("as times"));
        assert!(code(Target::Python)
            .code
            .unwrap()
            .starts_with("pd.to_timedelta("));
        assert!(code(Target::Sql).code.is_none());
    }

    #[test]
    fn durations_written_as_text_are_read_in_python() {
        let csv =
            b"task,duration,rate,cost\nA,2h 30m,40,100\nB,1h 15m,40,50\nC,45m,60,45\nD,3h,20,60\n";
        let l = crate::load_bytes("t.csv", csv, None).unwrap();
        let d = derived_on(&l, "duration * rate / 60");
        let e = export(&l, std::slice::from_ref(&d), Target::Python);
        assert!(
            e[0].code
                .as_deref()
                .unwrap()
                .contains("_minutes(df[\"duration\"])"),
            "{e:?}"
        );
        let code = render(&e, Target::Python, "t");
        assert!(
            code.contains("import re") && code.contains("def _minutes(column):"),
            "{code}"
        );
        assert!(export(&l, std::slice::from_ref(&d), Target::Excel)[0]
            .code
            .is_none());
    }

    #[test]
    fn values_with_an_uncertainty_are_read_without_it_in_python() {
        let csv = "mass (g),volume (mL),density\n11.05 ± 0.01,17.25 ± 0.05,0.641\n39.37 ± 0.01,6.59 ± 0.05,5.974\n20.00 ± 0.01,4.00 ± 0.05,5\n";
        let l = crate::load_bytes("t.csv", csv.as_bytes(), None).unwrap();
        let d = derived_on(&l, "mass / volume");
        let e = &export(&l, std::slice::from_ref(&d), Target::Python)[0];
        let code = e.code.as_deref().unwrap();
        assert!(
            code.contains("pd.to_numeric(df[\"mass (g)\"].astype(str).str.split("),
            "{code}"
        );
        assert!(!code.contains("_number("), "{code}");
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
    fn numbers_written_as_text_are_read_in_python_and_left_out_elsewhere() {
        let l = crate::load_bytes(
            "p.csv",
            b"net,rate,vat\n100,21 %,21\n200,10 %,20\n50,4 %,2\n",
            None,
        )
        .unwrap();
        let d = derived_on(&l, "net * rate");
        let python = &export(&l, std::slice::from_ref(&d), Target::Python)[0];
        assert!(
            python
                .code
                .as_deref()
                .unwrap()
                .contains("_number(df[\"rate\"])"),
            "{python:?}"
        );
        let text = render(std::slice::from_ref(python), Target::Python, "p");
        assert!(
            text.contains("def _number(") && text.contains("import pandas as pd"),
            "{text}"
        );
        let sql = &export(&l, std::slice::from_ref(&d), Target::Sql)[0];
        assert!(sql
            .note
            .as_deref()
            .unwrap()
            .contains("rate is written as text, such as \"21 %\""));
        // A spreadsheet reads 21% as 0.21, but not 21 % with a space.
        let p = crate::load_bytes("p.csv", b"net,rate\n100,21%\n50,10%\n80,4%\n", None).unwrap();
        let d = derived_on(&p, "net * rate");
        let excel = &export(&p, std::slice::from_ref(&d), Target::Excel)[0];
        assert!(
            excel.code.as_deref().is_some_and(|c| c.contains("A2 * B2")),
            "{excel:?}"
        );
        assert!(
            export(&l, &[derived_on(&l, "net * rate")], Target::Excel)[0]
                .code
                .is_none()
        );
        // A spreadsheet reads 2,5 as a number in a language with a decimal comma.
        let l =
            crate::load_bytes("c.csv", b"a;b;c\n1,5;2;3,5\n2,5;1;3,5\n0,5;4;4,5\n", None).unwrap();
        let d = derived_on(&l, "a + b");
        assert!(export(&l, std::slice::from_ref(&d), Target::Excel)[0]
            .code
            .is_some());
        let python = &export(&l, &[d], Target::Python)[0];
        assert!(
            python
                .code
                .as_deref()
                .unwrap()
                .contains("_number(df[\"a\"], \",\")"),
            "{python:?}"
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
