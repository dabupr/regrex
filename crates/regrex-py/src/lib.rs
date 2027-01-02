//! Native part of the `regrex` Python package. The friendly API lives in
//! `python/regrex/__init__.py`; these functions exchange JSON strings.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use regrex_core::parse::parse_expr;
use regrex_core::units::parse_unit;
use regrex_core::{
    explain_column_detailed, find_copies, scan_detailed, search, Depth, DerivedColumn, ScanConfig,
    SearchConfig, Table,
};
use regrex_formulas::Library;
use regrex_io::report::{FitReport, ScanReport};

fn value_error(e: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// The largest formula size any boundary accepts, as in the CLI and MCP
/// schemas. Without the bound, `max_size=10**9` asked the enumerator for
/// a level vector with a billion entries.
const MAX_FORMULA_SIZE: usize = 9;

/// Checks an integer option against its range, with a `ValueError` naming
/// the option, the range and the value given.
fn check_range(name: &str, value: usize, range: std::ops::RangeInclusive<usize>) -> PyResult<()> {
    if range.contains(&value) {
        Ok(())
    } else {
        Err(value_error(format!(
            "{name} must be from {} to {}, got {value}",
            range.start(),
            range.end()
        )))
    }
}

fn units(
    list: Option<Vec<Option<String>>>,
    n: usize,
) -> PyResult<Vec<Option<regrex_core::units::Unit>>> {
    let Some(list) = list else {
        return Ok(vec![None; n]);
    };
    list.into_iter()
        .map(|u| u.map(|t| parse_unit(&t).map_err(value_error)).transpose())
        .collect()
}

/// search(names, columns, target, max_size, max_params, max_results, units, target_unit) -> JSON
#[pyfunction]
#[pyo3(signature = (names, columns, target, target_name, max_size=7, max_params=1, max_results=10, units=None, target_unit=None))]
#[allow(clippy::too_many_arguments)]
fn search_json(
    py: Python<'_>,
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    target: Vec<f64>,
    target_name: String,
    max_size: usize,
    max_params: usize,
    max_results: usize,
    units: Option<Vec<Option<String>>>,
    target_unit: Option<String>,
) -> PyResult<String> {
    check_range("max_size", max_size, 1..=MAX_FORMULA_SIZE)?;
    check_range("max_params", max_params, 0..=3)?;
    check_range("max_results", max_results, 1..=50)?;
    let input_units = self::units(units, names.len())?;
    let target_unit = target_unit
        .map(|t| parse_unit(&t).map_err(value_error))
        .transpose()?;
    let mut config = SearchConfig::default();
    config.max_size = max_size;
    config.max_params = max_params;
    config.max_results = max_results;
    config.local_search = true;
    if let (Some(dims), Some(t)) = (
        input_units
            .iter()
            .map(|u| u.map(|u| u.dim))
            .collect::<Option<Vec<_>>>(),
        target_unit,
    ) {
        config.input_dims = Some(dims);
        config.target_dim = Some(t.dim);
    }
    config.relative = regrex_core::spans_orders_of_magnitude(&target);
    let mut found = py
        .detach(|| search(&columns, &target, &config))
        .map_err(value_error)?;
    regrex_io::fit::tidy_candidates(&mut found, &columns, &target);
    Ok(FitReport::new(&target_name, &names, target.len(), &found)
        .ranked_within_1pct(config.relative)
        .to_json())
}

/// The options of a scan that Python passes through, grouped.
#[derive(FromPyObject, Default)]
#[pyo3(from_item_all)]
struct Options {
    depth: Option<String>,
    min_match: Option<f64>,
    max_size: Option<usize>,
    tolerance: Option<f64>,
    max_formulas: Option<usize>,
    max_inputs: Option<usize>,
    max_params: Option<usize>,
    operators: Option<Vec<String>>,
    library_only: Option<bool>,
    domain: Option<String>,
    export: Option<String>,
    /// Only these columns (their names in any case).
    columns: Option<Vec<String>>,
    /// Seconds after which no new search starts.
    time_limit: Option<f64>,
    /// `report` (default) or `agent`.
    format: Option<String>,
}

/// A table from columns given by Python, with the decimals of each column
/// inferred from its values where they are not given.
fn table_from(
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    units: Option<Vec<Option<String>>>,
    decimals: Option<Vec<Option<u32>>>,
) -> PyResult<Table> {
    if names.len() != columns.len() {
        return Err(value_error("names and columns must have the same length"));
    }
    if let Some(first) = columns.first() {
        if let Some(i) = columns.iter().position(|c| c.len() != first.len()) {
            return Err(value_error(format!(
                "every column must have as many values: {:?} has {}, {:?} has {}",
                names[0],
                first.len(),
                names[i],
                columns[i].len()
            )));
        }
    }
    let decimals = decimals.unwrap_or_else(|| vec![None; names.len()]);
    if decimals.len() != names.len() {
        return Err(value_error("names and decimals must have the same length"));
    }
    let mut table = Table {
        units: self::units(units, names.len())?,
        decimals,
        names,
        columns,
        timestamps: Vec::new(),
        labels: Vec::new(),
    };
    // Like a CSV file, where the decimals are read from the text.
    table.infer_decimals();
    Ok(table)
}

fn loaded_from(table: Table) -> regrex_io::Loaded {
    regrex_io::Loaded {
        header: table.names.clone(),
        table,
        skipped: Vec::new(),
        categories: Vec::new(),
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

/// scan(names, columns, units, source, decimals, options) -> JSON
///
/// `decimals` gives the number of decimals each column was rounded to;
/// where it is `None`, it is inferred from the values.
#[pyfunction]
#[pyo3(signature = (names, columns, units=None, source="<data>".to_string(), decimals=None, options=None))]
fn scan_json(
    py: Python<'_>,
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    units: Option<Vec<Option<String>>>,
    source: String,
    decimals: Option<Vec<Option<u32>>>,
    options: Option<Options>,
) -> PyResult<String> {
    let options = options.unwrap_or_default();
    let target = export_target(&options)?;
    let agent = agent_format(&options)?;
    let loaded = loaded_from(table_from(names, columns, units, decimals)?);
    let config = scan_config(&options)?;
    let scanned = run_scan(py, &loaded, &config, &options)?;
    render(
        &loaded, &source, &scanned, &options, agent, None, None, target, "data",
    )
}

/// check(names, columns, target, formula, decimals, tolerance) -> JSON
///
/// Checks a formula over the other columns on every row. Names that are not
/// columns are constants to fit (at most 4).
#[pyfunction]
#[pyo3(signature = (names, columns, target, formula, decimals=None, tolerance=None))]
fn check_json(
    py: Python<'_>,
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    target: Option<String>,
    formula: String,
    decimals: Option<Vec<Option<u32>>>,
    tolerance: Option<f64>,
) -> PyResult<String> {
    let table = table_from(names, columns, None, decimals)?;
    // No target: the formula names it, `df['vat'] = …` too (#683).
    let own = regrex_io::own_formula::parse_own_formula(&table.names, target.as_deref(), &formula)
        .map_err(value_error)?;
    let config = scan_config(&Options {
        tolerance,
        ..Options::default()
    })?;
    let (_, json) = py
        .detach(|| regrex_io::own_formula::check_own_formula(&table, &own, &config))
        .map_err(value_error)?;
    serde_json::to_string(&json).map_err(value_error)
}

/// is_rule(text) -> bool
///
/// Whether `text` is a rule (`yes when a > b, else no`), not a formula.
#[pyfunction]
fn is_rule(text: &str) -> bool {
    regrex_io::rule_check::is_rule(text)
}

/// check_rule_rows_json(header, rows, target, rule) -> JSON
///
/// Checks a rule as a scan writes it (`late = yes when delivered > due,
/// else no`) on text rows, read as a file is (#610).
#[pyfunction]
#[pyo3(signature = (header, rows, target, rule))]
fn check_rule_rows_json(
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    target: Option<String>,
    rule: String,
) -> PyResult<String> {
    let loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    let checked = regrex_io::rule_check::check_rule(&loaded.table, target.as_deref(), &rule)
        .map_err(value_error)?;
    serde_json::to_string(&checked).map_err(value_error)
}

/// evaluate(names, columns, formula) -> values
///
/// The values of a formula over named columns, row by row (NaN where it is
/// not defined).
#[pyfunction]
fn evaluate(
    py: Python<'_>,
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    formula: String,
) -> PyResult<Vec<f64>> {
    if names.len() != columns.len() {
        return Err(value_error("names and columns must have the same length"));
    }
    let vars: Vec<&str> = names.iter().map(String::as_str).collect();
    // `total = qty * price`, as `check` and a scan write it, is the formula
    // after the `=` (#606).
    // `x**2` and `np.sqrt(y)`, as pandas code writes them (#676).
    let formula = regrex_io::own_formula::as_regrex_writes(&formula);
    let (_, formula) = regrex_io::own_formula::split_target(&formula);
    let expr = parse_expr(formula, &vars).map_err(value_error)?;
    let rows = columns.first().map_or(0, Vec::len);
    if columns.iter().any(|c| c.len() != rows) {
        return Err(value_error("every column must have the same length"));
    }
    Ok(py.detach(|| expr.eval(&columns, &[], rows)))
}

/// library_json(domain) -> JSON list of the built-in formulas
#[pyfunction]
#[pyo3(signature = (domain=None))]
fn library_json(domain: Option<String>) -> PyResult<String> {
    let lib = Library::builtin();
    if let Some(d) = &domain {
        if lib.domain(d).is_none() {
            return Err(value_error(format!(
                "unknown domain {d:?}, expected one of {}",
                lib.domains
                    .iter()
                    .map(|d| d.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    let list: Vec<serde_json::Value> = lib
        .formulas
        .iter()
        .filter(|f| domain.as_ref().is_none_or(|d| *d == f.domain))
        .map(|f| {
            serde_json::json!({
                "id": f.id,
                "name": f.name,
                "domain": f.domain,
                "formula": f.expr_text,
                "variables": f.variables.iter().map(|v| &v.symbol).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::to_string(&list).map_err(value_error)
}

/// scan_rows(header, rows, source, options) -> JSON
///
/// Like scan, for a table given as text cells (a data frame with dates,
/// text or yes/no columns), read as a CSV file with that header would be.
#[pyfunction]
#[pyo3(signature = (header, rows, source, options=None))]
fn scan_rows_json(
    py: Python<'_>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    source: String,
    options: Option<Options>,
) -> PyResult<String> {
    let options = options.unwrap_or_default();
    let config = scan_config(&options)?;
    let target = export_target(&options)?;
    let agent = agent_format(&options)?;
    let loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    if loaded.table.columns.is_empty() {
        return Err(value_error("no numeric columns found"));
    }
    let scanned = run_scan(py, &loaded, &config, &options)?;
    render(
        &loaded, &source, &scanned, &options, agent, None, None, target, "data",
    )
}

/// scan_file(path, sheet, ignore, with_path, quick, sample, options) -> JSON
#[pyfunction]
#[pyo3(signature = (path, sheet=None, ignore=Vec::new(), with_path=None, quick=false, sample=None, options=None))]
#[allow(clippy::too_many_arguments)]
fn scan_file_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    sheet: Option<String>,
    ignore: Vec<String>,
    with_path: Option<std::path::PathBuf>,
    quick: bool,
    sample: Option<usize>,
    options: Option<Options>,
) -> PyResult<String> {
    let options = options.unwrap_or_default();
    // Bad options fail before the file is read, not after.
    let config = scan_config(&options)?;
    let target = export_target(&options)?;
    let agent = agent_format(&options)?;
    if quick && options.columns.as_ref().is_some_and(|c| !c.is_empty()) {
        return Err(value_error("quick cannot be combined with columns"));
    }
    let table_name = sheet.clone().unwrap_or_else(|| {
        path.file_stem()
            .map_or("data".to_string(), |s| s.to_string_lossy().into_owned())
    });
    let opened = open_file(&path, sheet.as_deref(), with_path.as_deref(), &ignore)?;
    let loaded = &opened.loaded;
    let source = path.display().to_string();
    let joined = opened.joined.as_ref();
    if !quick || options.library_only == Some(true) {
        let scanned = run_scan(py, loaded, &config, &options)?;
        return render(
            loaded,
            &source,
            &scanned,
            &options,
            agent,
            joined,
            None,
            target,
            &table_name,
        );
    }
    let table = &loaded.table;
    let sample = sample.unwrap_or_else(|| regrex_io::open::default_sample(table.n_rows()));
    let q = py.detach(|| regrex_core::scan_quick(table, &config, sample, |_, _| {}));
    let scanned = Scanned {
        derived: q.derived.clone(),
        near_misses: Vec::new(),
        stopped: q.stopped.clone(),
        columns: Vec::new(),
    };
    render(
        loaded,
        &source,
        &scanned,
        &options,
        agent,
        joined,
        Some(&q),
        target,
        &table_name,
    )
}

/// Reads a file, with a missing file raised as `FileNotFoundError` and a
/// `sheet` for a file without sheets refused.
fn open_file(
    path: &std::path::Path,
    sheet: Option<&str>,
    with: Option<&std::path::Path>,
    ignore: &[String],
) -> PyResult<regrex_io::open::Opened> {
    for p in std::iter::once(path).chain(with) {
        if !p.exists() {
            return Err(pyo3::exceptions::PyFileNotFoundError::new_err(
                regrex_io::open::not_a_file(p)
                    .unwrap_or_else(|| format!("no such file: {}", p.display())),
            ));
        }
    }
    regrex_io::open::check_sheet(path, sheet).map_err(value_error)?;
    regrex_io::open(path, sheet, with, ignore).map_err(value_error)
}

/// [`open_file`] for a table that may have no numeric column, to describe.
fn open_file_any(
    path: &std::path::Path,
    sheet: Option<&str>,
    with: Option<&std::path::Path>,
) -> PyResult<regrex_io::open::Opened> {
    for p in std::iter::once(path).chain(with) {
        if !p.exists() {
            return Err(pyo3::exceptions::PyFileNotFoundError::new_err(
                regrex_io::open::not_a_file(p)
                    .unwrap_or_else(|| format!("no such file: {}", p.display())),
            ));
        }
    }
    regrex_io::open::check_sheet(path, sheet).map_err(value_error)?;
    regrex_io::open::open_any(path, sheet, with, &[]).map_err(value_error)
}

/// Whether the options ask for the agent report.
fn agent_format(options: &Options) -> PyResult<bool> {
    match options.format.as_deref() {
        None | Some("report") => Ok(false),
        Some("agent") => Ok(true),
        Some(other) => Err(value_error(format!(
            "format must be \"report\" or \"agent\", got {other:?}"
        ))),
    }
}

/// The JSON report of a scan: the scan report or the agent report, with
/// `partial` when a time limit stopped it and `export` when asked for.
#[allow(clippy::too_many_arguments)]
fn render(
    loaded: &regrex_io::Loaded,
    source: &str,
    scanned: &Scanned,
    options: &Options,
    agent: bool,
    joined: Option<&regrex_io::JoinedJson>,
    quick: Option<&regrex_core::QuickScan>,
    target: Option<regrex_io::export::Target>,
    table_name: &str,
) -> PyResult<String> {
    let table = &loaded.table;
    let json = if agent {
        let mut report = regrex_io::agent::AgentReport::new_stopped(
            source,
            loaded,
            &scanned.derived,
            &scanned.near_misses,
            &scanned.columns,
            &scanned.stopped,
        )
        .with_join(joined)
        .with_tolerance(options.tolerance);
        if let Some(q) = quick {
            report = report.with_quick(table, q);
        }
        report.to_json()
    } else {
        let mut report =
            ScanReport::new_stopped(source, loaded, &scanned.derived, &scanned.stopped)
                .with_near_misses(table, &scanned.near_misses)
                .with_join(joined)
                .with_tolerance(options.tolerance);
        if let Some(q) = quick {
            report = report.with_quick(table, q);
        }
        if !scanned.columns.is_empty() {
            report = report.only_columns(&scanned.columns);
        }
        report.to_json()
    };
    let mut value: serde_json::Value = serde_json::from_str(&json).map_err(value_error)?;
    if !scanned.stopped.is_empty() {
        let names: Vec<&str> = scanned
            .stopped
            .iter()
            .map(|&c| table.names[c].as_str())
            .collect();
        value["partial"] = serde_json::json!({ "reason": "time_limit", "not_searched": names });
    }
    if let Some(target) = target {
        value["export"] =
            regrex_io::export::to_json(loaded, &scanned.derived, target, table_name, joined);
    }
    serde_json::to_string_pretty(&value).map_err(value_error)
}

/// fill_file(path, report, sheet, ignore, overwrite, min_confidence, formulas) -> JSON
///
/// Fills the empty cells of the computed columns of a file from their
/// formula (found by a scan, those of a saved report, or the formulas and
/// rules given).
#[pyfunction]
#[pyo3(signature = (path, report=None, sheet=None, ignore=Vec::new(), overwrite=false, min_confidence="likely".to_string(), formulas=Vec::new()))]
#[allow(clippy::too_many_arguments)]
fn fill_file_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    report: Option<String>,
    sheet: Option<String>,
    ignore: Vec<String>,
    overwrite: bool,
    min_confidence: String,
    formulas: Vec<String>,
) -> PyResult<String> {
    let opened = open_file(&path, sheet.as_deref(), None, &ignore)?;
    fill_loaded(
        py,
        &opened.loaded,
        report,
        overwrite,
        min_confidence,
        &formulas,
    )
}

/// fill_rows(header, rows, report, overwrite, min_confidence, formulas) -> JSON
///
/// Like fill_file, for a table given as text cells (a data frame).
#[pyfunction]
#[pyo3(signature = (header, rows, report=None, overwrite=false, min_confidence="likely".to_string(), formulas=Vec::new()))]
fn fill_rows_json(
    py: Python<'_>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    report: Option<String>,
    overwrite: bool,
    min_confidence: String,
    formulas: Vec<String>,
) -> PyResult<String> {
    let loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    fill_loaded(py, &loaded, report, overwrite, min_confidence, &formulas)
}

fn fill_loaded(
    py: Python<'_>,
    loaded: &regrex_io::Loaded,
    report: Option<String>,
    overwrite: bool,
    min_confidence: String,
    formulas: &[String],
) -> PyResult<String> {
    use regrex_core::confidence::Confidence;
    let min_confidence = match min_confidence.as_str() {
        "sure" => Confidence::Sure,
        "likely" => Confidence::Likely,
        "doubtful" => Confidence::Doubtful,
        other => {
            return Err(value_error(format!(
                "min_confidence must be sure, likely or doubtful, got {other:?}"
            )))
        }
    };
    let saved: Option<serde_json::Value> = if formulas.is_empty() {
        report
            .map(|r| serde_json::from_str(&r).map_err(value_error))
            .transpose()?
    } else if report.is_some() {
        return Err(value_error("give formulas or a report, not both"));
    } else {
        Some(regrex_io::fill::report_of(loaded, formulas).map_err(value_error)?)
    };
    let derived = match &saved {
        Some(saved) => regrex_io::recheck::saved_derived(loaded, saved).map_err(value_error)?,
        None => {
            py.detach(|| scan_detailed(&loaded.table, &ScanConfig::default(), &|_| {}))
                .derived
        }
    };
    let options = regrex_io::fill::FillOptions {
        flag: false,
        overwrite,
        min_confidence,
    };
    let filled = py.detach(|| {
        let rules = regrex_io::fill::rules_to_fill(loaded, saved.as_ref(), min_confidence);
        regrex_io::fill::fill_with_rules(loaded, &derived, &rules, options)
    });
    let mut value = filled.to_json_value(loaded, usize::MAX);
    value["header"] = serde_json::json!(filled.header);
    value["rows"] = serde_json::json!(filled.rows);
    serde_json::to_string(&value).map_err(value_error)
}

/// fit_file(path, target, inputs, sheet, ignore, with_path, max_size, results, time_limit) -> JSON
///
/// Candidate formulas for one column of a file, as `regrex fit --json`.
#[pyfunction]
#[pyo3(signature = (path, target, inputs=Vec::new(), sheet=None, ignore=Vec::new(), with_path=None, max_size=7, results=10, time_limit=None))]
#[allow(clippy::too_many_arguments)]
fn fit_file_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    target: String,
    inputs: Vec<String>,
    sheet: Option<String>,
    ignore: Vec<String>,
    with_path: Option<std::path::PathBuf>,
    max_size: usize,
    results: usize,
    time_limit: Option<f64>,
) -> PyResult<String> {
    let opened = regrex_io::open(&path, sheet.as_deref(), with_path.as_deref(), &ignore)
        .map_err(value_error)?;
    fit_loaded(
        py,
        &opened.loaded,
        &target,
        &inputs,
        max_size,
        results,
        time_limit,
    )
}

/// fit_rows(header, rows, target, inputs, ignore, max_size, results, time_limit) -> JSON
///
/// Like fit_file, for a table given as text cells (a data frame).
#[pyfunction]
#[pyo3(signature = (header, rows, target, inputs=Vec::new(), ignore=Vec::new(), max_size=7, results=10, time_limit=None))]
#[allow(clippy::too_many_arguments)]
fn fit_rows_json(
    py: Python<'_>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    target: String,
    inputs: Vec<String>,
    ignore: Vec<String>,
    max_size: usize,
    results: usize,
    time_limit: Option<f64>,
) -> PyResult<String> {
    let mut loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    for name in &ignore {
        let c = regrex_io::open::column_index(&loaded.table, name).map_err(value_error)?;
        loaded.table.remove_column(c);
    }
    fit_loaded(py, &loaded, &target, &inputs, max_size, results, time_limit)
}

fn fit_loaded(
    py: Python<'_>,
    loaded: &regrex_io::Loaded,
    target: &str,
    inputs: &[String],
    max_size: usize,
    results: usize,
    time_limit: Option<f64>,
) -> PyResult<String> {
    check_range("max_size", max_size, 1..=MAX_FORMULA_SIZE)?;
    check_range("results", results, 1..=50)?;
    let stop = match time_limit {
        None => regrex_core::Stop::new(),
        Some(t) if t > 0.0 && t.is_finite() => {
            regrex_core::Stop::new().with_time_limit(std::time::Duration::from_secs_f64(t))
        }
        Some(t) => return Err(value_error(format!("time_limit must be above 0, got {t}"))),
    };
    let report = py
        .detach(|| {
            regrex_io::fit::fit_column(loaded, target, inputs, max_size, results, &stop, true)
        })
        .map_err(value_error)?;
    Ok(report.to_json())
}

/// check_report(path, report, report_name, sheet, with_path) -> JSON
#[pyfunction]
#[pyo3(signature = (path, report, report_name="report".to_string(), sheet=None, with_path=None))]
fn check_report_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    report: String,
    report_name: String,
    sheet: Option<String>,
    with_path: Option<std::path::PathBuf>,
) -> PyResult<String> {
    let saved: serde_json::Value = serde_json::from_str(&report).map_err(value_error)?;
    let opened = open_file(&path, sheet.as_deref(), with_path.as_deref(), &[])?;
    let source = path.display().to_string();
    py.detach(|| regrex_io::recheck::recheck(&source, &opened.loaded, &saved, &report_name))
        .map(|r| r.to_json())
        .map_err(value_error)
}

/// check_report_rows(header, rows, report, report_name) -> JSON
///
/// Like check_report, for a table given as text cells (a data frame).
#[pyfunction]
fn check_report_rows_json(
    py: Python<'_>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    report: String,
    report_name: String,
) -> PyResult<String> {
    let saved: serde_json::Value = serde_json::from_str(&report).map_err(value_error)?;
    let loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    py.detach(|| regrex_io::recheck::recheck("data", &loaded, &saved, &report_name))
        .map(|r| r.to_json())
        .map_err(value_error)
}

/// describe_file(path, sheet, with_path) -> JSON
#[pyfunction]
#[pyo3(signature = (path, sheet=None, with_path=None))]
fn describe_file_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    sheet: Option<String>,
    with_path: Option<std::path::PathBuf>,
) -> PyResult<String> {
    let opened = open_file_any(&path, sheet.as_deref(), with_path.as_deref())?;
    let source = path.display().to_string();
    Ok(py.detach(|| {
        regrex_io::describe::Description::new(&source, &opened.loaded, opened.joined.as_ref())
            .to_json()
    }))
}

/// describe_rows(header, rows, source) -> JSON
///
/// Like describe_file, for a table given as text cells.
#[pyfunction]
fn describe_rows_json(
    py: Python<'_>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    source: String,
) -> PyResult<String> {
    let loaded = regrex_io::load_rows(header, rows).map_err(value_error)?;
    Ok(py.detach(|| regrex_io::describe::Description::new(&source, &loaded, None).to_json()))
}

/// split_header(header) -> (name, unit or None)
///
/// A header as a file is read: `vat (EUR)` is the column `vat` in euros.
/// A header with no unit comes back whole.
#[pyfunction]
fn split_header(header: &str) -> (String, Option<String>) {
    let (name, unit) = regrex_core::units::split_header(header);
    match unit {
        Some(_) => {
            let rest = header.trim()[name.len()..].trim();
            let text = rest[1..rest.len() - 1].trim().to_string();
            (name, Some(text))
        }
        None => (header.to_string(), None),
    }
}

/// column_values(cells) -> values or None
///
/// A column of text cells read as a file's column is: `10%` is 0.1,
/// `$1,234` is 1234, dates are days. None when they are not numbers (#689).
#[pyfunction]
fn column_values(cells: Vec<String>) -> Option<Vec<f64>> {
    let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
    regrex_io::column_values(&cells)
}

fn scan_config(options: &Options) -> PyResult<ScanConfig> {
    let depth = match &options.depth {
        None => Depth::Normal,
        Some(d) => d.parse().map_err(value_error)?,
    };
    let mut config = ScanConfig::with_depth(depth);
    let max_formulas = options.max_formulas.unwrap_or(config.max_formulas);
    check_range("max_formulas", max_formulas, 1..=5)?;
    let min_match = options.min_match.unwrap_or(0.9);
    if !(min_match.is_finite() && (0.0..=1.0).contains(&min_match)) {
        return Err(value_error(format!(
            "min_match must be from 0 to 1, got {min_match}"
        )));
    }
    let max_size = options.max_size.unwrap_or(config.search.max_size);
    check_range("max_size", max_size, 1..=MAX_FORMULA_SIZE)?;
    config.min_match = min_match;
    config.max_formulas = max_formulas;
    config.search.max_size = max_size;
    if let Some(n) = options.max_inputs {
        if !(1..=12).contains(&n) {
            return Err(value_error(format!(
                "max_inputs must be from 1 to 12, got {n}"
            )));
        }
        config.max_inputs = n;
    }
    if let Some(n) = options.max_params {
        if n > 3 {
            return Err(value_error(format!(
                "max_params must be from 0 to 3, got {n}"
            )));
        }
        config.search.max_params = n;
    }
    if let Some(ops) = &options.operators {
        regrex_io::operators::restrict_operators(&mut config, ops).map_err(value_error)?;
    }
    if let Some(t) = options.tolerance {
        if !(t > 0.0 && t <= 0.5) {
            return Err(value_error(format!(
                "tolerance must be above 0 and at most 0.5, got {t}"
            )));
        }
        config.rel_tolerance = t;
    }
    Ok(config)
}

/// What a scan found.
struct Scanned {
    derived: Vec<DerivedColumn>,
    near_misses: Vec<regrex_core::NearMiss>,
    /// Columns not searched before the time limit.
    stopped: Vec<usize>,
    /// The columns asked for, by the table's own names (empty: all).
    columns: Vec<String>,
}

fn run_scan(
    py: Python<'_>,
    loaded: &regrex_io::Loaded,
    config: &ScanConfig,
    options: &Options,
) -> PyResult<Scanned> {
    let table = &loaded.table;
    let columns: Vec<usize> = options
        .columns
        .iter()
        .flatten()
        .map(|c| regrex_io::open::column_index(table, c).map_err(value_error))
        .collect::<PyResult<_>>()?;
    let mut config = config.clone();
    if let Some(t) = options.time_limit {
        if !(t > 0.0 && t.is_finite()) {
            return Err(value_error(format!("time_limit must be above 0, got {t}")));
        }
        config.search.stop =
            regrex_core::Stop::new().with_time_limit(std::time::Duration::from_secs_f64(t));
    }
    let config = &config;
    let names: Vec<String> = columns.iter().map(|&c| table.names[c].clone()).collect();
    if options.library_only == Some(true) {
        let domain = options.domain.as_deref().filter(|d| !d.is_empty());
        if let Some(d) = domain {
            if Library::builtin().domain(d).is_none() {
                return Err(value_error(format!("unknown domain {d:?}")));
            }
        }
        // One column per thread at a time: each tries every library formula.
        if options.time_limit.is_some() {
            return Err(value_error(
                "time_limit does not apply with library_only=True",
            ));
        }
        let wanted = columns.clone();
        let derived: Vec<DerivedColumn> = py.detach(|| {
            let n = table.columns.len();
            let threads = std::thread::available_parallelism()
                .map_or(1, |t| t.get())
                .min(n.max(1));
            let next = std::sync::atomic::AtomicUsize::new(0);
            let mut found: Vec<DerivedColumn> = std::thread::scope(|s| {
                let workers: Vec<_> = (0..threads)
                    .map(|_| {
                        s.spawn(|| {
                            let mut out = Vec::new();
                            loop {
                                let c = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if c >= n {
                                    return out;
                                }
                                if !wanted.is_empty() && !wanted.contains(&c) {
                                    continue;
                                }
                                out.extend(regrex_io::library_search::best_library_formula(
                                    table, c, domain, config,
                                ));
                            }
                        })
                    })
                    .collect();
                workers
                    .into_iter()
                    .flat_map(|w| w.join().expect("library search thread"))
                    .collect()
            });
            found.sort_by_key(|d| d.target);
            found
        });
        return Ok(Scanned {
            derived,
            near_misses: Vec::new(),
            stopped: Vec::new(),
            columns: names,
        });
    }
    if options.domain.is_some() {
        return Err(value_error("domain only applies with library_only=True"));
    }
    let found = py.detach(|| {
        if columns.is_empty() {
            return scan_detailed(table, config, &|_| {});
        }
        // As in a full scan: copies are not used as inputs.
        let copies = find_copies(table, config);
        let mut out = regrex_core::ScanResult::default();
        for &c in &columns {
            if config.search.stop.is_stopped() {
                out.stopped.push(c);
                continue;
            }
            let e = explain_column_detailed(table, c, config, &copies, &|_| {});
            out.derived.extend(e.found);
            out.near_misses.extend(e.near_misses);
        }
        out
    });
    Ok(Scanned {
        derived: found.derived,
        near_misses: found.near_misses,
        stopped: found.stopped,
        columns: names,
    })
}

/// The export language of the options, checked before any work.
fn export_target(options: &Options) -> PyResult<Option<regrex_io::export::Target>> {
    options
        .export
        .as_deref()
        .map(regrex_io::export::Target::parse)
        .transpose()
        .map_err(value_error)
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(search_json, m)?)?;
    m.add_function(wrap_pyfunction!(scan_json, m)?)?;
    m.add_function(wrap_pyfunction!(scan_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(describe_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(fill_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_report_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(scan_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(fit_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(fit_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(fill_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_report_json, m)?)?;
    m.add_function(wrap_pyfunction!(describe_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_rule_rows_json, m)?)?;
    m.add_function(wrap_pyfunction!(is_rule, m)?)?;
    m.add_function(wrap_pyfunction!(evaluate, m)?)?;
    m.add_function(wrap_pyfunction!(library_json, m)?)?;
    m.add_function(wrap_pyfunction!(split_header, m)?)?;
    m.add_function(wrap_pyfunction!(column_values, m)?)?;
    Ok(())
}
