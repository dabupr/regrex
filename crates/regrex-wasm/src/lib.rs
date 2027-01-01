//! WebAssembly bindings used by the Regrex web app.
//!
//! The browser loads a file once into a [`Dataset`], then asks for one column
//! at a time so it can show progress. Everything crosses the boundary as
//! JSON strings, using the same report format as the command-line tool.

mod chart;

use regrex_io::library_search;

use regrex_core::parse::parse_expr;
use regrex_core::{
    check_formula, explain_column_detailed, find_copies, search, DerivedColumn, Explanation,
    NearMiss, ScanConfig, ScanEvent, SearchConfig,
};
use regrex_io::report::{relations, DerivedJson, EquivalentJson, FitReport, NearMissJson};
use regrex_io::Loaded;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

/// Number of rows shown in the preview of a file.
const PREVIEW_ROWS: usize = 20;

/// A file loaded in memory.
/// A column, the `ignore` list and the sample size of a search on a sample.
type SampleKey = (String, Vec<String>, usize);

#[wasm_bindgen]
pub struct Dataset {
    loaded: Loaded,
    /// Formulas found by [`Dataset::explain`] with the `ignore` list they
    /// were found with, for [`Dataset::review`].
    found: RefCell<(Vec<String>, Vec<DerivedColumn>)>,
    /// Copies of other columns ([`find_copies`]) with the `ignore` list and
    /// `min_match` they were found with: found once, used for every column.
    copies: RefCell<Option<CopiesCache>>,
    /// The table without the last `ignore` list's columns, kept so that
    /// explaining each column of a wide file does not copy the whole table.
    table: RefCell<Option<(Vec<String>, Rc<regrex_core::Table>)>>,
    /// How a second file was matched with this one, if one was given.
    joined: Option<JoinedJson>,
    /// What the search of each column on a sample found, by column, `ignore`
    /// list and sample size: kept by a `sample_only` search so that
    /// confirming it on all rows does not search the sample again.
    sampled: RefCell<std::collections::HashMap<SampleKey, Explanation>>,
    /// The rows of the last chart drawn, kept for zooming in.
    chart: RefCell<Option<chart::Prepared>>,
    /// The roles and order of the columns, for charts, made once.
    profile: std::cell::OnceCell<regrex_core::Profile>,
}

/// What [`Dataset::chart`] returns: what to draw, as JSON, and the points,
/// `chart::STRIDE` numbers each (x, y, row from 1, group, broken, rows it
/// stands for), as a `Float64Array` that the worker hands over without
/// copying.
#[wasm_bindgen]
pub struct Chart {
    meta: String,
    points: Vec<f64>,
}

#[wasm_bindgen]
impl Chart {
    #[wasm_bindgen(getter)]
    pub fn meta(&self) -> String {
        self.meta.clone()
    }

    /// The points; empties them, so call it once.
    pub fn take_points(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.points)
    }
}

/// See [`Dataset::copies`].
struct CopiesCache {
    ignore: Vec<String>,
    min_match: f64,
    copies: Vec<Option<DerivedColumn>>,
}

/// Summary of a loaded file, returned by [`Dataset::info`].
#[derive(Serialize)]
struct Info<'a> {
    rows: usize,
    /// Lines above the header that were left out (a title, a date, a blank
    /// line), see [`regrex_io::header_line`].
    lines_above_header: usize,
    header: &'a [String],
    preview: Vec<regrex_io::Row<'a>>,
    sheets: &'a [String],
    columns: Vec<ColumnInfo<'a>>,
    skipped: &'a [String],
    /// Text columns read as categories (not in `columns`, which are the
    /// numbers formulas are searched for).
    categories: &'a [String],
    /// How the table is laid out and what each column is for.
    structure: regrex_io::report::StructureJson,
    /// Relations between text columns (`key = line + "|" + track`).
    text_relations: Vec<regrex_io::report::TextRelationJson>,
    /// Flags and categories set by a condition on other columns.
    rules: Vec<regrex_io::report::RuleJson>,
    /// How the rows of a second file were matched, when one was given.
    joined: Option<JoinedJson>,
}

/// How the rows of a second file were matched with the first.
#[derive(Serialize, Clone)]
struct JoinedJson {
    /// Name of the second file.
    file: String,
    /// Columns matched on.
    keys: Vec<String>,
    /// Rows of the first file with a match.
    matched: usize,
    /// Rows of the first file.
    rows: usize,
    /// Rows of the second file left out because their keys repeat.
    repeated: usize,
    /// For a match on the nearest point, the median distance.
    median_distance: Option<f64>,
    /// Columns added with where each point falls along the other file's
    /// line and how far to its right.
    along: Vec<String>,
}

#[derive(Serialize)]
struct ColumnInfo<'a> {
    name: &'a str,
    decimals: Option<u32>,
    missing: usize,
    /// How the cells were read when they are not plain numbers, such as
    /// `times as minutes`.
    read_as: Option<&'a str>,
    /// Different values, counting up to [`MAX_DISTINCT`].
    distinct: usize,
    /// Whether every present value is larger than the one before (as in a
    /// row number or an ID).
    increasing: bool,
}

/// Different values counted in [`ColumnInfo::distinct`]: enough to tell
/// constants, flags and codes from measurements.
const MAX_DISTINCT: usize = 1000;

/// Different finite values in `values`, up to `limit`.
fn distinct(values: &[f64], limit: usize) -> usize {
    let mut seen = std::collections::HashSet::new();
    for v in values.iter().filter(|v| v.is_finite()) {
        seen.insert(v.to_bits());
        if seen.len() >= limit {
            break;
        }
    }
    seen.len()
}

/// Whether the present values only go up.
fn increasing(values: &[f64]) -> bool {
    let present: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    present.len() > 1 && present.windows(2).all(|w| w[1] > w[0])
}

/// Options for [`Dataset::explain`], as JSON. Every field is optional.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ExplainOptions {
    /// Columns that may not be used as inputs (for example IDs).
    ignore: Vec<String>,
    min_match: Option<f64>,
    max_size: Option<usize>,
    /// How far to look: `fast`, `normal` (default) or `deep`, as
    /// `regrex scan --depth`. The other options change it further.
    depth: Option<String>,
    /// Fitted constants allowed inside a formula.
    max_params: Option<usize>,
    /// Small random samples searched when a few rows spoil the fit.
    small_samples: Option<usize>,
    /// Allowed operators: `+ - * / ^ sqrt exp log sin cos div mod`. `-`
    /// also allows negation and `^` squares; `div` and `mod` are only tried
    /// on whole numbers. Missing means all.
    operators: Option<Vec<String>>,
    /// Relative tolerance for a row to match when the column's decimals are
    /// unknown.
    rel_tolerance: Option<f64>,
    /// How many of the most correlated columns are tried as inputs.
    max_inputs: Option<usize>,
    /// Formulas per column, the main one included (1 to 5, default 2).
    max_formulas: Option<usize>,
    /// Search again with formulas up to this size, but only for columns
    /// that `max_size` does not explain well. Much faster than starting
    /// with the larger size, which most columns do not need.
    deepen_to: Option<usize>,
    /// Only try the formulas of the built-in library instead of searching.
    library_only: bool,
    /// With `library_only`, only the formulas of this domain (such as
    /// `finance`). Missing means every domain.
    domain: Option<String>,
    /// Only search these rows (numbered from 1), as when a near miss holds
    /// on part of the file. Row numbers in the answer are still those of
    /// the file.
    rows: Option<Vec<usize>>,
    /// Only search the rows where this formula for the column (written with
    /// column names, as a near miss gives it) does not hold: what the rest
    /// of the rows follow.
    failing: Option<String>,
    /// Search a sample of about this many rows (blocks spread over the
    /// file), then check on all rows the formula found there, as
    /// `regrex scan --quick`. A column without a formula on the sample is
    /// not searched on all rows. Ignored on small files and with `rows`.
    sample: Option<usize>,
    /// With `sample`, only search the sample and answer with what it
    /// found there, its rows counted on the sample: a quick first look.
    /// The same search with `sample` and without `sample_only` then
    /// checks it on all rows, without searching the sample again.
    sample_only: bool,
}

impl ExplainOptions {
    fn scan_config(&self) -> Result<ScanConfig, JsError> {
        let depth = match &self.depth {
            None => regrex_core::Depth::Normal,
            Some(d) => d.parse().map_err(js_error)?,
        };
        let mut config = ScanConfig::with_depth(depth);
        if let Some(m) = self.min_match.filter(|m| m.is_finite()) {
            config.min_match = m.clamp(0.0, 1.0);
        }
        if let Some(s) = self.max_size {
            config.search.max_size = s.clamp(1, 9);
        }
        if let Some(p) = self.max_params {
            config.search.max_params = p.min(3);
        }
        if let Some(t) = self.rel_tolerance.filter(|t| t.is_finite()) {
            config.rel_tolerance = t.clamp(0.0, 0.5);
        }
        if let Some(n) = self.max_inputs {
            config.max_inputs = n.clamp(1, 12);
        }
        if let Some(n) = self.max_formulas {
            config.max_formulas = n.clamp(1, 5);
        }
        if let Some(n) = self.small_samples {
            config.small_samples = n.min(16);
        }
        if let Some(ops) = &self.operators {
            regrex_io::operators::restrict_operators(&mut config, ops).map_err(js_error)?;
        }
        Ok(config)
    }
}

/// Whether a formula was found and the rows it misses are few enough to be
/// mistakes in the data rather than a sign that a longer formula is needed.
fn explained_well(found: Option<&DerivedColumn>) -> bool {
    found.is_some_and(|d| d.exceptions.len() as f64 <= 0.05 * d.checked as f64)
}

/// Whether `name` reads as one name in a formula: letters, digits, `_`
/// and `#`, not starting with a digit.
fn plain_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '#')
}

/// Parses a formula as the scan writes it, with column names as they are:
/// `line total / qty (pcs)`, `sum - stats.b`. Names that are not plain
/// words stand in for placeholders first, the longest first, where they
/// are not part of a longer word.
fn parse_shown(
    text: &str,
    names: &[&str],
) -> Result<regrex_core::Expr, regrex_core::parse::ParseError> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
    let mut odd: Vec<usize> = (0..names.len())
        .filter(|&i| !plain_name(names[i]) && names[i].trim().parse::<f64>().is_err())
        .collect();
    if odd.is_empty() {
        return parse_expr(text, names);
    }
    odd.sort_by_key(|&i| std::cmp::Reverse(names[i].len()));
    let placeholder = |i: usize| format!("regrex_column_{i}_");
    let mut shown = text.to_string();
    for &i in &odd {
        let name = names[i];
        let mut out = String::with_capacity(shown.len());
        let mut rest = shown.as_str();
        while let Some(at) = rest.find(name) {
            let before = rest[..at].chars().next_back();
            let after = rest[at + name.len()..].chars().next();
            let alone = !(before.is_some_and(word) && name.starts_with(word))
                && !(after.is_some_and(word) && name.ends_with(word));
            out.push_str(&rest[..at]);
            if alone {
                out.push_str(&placeholder(i));
            } else {
                out.push_str(name);
            }
            rest = &rest[at + name.len()..];
        }
        out.push_str(rest);
        shown = out;
    }
    let holders: Vec<String> = (0..names.len())
        .map(|i| {
            if odd.contains(&i) {
                placeholder(i)
            } else {
                names[i].to_string()
            }
        })
        .collect();
    let holders: Vec<&str> = holders.iter().map(String::as_str).collect();
    parse_expr(&shown, &holders)
}

/// Options for [`Dataset::review`], as JSON.
#[derive(Deserialize, Default)]
#[serde(default)]
struct ReviewOptions {
    /// Columns left out of the table, as for [`Dataset::explain`].
    ignore: Vec<String>,
    /// Derived columns to diagnose together, instead of those this worker
    /// found.
    derived: Option<Vec<ReviewItem>>,
}

/// The parts of a derived column (as [`Dataset::explain`] returns it)
/// needed to diagnose its exceptions again.
#[derive(Deserialize)]
struct ReviewItem {
    column: String,
    formula: String,
    matched_rows: usize,
    checked_rows: usize,
    /// Numbered from 1.
    exception_rows: Vec<usize>,
    #[serde(default)]
    other: Option<ReviewOther>,
    #[serde(default)]
    more_formulas: Vec<ReviewOther>,
    #[serde(default)]
    copy_of: Option<String>,
    /// For an approximate relation, its largest error.
    #[serde(default)]
    within: Option<f64>,
    /// How the column is rounded ("truncated", "within 0.2"), which ends
    /// `formula`.
    #[serde(default)]
    rounding: Option<String>,
}

#[derive(Deserialize)]
struct ReviewOther {
    formula: String,
    /// Numbered from 1.
    rows: Vec<usize>,
}

impl ReviewItem {
    fn rebuild(&self, table: &regrex_core::Table) -> Option<DerivedColumn> {
        let target = table.names.iter().position(|n| *n == self.column)?;
        let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
        // "200 * z / (x + y), within 0.2" is the formula and how the column
        // is rounded.
        let text = self
            .rounding
            .as_ref()
            .and_then(|r| self.formula.strip_suffix(r.as_str()))
            .and_then(|f| f.strip_suffix(", "))
            .unwrap_or(&self.formula);
        let formula = parse_shown(text, &names).ok()?;
        let rows = |r: &[usize]| {
            r.iter()
                .filter_map(|r| r.checked_sub(1))
                .collect::<Vec<_>>()
        };
        let other_formula = |o: &ReviewOther| {
            Some(regrex_core::scan::OtherFormula {
                formula_text: o.formula.clone(),
                formula: parse_shown(&o.formula, &names).ok()?,
                rows: rows(&o.rows),
                split: None,
            })
        };
        let other = match &self.other {
            Some(o) => Some(other_formula(o)?),
            None => None,
        };
        let more = self
            .more_formulas
            .iter()
            .map(other_formula)
            .collect::<Option<Vec<_>>>()?;
        let mut d = DerivedColumn::new(target, formula, &[], self.matched_rows, self.checked_rows);
        // As saved, not as written again.
        d.formula_text = self.formula.clone();
        d.exceptions = rows(&self.exception_rows);
        d.other = other;
        d.more = more;
        d.copy = self.copy_of.is_some();
        d.within = self.within;
        Some(d)
    }
}

/// Options for [`Dataset::fit`], as JSON.
#[derive(Deserialize, Default)]
#[serde(default)]
struct FitOptions {
    inputs: Vec<String>,
    max_size: Option<usize>,
    results: Option<usize>,
}

fn js_error(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

#[wasm_bindgen]
impl Dataset {
    /// Loads a CSV file or a spreadsheet from its bytes. With a second
    /// file, its rows are matched with those of the first on the columns
    /// both have (see [`regrex_io::join()`]).
    #[wasm_bindgen(constructor)]
    pub fn new(
        file_name: &str,
        bytes: &[u8],
        sheet: Option<String>,
        with_name: Option<String>,
        with_bytes: Option<Vec<u8>>,
    ) -> Result<Dataset, JsError> {
        let mut loaded =
            regrex_io::load_bytes(file_name, bytes, sheet.as_deref()).map_err(js_error)?;
        let mut joined = None;
        if let (Some(name), Some(other)) = (with_name, with_bytes) {
            let b = regrex_io::load_bytes(&name, &other, None).map_err(js_error)?;
            let stem = name
                .rsplit_once('.')
                .map_or(name.as_str(), |(s, _)| s)
                .to_string();
            let (j, how) = regrex_io::join(&loaded, &b, &stem).map_err(js_error)?;
            loaded = j;
            joined = Some(JoinedJson {
                file: name,
                keys: how.keys,
                matched: how.matched,
                rows: how.rows,
                repeated: how.repeated,
                median_distance: how.median_distance,
                along: how.along,
            });
        }
        Ok(Dataset {
            loaded,
            found: RefCell::default(),
            copies: RefCell::default(),
            table: RefCell::default(),
            joined,
            sampled: RefCell::default(),
            chart: RefCell::default(),
            profile: std::cell::OnceCell::new(),
        })
    }

    /// Checks the formulas of a saved report (the JSON of "Download JSON",
    /// `regrex scan --json` or `--agent`) on this file, without searching:
    /// see [`regrex_io::recheck`].
    pub fn check_report(&self, report_json: &str, report_name: &str) -> Result<String, JsError> {
        let saved: serde_json::Value = serde_json::from_str(report_json)
            .map_err(|e| js_error(format!("{report_name} is not a JSON file: {e}")))?;
        regrex_io::recheck::recheck("this file", &self.loaded, &saved, report_name)
            .map(|r| r.to_json())
            .map_err(js_error)
    }

    /// Column names, preview rows, sheets and per-column details, as JSON.
    pub fn info(&self) -> String {
        let t = &self.loaded.table;
        let info = Info {
            rows: t.n_rows(),
            lines_above_header: self.loaded.lines_above_header,
            header: &self.loaded.header,
            preview: self.loaded.rows.iter().take(PREVIEW_ROWS).collect(),
            sheets: &self.loaded.sheets,
            columns: t
                .names
                .iter()
                .zip(&t.columns)
                .zip(&t.decimals)
                .enumerate()
                .filter(|(i, _)| !t.is_category(*i))
                .map(|(_, ((name, values), decimals))| ColumnInfo {
                    name,
                    decimals: *decimals,
                    missing: values.iter().filter(|v| v.is_nan()).count(),
                    read_as: self
                        .loaded
                        .converted
                        .iter()
                        .find(|(header, _)| {
                            regrex_core::units::split_header(header).0 == *name || header == name
                        })
                        .map(|(_, how)| how.as_str()),
                    distinct: distinct(values, MAX_DISTINCT),
                    increasing: increasing(values),
                })
                .collect(),
            skipped: &self.loaded.skipped,
            categories: &self.loaded.categories,
            structure: regrex_io::report::StructureJson::new(t),
            text_relations: regrex_io::text_relations(&self.loaded)
                .into_iter()
                .map(|r| regrex_io::report::TextRelationJson {
                    column: r.column,
                    formula: r.formula,
                    inputs: r.inputs,
                    matched_rows: r.matched,
                    checked_rows: r.checked,
                })
                .collect(),
            rules: regrex_io::report::RuleJson::all(t),
            joined: self.joined.clone(),
        };
        serde_json::to_string(&info).expect("serializable")
    }

    /// The given rows (numbered from 1) as text, in the order given, as a
    /// JSON array of arrays of strings. Unknown rows are left out.
    pub fn rows(&self, rows_json: &str) -> Result<String, JsError> {
        let wanted: Vec<usize> = parse_options(rows_json)?;
        let rows: Vec<regrex_io::Row<'_>> = wanted
            .iter()
            .filter_map(|&r| r.checked_sub(1).and_then(|i| self.loaded.rows.get(i)))
            .collect();
        serde_json::to_string(&rows).map_err(js_error)
    }

    /// Looks for a formula that computes `column` from the other columns.
    /// Returns the derived-column JSON, or `null` when none is found.
    pub fn explain(&self, column: &str, options_json: &str) -> Result<String, JsError> {
        let (json, _) = self.explain_with(column, options_json, &|_| {})?;
        Ok(json)
    }

    /// Like [`Dataset::explain`], telling `on_event` what the search is
    /// doing (one JSON object per call, such as `{"kind":"best", "column":…}`) and returning
    /// `{"found": derived column or null, "near_misses": [...]}`: the
    /// formulas it found but did not report, as in the command-line JSON.
    pub fn explain_detailed(
        &self,
        column: &str,
        options_json: &str,
        on_event: &js_sys::Function,
    ) -> Result<String, JsError> {
        let send = |json: String| {
            let _ = on_event.call1(&JsValue::NULL, &JsValue::from_str(&json));
        };
        let (found, near_misses) = self.explain_with(column, options_json, &send)?;
        Ok(format!(
            "{{\"found\":{found},\"near_misses\":{near_misses}}}"
        ))
    }

    /// [`Dataset::explain_detailed`] with the events as JSON strings: the
    /// derived column JSON and the near misses JSON.
    fn explain_with(
        &self,
        column: &str,
        options_json: &str,
        on_event: &dyn Fn(String),
    ) -> Result<(String, String), JsError> {
        let options: ExplainOptions = parse_options(options_json)?;
        let full = self.table_keeping(&options.ignore, column);
        // Searching part of the rows: a table of those rows, whose row
        // numbers are mapped back to the file's at the end.
        let mut wanted: Option<Vec<usize>> = options.rows.as_ref().map(|rows| {
            let mut rows: Vec<usize> = rows
                .iter()
                .filter_map(|r| r.checked_sub(1))
                .filter(|&r| r < full.n_rows())
                .collect();
            rows.sort_unstable();
            rows.dedup();
            rows
        });
        if let Some(formula) = &options.failing {
            let names: Vec<&str> = full.names.iter().map(String::as_str).collect();
            let expr = parse_shown(formula, &names).map_err(js_error)?;
            let target = index_of(&full, column)?;
            let failing = check_formula(&full, target, &expr, &options.scan_config()?).exceptions;
            wanted = Some(match wanted {
                Some(rows) => rows
                    .into_iter()
                    .filter(|r| failing.binary_search(r).is_ok())
                    .collect(),
                None => failing,
            });
        }
        let part = wanted.as_ref().map(|rows| rows_of(&full, rows));
        let table = part.as_ref().unwrap_or(&full);
        let target = index_of(table, column)?;
        let names = &table.names;
        let event = |e: ScanEvent| {
            if let Some(json) = EventJson::new(names, &e) {
                on_event(json.to_json());
            }
        };
        let mut config = options.scan_config()?;
        let near = |table: &regrex_core::Table, misses: &[NearMiss]| {
            let json: Vec<NearMissJson> = misses
                .iter()
                .map(|m| {
                    let mut m = m.clone();
                    if let Some(rows) = &wanted {
                        m.missed = m.missed.iter().map(|&r| rows[r]).collect();
                    }
                    NearMissJson::new(table, &m)
                })
                .collect();
            serde_json::to_string(&json).map_err(js_error)
        };
        if options.library_only {
            let domain = options.domain.as_deref().filter(|d| !d.is_empty());
            if let Some(d) = domain {
                if regrex_formulas::Library::builtin().domain(d).is_none() {
                    return Err(js_error(format!("unknown domain {d:?}")));
                }
            }
            let found = library_search::best_library_formula(table, target, domain, &config);
            let found = self.answer(&options, column, table, target, found, wanted.as_deref())?;
            return Ok((found, "[]".to_string()));
        }
        // Copies of other columns are found once for the whole table. An
        // ignored column explained on its own is searched as before (its
        // table has one more column, so the copies do not line up), and so
        // is a part of the rows.
        let copies = if options.ignore.iter().any(|n| n == column) || wanted.is_some() {
            Vec::new()
        } else {
            self.copies(&options.ignore, table, &config)
        };
        if let Some(size) = options
            .sample
            .filter(|_| wanted.is_none() && !copies.is_empty())
        {
            let rows = regrex_core::sample_rows(table.n_rows(), size.max(100));
            if rows.len() < table.n_rows() && copies[target].is_none() {
                return self.explain_sample(
                    &options, column, table, target, &config, &copies, &rows, on_event,
                );
            }
        }
        let explain =
            |config: &ScanConfig| explain_column_detailed(table, target, config, &copies, &event);
        let mut found: Explanation = explain(&config);
        if found.found.as_ref().is_some_and(|d| d.copy) {
            let json = self.answer(&options, column, table, target, found.found, None)?;
            return Ok((json, "[]".to_string()));
        }
        if let Some(size) = options.deepen_to.map(|s| s.clamp(1, 9)) {
            if size > config.search.max_size && !explained_well(found.found.as_ref()) {
                config.search.max_size = size;
                let deeper = explain(&config);
                let matched = |e: &Explanation| {
                    e.found.as_ref().map_or(0, |d| d.matched + d.checked)
                        + e.near_misses.first().map_or(0, |m| m.matched)
                };
                if matched(&deeper) > matched(&found) {
                    found = deeper;
                }
            }
        }
        let misses = near(table, &found.near_misses)?;
        let json = self.answer(
            &options,
            column,
            table,
            target,
            found.found,
            wanted.as_deref(),
        )?;
        Ok((json, misses))
    }

    /// [`Dataset::explain_with`] on the sample `rows` of `table`, with the
    /// formula found there checked on all rows.
    #[allow(clippy::too_many_arguments)]
    fn explain_sample(
        &self,
        options: &ExplainOptions,
        column: &str,
        table: &regrex_core::Table,
        target: usize,
        config: &ScanConfig,
        copies: &[Option<DerivedColumn>],
        rows: &[usize],
        on_event: &dyn Fn(String),
    ) -> Result<(String, String), JsError> {
        let sample = rows_of(table, rows);
        let names = &table.names;
        let total = table.n_rows();
        let event = |e: ScanEvent| {
            let Some(mut json) = EventJson::new(names, &e) else {
                return;
            };
            if let EventJson::Best { rows_total, .. } = &mut json {
                *rows_total = Some(total);
            }
            on_event(json.to_json());
        };
        let key = (column.to_string(), options.ignore.clone(), rows.len());
        let kept = self.sampled.borrow_mut().remove(&key);
        let found =
            kept.unwrap_or_else(|| explain_column_detailed(&sample, target, config, &[], &event));
        if options.sample_only {
            let misses = self.sample_misses(&sample, &found.near_misses, rows)?;
            let json = self.answer(
                options,
                column,
                &sample,
                target,
                found.found.clone(),
                Some(rows),
            )?;
            if found.found.is_some() {
                self.sampled.borrow_mut().insert(key, found);
            }
            return Ok((json, misses));
        }
        let confirmed = found.found.as_ref().and_then(|d| {
            on_event(
                EventJson::Confirming {
                    column,
                    formula: d.formula_text.clone(),
                    sample: rows.len(),
                    rows: total,
                }
                .to_json(),
            );
            let profile = regrex_core::profile::profile(table);
            let skip: Vec<bool> = copies.iter().map(Option::is_some).collect();
            regrex_core::confirm(table, d, config, copies, &profile, &skip)
        });
        let misses = self.sample_misses(&sample, &found.near_misses, rows)?;
        let json = self.answer(options, column, table, target, confirmed, None)?;
        Ok((json, misses))
    }

    /// What came close on a sample, as JSON, with its rows numbered as in
    /// the file.
    fn sample_misses(
        &self,
        sample: &regrex_core::Table,
        misses: &[NearMiss],
        rows: &[usize],
    ) -> Result<String, JsError> {
        let json: Vec<NearMissJson> = misses
            .iter()
            .map(|m| {
                let mut m = m.clone();
                m.missed = m.missed.iter().map(|&r| rows[r]).collect();
                NearMissJson::new(sample, &m)
            })
            .collect();
        serde_json::to_string(&json).map_err(js_error)
    }

    /// Works out the roles and order of the columns that charts need (a
    /// second or two on a large file), so that the first chart opened
    /// later is drawn at once. Called when a scan ends.
    pub fn prepare_charts(&self) {
        self.profile
            .get_or_init(|| regrex_core::profile(&self.loaded.table));
    }

    /// What to draw for the chart of a derived column (given as the scan
    /// returned it), in the `view` and `window` of the options (see
    /// `chart::ChartOptions`): the points, thinned to a bounded number
    /// however many rows the file has. The rows of the last column drawn
    /// are kept, so zooming in only thins them again.
    pub fn chart(&self, options_json: &str) -> Result<Chart, JsError> {
        let options: chart::ChartOptions = serde_json::from_str(options_json).map_err(js_error)?;
        let table = &self.loaded.table;
        let mut cache = self.chart.borrow_mut();
        if cache.as_ref().is_none_or(|p| p.item != options.derived) {
            let profile = self.profile.get_or_init(|| regrex_core::profile(table));
            *cache = Some(chart::Prepared::new(table, profile, options.derived).map_err(js_error)?);
        }
        let prepared = cache.as_ref().expect("prepared above");
        let (meta, points) = prepared.sample(options.view.as_deref(), options.window);
        Ok(Chart { meta, points })
    }

    /// Checks a formula written by the user, such as `0.21 * net`, against
    /// `column`. Names that are not columns are constants to fit, so
    /// `rate * net` finds the rate. Returns the derived-column JSON even
    /// when few rows match, so the page can show where the formula fails,
    /// with the names fitted as constants in `constants`.
    pub fn formula(&self, column: &str, text: &str) -> Result<String, JsError> {
        let table = &self.loaded.table;
        index_of(table, column)?;
        // As `regrex check --formula`: a name in another case (`Net`) is
        // the column `net`, and the notes say so.
        let own = regrex_io::own_formula::parse_own_formula(&table.names, Some(column), text)
            .map_err(js_error)?;
        let (_, mut json) =
            regrex_io::own_formula::check_own_formula(table, &own, &ScanConfig::default())
                .map_err(js_error)?;
        // The names fitted as constants, so the page can say that a
        // mistyped column name became one.
        json["constants"] = serde_json::json!(own.constants);
        serde_json::to_string(&json).map_err(js_error)
    }

    /// Every formula found so far with the same `ignore` option, as a JSON
    /// array of derived columns, diagnosed together: a wrong cell that breaks
    /// several formulas is blamed once, as in the command-line scan.
    ///
    /// With `derived` in the options (derived columns as [`Dataset::explain`]
    /// returns them, found by any worker), those are diagnosed together
    /// instead, and the result has one entry per given column, in the same
    /// order (`null` for one whose formula no longer reads). The form of a
    /// relation to show lists the others in `equivalent`.
    pub fn review(&self, options_json: &str) -> Result<String, JsError> {
        let options: ReviewOptions = parse_options(options_json)?;
        let table = self.table_without(&options.ignore, None);
        if let Some(items) = &options.derived {
            let rebuilt: Vec<Option<DerivedColumn>> =
                items.iter().map(|item| item.rebuild(&table)).collect();
            let all: Vec<DerivedColumn> = rebuilt.iter().flatten().cloned().collect();
            // The other forms of each relation go with the form shown.
            let mut equivalent: Vec<Vec<EquivalentJson>> = vec![Vec::new(); all.len()];
            for (i, forms) in relations(&table, &all) {
                equivalent[i] = forms;
            }
            let mut index = 0;
            let json: Vec<Option<DerivedJson>> = rebuilt
                .iter()
                .map(|d| {
                    d.as_ref().map(|d| {
                        index += 1;
                        DerivedJson {
                            equivalent: std::mem::take(&mut equivalent[index - 1]),
                            ..DerivedJson::with_context(&table, d, &all)
                        }
                    })
                })
                .collect();
            return serde_json::to_string(&json).map_err(js_error);
        }
        let cache = self.found.borrow();
        if cache.0 != options.ignore {
            return Ok("[]".to_string());
        }
        let json: Vec<DerivedJson> = cache
            .1
            .iter()
            .map(|d| DerivedJson::with_context(&table, d, &cache.1))
            .collect();
        serde_json::to_string(&json).map_err(js_error)
    }

    /// Approximate trends of the columns no formula explains (see
    /// [`regrex_core::trends`]), as a JSON array of
    /// [`regrex_io::report::TrendJson`]: `derived` in the options are the
    /// formulas found by every worker, which the trends leave out.
    pub fn trends(&self, options_json: &str) -> Result<String, JsError> {
        let options: ReviewOptions = parse_options(options_json)?;
        let table = self.table_without(&options.ignore, None);
        let derived: Vec<DerivedColumn> = options
            .derived
            .iter()
            .flatten()
            .filter_map(|item| item.rebuild(&table))
            .collect();
        let trends = regrex_io::report::TrendJson::all(&table, &derived);
        serde_json::to_string(&trends).map_err(js_error)
    }

    /// Candidate formulas for `target`, as a fit report in JSON.
    pub fn fit(&self, target: &str, options_json: &str) -> Result<String, JsError> {
        self.fit_inner(target, options_json).map_err(js_error)
    }

    /// [`Dataset::fit`] with plain string errors, so the refusal paths can
    /// be tested natively: constructing a `JsError` panics off WASM.
    fn fit_inner(&self, target: &str, options_json: &str) -> Result<String, String> {
        let options: FitOptions = if options_json.trim().is_empty() {
            FitOptions::default()
        } else {
            serde_json::from_str(options_json).map_err(|e| format!("invalid options: {e}"))?
        };
        let table = &self.loaded.table;
        let column = |name: &str| {
            table
                .names
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| format!("no numeric column named {name:?}"))
        };
        let t = column(target)?;
        let mut inputs: Vec<usize> = if options.inputs.is_empty() {
            (0..table.columns.len()).filter(|&c| c != t).collect()
        } else {
            options
                .inputs
                .iter()
                .map(|n| column(n))
                .collect::<Result<_, _>>()?
        };
        if inputs.contains(&t) {
            // `total = total` is a perfect fit and a useless answer.
            return Err(format!(
                "the target column {target:?} cannot be one of its own inputs"
            ));
        }
        // Drop repeats, keeping the order the caller asked for.
        let mut seen: Vec<usize> = Vec::new();
        inputs.retain(|c| {
            if seen.contains(c) {
                false
            } else {
                seen.push(*c);
                true
            }
        });
        if inputs.is_empty() {
            return Err("at least one input column is needed".to_string());
        }
        let rows: Vec<usize> = (0..table.n_rows())
            .filter(|&r| {
                table.columns[t][r].is_finite()
                    && inputs.iter().all(|&c| table.columns[c][r].is_finite())
            })
            .collect();
        let x: Vec<Vec<f64>> = inputs
            .iter()
            .map(|&c| rows.iter().map(|&r| table.columns[c][r]).collect())
            .collect();
        let y: Vec<f64> = rows.iter().map(|&r| table.columns[t][r]).collect();
        let mut config = SearchConfig::default();
        // Clamped like `explain`: an unbounded size here could hang the
        // worker or exhaust the tab's memory.
        config.max_size = options.max_size.unwrap_or(6).clamp(1, 9);
        config.max_results = options.results.unwrap_or(10).clamp(1, 50);
        config.relative = regrex_core::spans_orders_of_magnitude(&y);
        config.local_search = true;
        let found = search(&x, &y, &config).map_err(|e| e.to_string())?;
        let names: Vec<String> = inputs.iter().map(|&c| table.names[c].clone()).collect();
        Ok(FitReport::new(&table.names[t], &names, rows.len(), &found)
            .ranked_within_1pct(config.relative)
            .to_json())
    }
}

impl Dataset {
    /// The derived column JSON for a search on `table`: kept for
    /// [`Dataset::review`] when it is on every row, and with the row
    /// numbers of the file when it is on the `rows` of it.
    fn answer(
        &self,
        options: &ExplainOptions,
        column: &str,
        table: &regrex_core::Table,
        target: usize,
        found: Option<DerivedColumn>,
        rows: Option<&[usize]>,
    ) -> Result<String, JsError> {
        let Some(rows) = rows else {
            return self.remember(&options.ignore, column, table, target, found);
        };
        let json = found.map(|d| {
            let mut json = DerivedJson::new(table, &d);
            let back = |r: &mut usize| *r = rows[*r - 1] + 1;
            json.exception_rows.iter_mut().for_each(back);
            json.exceptions.iter_mut().for_each(|x| back(&mut x.row));
            for o in json.other.iter_mut().chain(&mut json.more_formulas) {
                o.rows.iter_mut().for_each(back);
            }
            json
        });
        serde_json::to_string(&json).map_err(js_error)
    }

    /// The copies of other columns in `table` (the loaded table without the
    /// `ignore`d columns), found on the first call with these options.
    fn copies(
        &self,
        ignore: &[String],
        table: &regrex_core::Table,
        config: &ScanConfig,
    ) -> Vec<Option<DerivedColumn>> {
        let mut cache = self.copies.borrow_mut();
        let fresh = cache
            .as_ref()
            .is_some_and(|c| c.ignore == ignore && c.min_match == config.min_match);
        if !fresh {
            *cache = Some(CopiesCache {
                ignore: ignore.to_vec(),
                min_match: config.min_match,
                copies: find_copies(table, config),
            });
        }
        cache.as_ref().map(|c| c.copies.clone()).unwrap_or_default()
    }

    /// Keeps a formula found by [`Dataset::explain`] for [`Dataset::review`]
    /// and returns it as JSON.
    fn remember(
        &self,
        ignore: &[String],
        column: &str,
        table: &regrex_core::Table,
        target: usize,
        found: Option<DerivedColumn>,
    ) -> Result<String, JsError> {
        if !ignore.iter().any(|n| n == column) {
            let mut cache = self.found.borrow_mut();
            if cache.0 != ignore {
                *cache = (ignore.to_vec(), Vec::new());
            }
            cache.1.retain(|d| d.target != target);
            cache.1.extend(found.clone());
        }
        let json = found.map(|d| {
            let mut json = serde_json::to_value(DerivedJson::new(table, &d)).expect("serializable");
            json["export"] = self.export_json(table, &d);
            json
        });
        serde_json::to_string(&json).map_err(js_error)
    }

    /// The formula of `d` as SQL, Python and Excel (each an
    /// [`regrex_io::export::Exported`]), for the page's "Copy as" menu.
    fn export_json(&self, table: &regrex_core::Table, d: &DerivedColumn) -> serde_json::Value {
        use regrex_io::export::{export_on, Target};
        let mut out = serde_json::Map::new();
        for target in [Target::Sql, Target::Python, Target::Excel] {
            let exported = export_on(&self.loaded, table, std::slice::from_ref(d), target);
            out.insert(
                target.name().to_string(),
                serde_json::to_value(&exported[0]).expect("serializable"),
            );
        }
        serde_json::Value::Object(out)
    }

    /// [`Dataset::table_without`] for explaining `column`: the same table
    /// for every column that is not ignored, made once.
    fn table_keeping(&self, ignore: &[String], column: &str) -> Rc<regrex_core::Table> {
        if ignore.iter().any(|n| n == column) {
            return Rc::new(self.table_without(ignore, Some(column)));
        }
        let mut cache = self.table.borrow_mut();
        match cache.as_ref() {
            Some((cached, table)) if cached == ignore => Rc::clone(table),
            _ => {
                let table = Rc::new(self.table_without(ignore, None));
                *cache = Some((ignore.to_vec(), Rc::clone(&table)));
                table
            }
        }
    }

    /// The table without the `ignore`d columns (the `keep` column is never
    /// dropped).
    fn table_without(&self, ignore: &[String], keep: Option<&str>) -> regrex_core::Table {
        let mut out = self.loaded.table.clone();
        for i in (0..out.names.len()).rev() {
            let name = &out.names[i];
            if ignore.contains(name) && Some(name.as_str()) != keep {
                out.remove_column(i);
            }
        }
        out
    }
}

/// The given rows (numbered from 0, in increasing order) of `table`.
fn rows_of(table: &regrex_core::Table, rows: &[usize]) -> regrex_core::Table {
    regrex_core::progressive::sub_table(table, rows)
}

/// A [`ScanEvent`] as sent to the page, with column names.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum EventJson<'a> {
    Started {
        column: &'a str,
        inputs: Vec<&'a str>,
        rows: usize,
    },
    Best {
        column: &'a str,
        formula: String,
        matched: usize,
        checked: usize,
        /// Rows of the table, when the search only looks at a sample.
        #[serde(skip_serializing_if = "Option::is_none")]
        rows_total: Option<usize>,
    },
    /// A formula found on a sample of rows, now checked on all rows.
    Confirming {
        column: &'a str,
        formula: String,
        sample: usize,
        rows: usize,
    },
    SecondFormula {
        column: &'a str,
        rows: usize,
    },
    Done {
        column: &'a str,
        found: bool,
        near_misses: usize,
    },
}

impl<'a> EventJson<'a> {
    /// The event as sent to the page; `None` for kinds of events added
    /// later, which the page does not know.
    fn new(names: &'a [String], e: &ScanEvent) -> Option<Self> {
        let name = |c: usize| names[c].as_str();
        Some(match e {
            ScanEvent::Started {
                target,
                inputs,
                rows,
            } => EventJson::Started {
                column: name(*target),
                inputs: inputs.iter().map(|&c| name(c)).collect(),
                rows: *rows,
            },
            ScanEvent::Best {
                target,
                formula,
                matched,
                checked,
            } => EventJson::Best {
                column: name(*target),
                formula: formula.clone(),
                matched: *matched,
                checked: *checked,
                rows_total: None,
            },
            ScanEvent::SecondFormula { target, rows } => EventJson::SecondFormula {
                column: name(*target),
                rows: *rows,
            },
            ScanEvent::Done {
                target,
                found,
                near_misses,
            } => EventJson::Done {
                column: name(*target),
                found: *found,
                near_misses: *near_misses,
            },
            _ => return None,
        })
    }

    fn to_json(&self) -> String {
        serde_json::to_string(self).expect("serializable")
    }
}

fn parse_options<T: for<'de> Deserialize<'de> + Default>(json: &str) -> Result<T, JsError> {
    if json.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(json).map_err(|e| js_error(format!("invalid options: {e}")))
}

fn index_of(table: &regrex_core::Table, name: &str) -> Result<usize, JsError> {
    table
        .names
        .iter()
        .position(|n| n == name)
        .ok_or_else(|| js_error(format!("no numeric column named {name:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSV: &str =
        "id,price,qty,total\n1,2.5,2,5\n2,1.25,4,5\n3,3,3,9\n4,10,1,10\n5,0.5,8,4\n6,7,2,14\n";

    #[test]
    fn formulas_as_shown_read_back_with_any_column_names() {
        let names = [
            "unit price",
            "qty (pcs)",
            "stats.b",
            "qty",
            "line total",
            "2020",
        ];
        let row = [4.0, 3.0, 10.0, 7.0, 12.0, 1.0];
        let eval = |t: &str| parse_shown(t, &names).unwrap().eval_row(&row, &[]);
        assert_eq!(eval("line total / qty (pcs)"), 4.0);
        assert_eq!(eval("unit price * qty - stats.b"), 18.0);
        assert_eq!(eval("sqrt(qty (pcs) + 1) * qty"), 14.0);
        // A number stays a number, even when a column has it as its name.
        assert_eq!(eval("2020 * qty"), 14140.0);
        assert!(parse_shown("unit * qty", &names).is_err());
    }

    #[test]
    fn info_lists_columns() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let info: serde_json::Value = serde_json::from_str(&d.info()).unwrap();
        assert_eq!(info["rows"], 6);
        assert_eq!(info["columns"][1]["name"], "price");
        assert_eq!(info["columns"][1]["decimals"], 2);
    }

    #[test]
    fn explain_finds_the_formula() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let out = d.explain("total", r#"{"ignore":["id"]}"#).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["formula"], "price * qty");
        assert_eq!(d.explain("id", r#"{"ignore":["id"]}"#).unwrap(), "null");
    }

    /// `vat = 0.21 * net` on rows 1 to 14, `0.1 * net` on rows 15 to 30,
    /// except row 20, typed by hand.
    fn two_rates() -> String {
        let mut csv = String::from("net,vat\n");
        for i in 1..=30 {
            let net = 10.0 * i as f64 + 3.0;
            let vat = match i {
                20 => 99.0,
                1..=14 => net * 0.21,
                _ => net * 0.1,
            };
            csv += &format!("{net},{vat:.2}\n");
        }
        csv
    }

    #[test]
    fn explain_searches_the_rows_a_formula_misses() {
        let d = Dataset::new("a.csv", two_rates().as_bytes(), None, None, None).unwrap();
        let events = RefCell::new(Vec::new());
        let options = r#"{"failing":"0.21 * net"}"#;
        let (found, _) = d
            .explain_with("vat", options, &|e| events.borrow_mut().push(e))
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&found).unwrap();
        assert_eq!(v["formula"], "0.1 * net");
        assert_eq!(v["checked_rows"], 16);
        assert_eq!(v["exception_rows"], serde_json::json!([20]));
        let events = events.into_inner();
        assert!(events[0].contains(r#""kind":"started""#), "{events:?}");
        assert!(
            events.last().unwrap().contains(r#""kind":"done""#),
            "{events:?}"
        );
    }

    #[test]
    fn review_of_formulas_found_by_other_workers_matches_one_worker() {
        const INVOICES: &str = include_str!("../../regrex-cli/tests/invoices.csv");
        let opts = r#"{"ignore":["invoice"]}"#;
        let columns = ["subtotal", "net", "vat", "total"];
        // One worker finds everything and reviews it.
        let one = Dataset::new("i.csv", INVOICES.as_bytes(), None, None, None).unwrap();
        for c in columns {
            one.explain(c, opts).unwrap();
        }
        let expected: serde_json::Value = serde_json::from_str(&one.review(opts).unwrap()).unwrap();
        // Two workers share the columns; a third reviews what they found.
        let a = Dataset::new("i.csv", INVOICES.as_bytes(), None, None, None).unwrap();
        let b = Dataset::new("i.csv", INVOICES.as_bytes(), None, None, None).unwrap();
        let found: Vec<serde_json::Value> = columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let worker = if i % 2 == 0 { &a } else { &b };
                serde_json::from_str(&worker.explain(c, opts).unwrap()).unwrap()
            })
            .filter(|v: &serde_json::Value| !v.is_null())
            .collect();
        let main = Dataset::new("i.csv", INVOICES.as_bytes(), None, None, None).unwrap();
        let review = serde_json::json!({ "ignore": ["invoice"], "derived": found }).to_string();
        let got: serde_json::Value = serde_json::from_str(&main.review(&review).unwrap()).unwrap();
        let exceptions = |v: &serde_json::Value| -> Vec<serde_json::Value> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|d| serde_json::json!([d["column"], d["exceptions"]]))
                .collect()
        };
        assert_eq!(exceptions(&got), exceptions(&expected));
        // Row 17 has a wrong total, which also breaks net = total - vat:
        // only the total is blamed, which needs both formulas together.
        assert!(got
            .to_string()
            .contains("the total in this row looks wrong"));
    }

    #[test]
    fn explain_accepts_advanced_limits() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let opts =
            r#"{"ignore":["id"],"max_size":3,"deepen_to":5,"max_inputs":2,"rel_tolerance":0.001}"#;
        let v: serde_json::Value =
            serde_json::from_str(&d.explain("total", opts).unwrap()).unwrap();
        assert_eq!(v["formula"], "price * qty");
        // Without a formula, longer formulas are tried.
        assert!(!explained_well(None));
    }

    #[test]
    fn a_sample_is_searched_first_then_checked_on_all_rows() {
        let mut csv = String::from("a,b,sum,noise\n");
        for i in 0..3000u64 {
            let (a, b) = ((i * 7919) % 1000, (i * 104_729) % 997);
            csv += &format!("{a},{b},{},{}\n", a + b, (i * 31) % 101);
        }
        let d = Dataset::new("a.csv", csv.as_bytes(), None, None, None).unwrap();
        let events = RefCell::new(Vec::new());
        let (found, _) = d
            .explain_with("sum", r#"{"sample":200}"#, &|e| events.borrow_mut().push(e))
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&found).unwrap();
        assert_eq!(v["formula"], "a + b");
        assert_eq!(v["checked_rows"], 3000);
        let events = events.into_inner();
        assert!(events
            .iter()
            .any(|e| e.contains(r#""kind":"confirming""#) && e.contains(r#""sample":200"#)));
        assert!(events.iter().any(|e| e.contains(r#""rows_total":3000"#)));
        // A first look on the sample alone, then the check on all rows.
        let (quick, _) = d
            .explain_with("sum", r#"{"sample":200,"sample_only":true}"#, &|_| {})
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&quick).unwrap();
        assert_eq!(
            (v["formula"].as_str(), v["checked_rows"].as_u64()),
            (Some("a + b"), Some(200))
        );
        let searched = RefCell::new(false);
        let (all, _) = d
            .explain_with("sum", r#"{"sample":200}"#, &|e| {
                *searched.borrow_mut() |= e.contains(r#""kind":"started""#)
            })
            .unwrap();
        assert!(all.contains(r#""checked_rows":3000"#) && !*searched.borrow());
        // A column without a formula on the sample is not searched on all rows.
        let (none, _) = d
            .explain_with("noise", r#"{"sample":200}"#, &|_| {})
            .unwrap();
        assert_eq!(none, "null");
    }

    #[test]
    fn chart_pairs_the_file_with_the_formula() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let mut c = d
            .chart(r#"{"derived":{"column":"total","formula":"price * qty"}}"#)
            .unwrap();
        let meta: serde_json::Value = serde_json::from_str(&c.meta()).unwrap();
        assert_eq!(meta["view"], "formula");
        assert_eq!(meta["rows"], 6);
        let points = c.take_points();
        let row3 = points.chunks(chart::STRIDE).find(|p| p[2] == 3.0).unwrap();
        assert_eq!((row3[0], row3[1]), (9.0, 9.0));
    }

    #[test]
    fn fit_lists_candidates() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let out = d.fit("total", r#"{"inputs":["price","qty"]}"#).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["candidates"][0]["formula"], "price * qty");
    }

    #[test]
    fn fit_refuses_the_target_as_its_own_input() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        // Through fit_inner: a JsError cannot be constructed off WASM.
        let err = d
            .fit_inner("total", r#"{"inputs":["total","price"]}"#)
            .unwrap_err();
        assert!(err.contains("cannot be one of its own inputs"), "{err}");
        // Repeated inputs are dropped, not searched twice.
        let out = d
            .fit("total", r#"{"inputs":["price","price","qty"]}"#)
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["candidates"][0]["formula"], "price * qty");
    }

    #[test]
    fn fit_clamps_absurd_limits() {
        let d = Dataset::new("a.csv", CSV.as_bytes(), None, None, None).unwrap();
        let out = d
            .fit(
                "total",
                r#"{"inputs":["price"],"max_size":100000000,"results":100000000}"#,
            )
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v["candidates"].as_array().unwrap().len() <= 50);
    }

    #[test]
    fn explain_clamps_min_match() {
        let options = ExplainOptions {
            min_match: Some(2.0),
            ..ExplainOptions::default()
        };
        assert_eq!(options.scan_config().unwrap().min_match, 1.0);
        let options = ExplainOptions {
            min_match: Some(f64::NAN),
            ..ExplainOptions::default()
        };
        assert_eq!(options.scan_config().unwrap().min_match, 0.9);
    }
}

/// One formula of the built-in library, for the library page.
#[derive(Serialize)]
struct LibraryFormula<'a> {
    id: &'a str,
    name: &'a str,
    domain: &'a str,
    description: Option<&'a str>,
    expression: &'a str,
    output: LibraryQuantity<'a>,
    variables: Vec<LibraryQuantity<'a>>,
    tags: &'a [String],
    source_title: &'a str,
    source_url: Option<&'a str>,
}

#[derive(Serialize)]
struct LibraryQuantity<'a> {
    symbol: &'a str,
    name: &'a str,
    unit: &'a str,
}

#[derive(Serialize)]
struct LibraryDomain<'a> {
    id: &'a str,
    name: &'a str,
    description: &'a str,
}

#[derive(Serialize)]
struct LibraryJson<'a> {
    domains: Vec<LibraryDomain<'a>>,
    formulas: Vec<LibraryFormula<'a>>,
}

/// Exported formulas (the `export.<target>` of several derived columns)
/// as one piece of code to paste: an SQL query on `table_name`, a Python
/// function or a list of Excel formulas (see [`regrex_io::export::render`]).
#[wasm_bindgen]
pub fn render_export(
    target: &str,
    exported_json: &str,
    table_name: &str,
) -> Result<String, JsError> {
    render_export_inner(target, exported_json, table_name).map_err(js_error)
}

fn render_export_inner(
    target: &str,
    exported_json: &str,
    table_name: &str,
) -> Result<String, String> {
    let target = regrex_io::export::Target::parse(target)?;
    let exported: Vec<ExportedJson> =
        serde_json::from_str(exported_json).map_err(|e| e.to_string())?;
    let exported: Vec<regrex_io::export::Exported> = exported
        .into_iter()
        .map(|e| regrex_io::export::Exported {
            column: e.column,
            code: e.code,
            note: e.note,
        })
        .collect();
    Ok(regrex_io::export::render(&exported, target, table_name))
}

/// A [`regrex_io::export::Exported`] as the page sends it back.
#[derive(Deserialize)]
struct ExportedJson {
    column: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

/// The built-in library of known formulas, as JSON: `{domains, formulas}`.
#[wasm_bindgen]
pub fn library() -> String {
    let lib = regrex_formulas::Library::builtin();
    let quantity = |q: &'static regrex_formulas::Quantity| LibraryQuantity {
        symbol: &q.symbol,
        name: &q.name,
        unit: &q.unit,
    };
    let json = LibraryJson {
        domains: lib
            .domains
            .iter()
            .map(|d| LibraryDomain {
                id: &d.id,
                name: &d.name,
                description: &d.description,
            })
            .collect(),
        formulas: lib
            .formulas
            .iter()
            .map(|f| LibraryFormula {
                id: &f.id,
                name: &f.name,
                domain: &f.domain,
                description: f.description.as_deref(),
                expression: &f.expr_text,
                output: quantity(&f.output),
                variables: f.variables.iter().map(quantity).collect(),
                tags: &f.tags,
                source_title: &f.source.title,
                source_url: f.source.url.as_deref(),
            })
            .collect(),
    };
    serde_json::to_string(&json).expect("serializable")
}
