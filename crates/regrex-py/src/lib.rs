//! Native part of the `regrex` Python package. The friendly API lives in
//! `python/regrex/__init__.py`; these functions exchange JSON strings.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use regrex_core::parse::{parse_expr, parse_template};
use regrex_core::units::parse_unit;
use regrex_core::{
    fit_shape, scan_detailed, search, Depth, DerivedColumn, ScanConfig, SearchConfig, Table,
};
use regrex_formulas::Library;
use regrex_io::report::{DerivedJson, FitReport, ScanReport};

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
    let found = py
        .detach(|| search(&columns, &target, &config))
        .map_err(value_error)?;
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
    let loaded = loaded_from(table_from(names, columns, units, decimals)?);
    let config = scan_config(&options)?;
    let (report, derived) = run_scan(py, &loaded, &source, &config, &options)?;
    let json = report.with_tolerance(options.tolerance).to_json();
    with_export(json, &loaded, &derived, target, "data")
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
    target: String,
    formula: String,
    decimals: Option<Vec<Option<u32>>>,
    tolerance: Option<f64>,
) -> PyResult<String> {
    let table = table_from(names, columns, None, decimals)?;
    let target_name = target;
    let target = table
        .names
        .iter()
        .position(|n| *n == target_name)
        .ok_or_else(|| value_error(format!("no column named {target_name:?}")))?;
    let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
    let (shape, params) = parse_template(&formula, &names).map_err(value_error)?;
    if shape.vars().contains(&target) {
        // `total = total` matches every row and explains nothing.
        return Err(value_error(format!(
            "the formula uses {target_name} itself"
        )));
    }
    if params.len() > 4 {
        return Err(value_error(format!(
            "unknown columns or too many constants to fit: {}",
            params.join(", ")
        )));
    }
    let config = scan_config(&Options {
        tolerance,
        ..Options::default()
    })?;
    let found = py
        .detach(|| fit_shape(&table, target, &shape, &config))
        .ok_or_else(|| value_error("could not fit the constants of this formula"))?;
    let mut json = serde_json::to_value(DerivedJson::new(&table, &found)).map_err(value_error)?;
    // The fitted constants, by the names they had in the shape.
    if !params.is_empty() {
        let fitted = fitted_constants(&shape, &found);
        json["constants"] = params
            .iter()
            .zip(fitted)
            .map(|(name, value)| (name.clone(), serde_json::json!(value)))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    serde_json::to_string(&json).map_err(value_error)
}

/// The values the constants of `shape` took in `found`, in the order of the
/// shape's parameters, by matching the two trees. `None` where the formula
/// was rewritten and the constant cannot be found again.
fn fitted_constants(shape: &regrex_core::Expr, found: &DerivedColumn) -> Vec<Option<f64>> {
    use regrex_core::Expr;
    fn walk(shape: &Expr, fitted: &Expr, out: &mut Vec<Option<f64>>) {
        match (shape, fitted) {
            (Expr::Param(i), Expr::Const(c)) => out[*i] = Some(*c),
            (Expr::Unary(op, a), Expr::Unary(op2, b)) if op == op2 => walk(a, b, out),
            (Expr::Binary(op, a, b), Expr::Binary(op2, c, d)) if op == op2 => {
                walk(a, c, out);
                walk(b, d, out);
            }
            _ => {}
        }
    }
    let mut out = vec![None; shape.num_params()];
    walk(shape, &found.formula, &mut out);
    out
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
    let expr = parse_expr(&formula, &vars).map_err(value_error)?;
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
    let table_name = sheet.clone().unwrap_or_else(|| {
        path.file_stem()
            .map_or("data".to_string(), |s| s.to_string_lossy().into_owned())
    });
    let opened = regrex_io::open(&path, sheet.as_deref(), with_path.as_deref(), &ignore)
        .map_err(value_error)?;
    let loaded = &opened.loaded;
    let source = path.display().to_string();
    let tolerance = options.tolerance;
    if !quick || options.library_only == Some(true) {
        let (report, derived) = run_scan(py, loaded, &source, &config, &options)?;
        let json = report
            .with_join(opened.joined.as_ref())
            .with_tolerance(tolerance)
            .to_json();
        return with_export(json, loaded, &derived, target, &table_name);
    }
    let table = &loaded.table;
    let sample = sample.unwrap_or_else(|| regrex_io::open::default_sample(table.n_rows()));
    let q = py.detach(|| regrex_core::scan_quick(table, &config, sample, |_, _| {}));
    let json = ScanReport::new(&source, loaded, &q.derived)
        .with_quick(table, &q)
        .with_join(opened.joined.as_ref())
        .with_tolerance(tolerance)
        .to_json();
    with_export(json, loaded, &q.derived, target, &table_name)
}

/// fill_file(path, report, sheet, ignore, overwrite, min_confidence) -> JSON
///
/// Fills the empty cells of the computed columns of a file from their
/// formula (found by a scan, or those of a saved report).
#[pyfunction]
#[pyo3(signature = (path, report=None, sheet=None, ignore=Vec::new(), overwrite=false, min_confidence="likely".to_string()))]
fn fill_file_json(
    py: Python<'_>,
    path: std::path::PathBuf,
    report: Option<String>,
    sheet: Option<String>,
    ignore: Vec<String>,
    overwrite: bool,
    min_confidence: String,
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
    let saved: Option<serde_json::Value> = report
        .map(|r| serde_json::from_str(&r).map_err(value_error))
        .transpose()?;
    let opened = regrex_io::open(&path, sheet.as_deref(), None, &ignore).map_err(value_error)?;
    let loaded = &opened.loaded;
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
    let filled = py.detach(|| regrex_io::fill::fill(loaded, &derived, options));
    let mut value = filled.to_json_value(loaded, usize::MAX);
    value["header"] = serde_json::json!(filled.header);
    value["rows"] = serde_json::json!(filled.rows);
    serde_json::to_string(&value).map_err(value_error)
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
    let opened =
        regrex_io::open(&path, sheet.as_deref(), with_path.as_deref(), &[]).map_err(value_error)?;
    let source = path.display().to_string();
    py.detach(|| regrex_io::recheck::recheck(&source, &opened.loaded, &saved, &report_name))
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
    let opened =
        regrex_io::open(&path, sheet.as_deref(), with_path.as_deref(), &[]).map_err(value_error)?;
    let source = path.display().to_string();
    Ok(py.detach(|| {
        regrex_io::describe::Description::new(&source, &opened.loaded, opened.joined.as_ref())
            .to_json()
    }))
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

fn run_scan(
    py: Python<'_>,
    loaded: &regrex_io::Loaded,
    source: &str,
    config: &ScanConfig,
    options: &Options,
) -> PyResult<(ScanReport, Vec<DerivedColumn>)> {
    let table = &loaded.table;
    if options.library_only == Some(true) {
        let domain = options.domain.as_deref().filter(|d| !d.is_empty());
        if let Some(d) = domain {
            if Library::builtin().domain(d).is_none() {
                return Err(value_error(format!("unknown domain {d:?}")));
            }
        }
        // One column per thread at a time: each tries every library formula.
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
        return Ok((ScanReport::new(source, loaded, &derived), derived));
    }
    if options.domain.is_some() {
        return Err(value_error("domain only applies with library_only=True"));
    }
    let found = py.detach(|| scan_detailed(table, config, &|_| {}));
    let report =
        ScanReport::new(source, loaded, &found.derived).with_near_misses(table, &found.near_misses);
    Ok((report, found.derived))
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

/// Adds the formulas as code (`export`) to a JSON report, when asked for.
fn with_export(
    json: String,
    loaded: &regrex_io::Loaded,
    derived: &[DerivedColumn],
    target: Option<regrex_io::export::Target>,
    table_name: &str,
) -> PyResult<String> {
    let Some(target) = target else {
        return Ok(json);
    };
    let mut value: serde_json::Value = serde_json::from_str(&json).map_err(value_error)?;
    value["export"] = regrex_io::export::to_json(loaded, derived, target, table_name);
    serde_json::to_string_pretty(&value).map_err(value_error)
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(search_json, m)?)?;
    m.add_function(wrap_pyfunction!(scan_json, m)?)?;
    m.add_function(wrap_pyfunction!(scan_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(fill_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_report_json, m)?)?;
    m.add_function(wrap_pyfunction!(describe_file_json, m)?)?;
    m.add_function(wrap_pyfunction!(check_json, m)?)?;
    m.add_function(wrap_pyfunction!(evaluate, m)?)?;
    m.add_function(wrap_pyfunction!(library_json, m)?)?;
    Ok(())
}
