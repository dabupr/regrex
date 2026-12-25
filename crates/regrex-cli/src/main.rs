//! `regrex`: find the formulas behind your data, from the command line.

use clap::{Args, Parser, Subcommand};
use regrex_core::{
    explain_column_detailed, find_copies, scan_detailed, search, Depth, ScanConfig, ScanEvent,
    ScanResult, SearchConfig, Stop, Table,
};
use regrex_io::report as output;
use std::path::PathBuf;
use std::process::ExitCode;

mod mcp;

#[derive(Parser)]
#[command(name = "regrex", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find columns that are computed from other columns.
    Scan {
        #[command(flatten)]
        file: FileArgs,
        /// Only check these columns (comma separated).
        #[arg(long, value_delimiter = ',')]
        columns: Vec<String>,
        /// Report a column when its formula matches at least this fraction
        /// of rows (0 to 1).
        #[arg(long, default_value_t = 0.9)]
        min_match: f64,
        /// How far to look: `fast` (seconds: small formulas, one per column,
        /// none of the long searches), `normal` or `deep` (larger formulas,
        /// more inputs and formulas per column; several times slower).
        /// --max-size and --max-formulas change it further.
        #[arg(long, default_value = "normal", value_parser = parse_depth)]
        depth: Depth,
        /// Maximum formula size (1 to 9; fast 4, normal 5, deep 6); larger
        /// finds more but is slower.
        #[arg(long)]
        max_size: Option<usize>,
        /// For measured data: a row matches when the formula is within this
        /// share of its value (0.01 = 1%), not only within the column's
        /// rounding. Up to 0.5.
        #[arg(long)]
        tolerance: Option<f64>,
        /// At most this many formulas per column (1 to 5; fast 1, normal 2,
        /// deep 3), the main one included: rows that break it may follow a
        /// second formula (another tax rate), a third, and so on.
        #[arg(long)]
        max_formulas: Option<usize>,
        /// Print the column dependencies as a Mermaid diagram (renders on GitHub).
        #[arg(long, conflicts_with = "json")]
        mermaid: bool,
        /// Print the formulas found as code to use them elsewhere: `sql` (a
        /// SELECT that adds one `<column>_regrex` column per formula, for
        /// SQLite, PostgreSQL or DuckDB), `python` (a pandas function) or
        /// `excel` (formulas for row 2, with the file's column letters).
        /// With `--json` or `--agent`, the code is in the report's `export`.
        #[arg(long, value_name = "LANGUAGE", value_parser = regrex_io::export::Target::parse, conflicts_with_all = ["mermaid"])]
        export: Option<regrex_io::export::Target>,
        /// Search a sample of rows first (blocks spread over the file), then
        /// confirm on all rows only the formulas found there. Much faster on
        /// large files; columns without a formula on the sample are not
        /// searched again.
        #[arg(long, conflicts_with = "columns")]
        quick: bool,
        /// Rows in the sample of --quick (default: 2000 or 5% of the rows,
        /// whichever is larger).
        #[arg(long, requires = "quick")]
        sample: Option<usize>,
        /// Search in stages up to --depth: every column fast first, then
        /// normal, then (with --depth deep) deeper where still needed. Each
        /// formula is printed on stderr as soon as a stage finds or improves
        /// it, and with --time-limit the report has the best formula found
        /// for every column, not only for the columns searched to the end.
        #[arg(long, conflicts_with_all = ["columns", "quick"])]
        progressive: bool,
        /// Print a compact JSON report for AI agents: every column with what
        /// it holds, each formula with its errors, the near misses and the
        /// inputs tried for the columns left unexplained.
        #[arg(long, conflicts_with_all = ["json", "mermaid"])]
        agent: bool,
        /// Tell on stderr what the search is doing, column by column: the
        /// inputs it tries, the best formula so far and how it ended.
        /// Without it, a one-line progress display is shown on stderr when
        /// it is a terminal.
        #[arg(long, short)]
        verbose: bool,
        /// Stop starting new searches after this many seconds and report
        /// what was found so far. The columns being searched then finish
        /// first; the ones not searched are listed (`partial` in JSON).
        #[arg(long, value_name = "SECONDS", value_parser = parse_time_limit)]
        time_limit: Option<f64>,
    },
    /// Find formulas for one column.
    Fit {
        #[command(flatten)]
        file: FileArgs,
        /// The column to explain.
        #[arg(long, short)]
        target: String,
        /// Columns to use as inputs (comma separated; default: all others).
        #[arg(long, value_delimiter = ',')]
        inputs: Vec<String>,
        /// Maximum formula size (1 to 9); larger finds more but is slower.
        #[arg(long, default_value_t = 7)]
        max_size: usize,
        /// Number of formulas to show (1 to 50).
        #[arg(long, default_value_t = 10)]
        results: usize,
        /// Stop the search after this many seconds and show the best
        /// formulas found so far.
        #[arg(long, value_name = "SECONDS", value_parser = parse_time_limit)]
        time_limit: Option<f64>,
    },
    /// Check a formula you suspect (`--formula "vat = rate * net"`), or the
    /// formulas of a saved report (`--report`, from `regrex scan --json` or
    /// `--agent`) on a file such as next month's export, without searching:
    /// how many rows follow each one, and the rows that break it.
    #[command(group(clap::ArgGroup::new("what").required(true).args(["report", "formula"])))]
    Check {
        #[command(flatten)]
        file: FileArgs,
        /// The saved report whose formulas are checked.
        #[arg(long, value_name = "REPORT", conflicts_with_all = ["formula", "target", "tolerance"])]
        report: Option<PathBuf>,
        /// A formula over the file's columns, such as `vat = 0.21 * net`.
        /// Names that are not columns are constants to fit: `vat = rate *
        /// net` finds the rate. Names in another case are read as the
        /// column, and constants that look like a misspelled column are
        /// warned about.
        #[arg(long)]
        formula: Option<String>,
        /// The column the formula computes, when the formula does not start
        /// with `column =`.
        #[arg(long, short)]
        target: Option<String>,
        /// For measured data: a row matches when the formula is within this
        /// share of its value (0.01 = 1%), not only within the column's
        /// rounding. Up to 0.5.
        #[arg(long)]
        tolerance: Option<f64>,
    },
    /// Fill the empty cells of the columns computed from others with their
    /// formula, rounded the way the column is written, and find the cells
    /// that break it. Writes the file as CSV (to `--output`, or to stdout
    /// with the summary on stderr); with `--json`, prints the summary as
    /// JSON instead of the file.
    Fill {
        #[command(flatten)]
        file: FileArgs,
        /// Use the formulas of this saved report (`regrex scan --json` or
        /// `--agent`) instead of scanning.
        #[arg(long, value_name = "REPORT")]
        report: Option<PathBuf>,
        /// Where to write the repaired CSV.
        #[arg(long, short, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Add a `<column>_regrex` column per formula saying, for each row,
        /// `filled`, `breaks`, `replaced` or `ok`.
        #[arg(long)]
        flag: bool,
        /// Also replace the values that break the formula.
        #[arg(long)]
        overwrite: bool,
        /// The least confidence a formula needs to change cells: `sure`,
        /// `likely` (default) or `doubtful`.
        #[arg(long, value_name = "LEVEL", default_value = "likely", value_parser = parse_confidence)]
        min_confidence: regrex_core::confidence::Confidence,
    },
    /// Tell what a table holds without searching for formulas: every
    /// column with its role (group key, order, category, code, measurement),
    /// values and range, and the relations between text columns.
    Describe {
        #[command(flatten)]
        file: FileArgs,
    },
    /// Run a Model Context Protocol server on stdin/stdout, so AI assistants
    /// can scan datasets and fit formulas.
    Mcp {
        /// A folder the server may read files from (repeat for several).
        /// Default: the folder the server is started in. `--allow /` allows
        /// every file.
        #[arg(long, value_name = "DIR")]
        allow: Vec<PathBuf>,
        /// Largest file the server opens, such as 500MB or 2GB.
        #[arg(long, value_name = "SIZE", default_value = "2GB", value_parser = mcp::parse_size)]
        max_file_size: u64,
    },
}

#[derive(Args)]
struct FileArgs {
    /// A CSV file or a spreadsheet (.xlsx, .xls, .ods) with column names in the first row, a JSON file (.json, .ndjson, .jsonl) with one object per row, a Parquet or Arrow file (.parquet, .arrow, .feather), or a SQLite database (.sqlite, .db).
    file: PathBuf,
    /// Sheet of a spreadsheet, or table of a SQLite database, to read (default: the first one).
    #[arg(long)]
    sheet: Option<String>,
    /// A second file whose rows are matched with those of the first on the
    /// columns both have (a line, a track and a chainage), to find the
    /// relations between the two files. Without such columns, files that
    /// both give coordinates (x and y, or a WKT point) are matched on the
    /// nearest point.
    #[arg(long, value_name = "FILE")]
    with: Option<PathBuf>,
    /// Columns to ignore (comma separated), for example IDs.
    #[arg(long, value_delimiter = ',')]
    ignore: Vec<String>,
    /// Print JSON instead of a table.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Reads the file (and the `--with` file), telling on stderr how the rows
/// of the two files were matched.
fn load(file: &FileArgs) -> Result<regrex_io::Opened, String> {
    regrex_io::open::check_sheet(&file.file, file.sheet.as_deref())?;
    let opened = regrex_io::open(
        &file.file,
        file.sheet.as_deref(),
        file.with.as_deref(),
        &file.ignore,
    )?;
    if let Some(j) = &opened.joined {
        eprintln!("{}", j.summary());
    }
    Ok(opened)
}

pub(crate) use regrex_io::open::column_index;

/// Checks the formulas of the saved report at `report` on `loaded`.
pub(crate) fn check_report(
    source: &str,
    loaded: &regrex_io::Loaded,
    report: &std::path::Path,
) -> Result<regrex_io::recheck::RecheckReport, String> {
    let text = std::fs::read_to_string(report)
        .map_err(|e| format!("cannot read {}: {e}", report.display()))?;
    let saved: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not JSON: {e}", report.display()))?;
    regrex_io::recheck::recheck(source, loaded, &saved, &report.display().to_string())
}

/// The most formulas per column a scan may look for.
pub(crate) const MAX_FORMULAS: usize = 5;

/// The largest formula size any boundary accepts. The enumerator's work
/// grows fast with size, and every schema (MCP, Python, WASM) already
/// promises this bound; the CLI now keeps the same promise instead of
/// accepting a size that would hang or exhaust memory.
pub(crate) const MAX_FORMULA_SIZE: usize = 9;

/// The most candidate formulas a fit may return.
pub(crate) const MAX_FIT_RESULTS: usize = 50;

/// Checks a formula-size argument, with the error every boundary shares.
pub(crate) fn check_max_size(max_size: usize) -> Result<(), String> {
    if (1..=MAX_FORMULA_SIZE).contains(&max_size) {
        Ok(())
    } else {
        Err(format!(
            "max size must be from 1 to {MAX_FORMULA_SIZE}, got {max_size}"
        ))
    }
}

/// Checks the options of a fit before any file is read.
pub(crate) fn check_fit_options(max_size: usize, results: usize) -> Result<(), String> {
    check_max_size(max_size)?;
    if (1..=MAX_FIT_RESULTS).contains(&results) {
        Ok(())
    } else {
        Err(format!(
            "results must be from 1 to {MAX_FIT_RESULTS}, got {results}"
        ))
    }
}

/// Scan settings from the options of `regrex scan` and the MCP tool.
pub(crate) fn parse_depth(s: &str) -> Result<Depth, String> {
    s.parse()
}

/// The settings of a scan: those of `depth`, changed by the options given.
pub(crate) fn scan_config(
    depth: Depth,
    min_match: f64,
    max_size: Option<usize>,
    tolerance: Option<f64>,
    max_formulas: Option<usize>,
) -> Result<ScanConfig, String> {
    let mut config = ScanConfig::with_depth(depth);
    let max_size = max_size.unwrap_or(config.search.max_size);
    let max_formulas = max_formulas.unwrap_or(config.max_formulas);
    if !(1..=MAX_FORMULAS).contains(&max_formulas) {
        return Err(format!(
            "max formulas must be from 1 to {MAX_FORMULAS}, got {max_formulas}"
        ));
    }
    if !(min_match.is_finite() && (0.0..=1.0).contains(&min_match)) {
        return Err(format!("min match must be from 0 to 1, got {min_match}"));
    }
    check_max_size(max_size)?;
    config.min_match = min_match;
    config.max_formulas = max_formulas;
    config.search.max_size = max_size;
    if let Some(t) = tolerance {
        if !(t > 0.0 && t <= 0.5) {
            return Err(format!(
                "tolerance must be above 0 and at most 0.5, got {t}"
            ));
        }
        config.rel_tolerance = t;
    }
    Ok(config)
}

/// The table's own names of the columns asked for (`Tip` is `tip`), so
/// that the report keeps what is about them.
pub(crate) fn own_names(table: &Table, columns: &[String]) -> Result<Vec<String>, String> {
    columns
        .iter()
        .map(|c| column_index(table, c).map(|i| table.names[i].clone()))
        .collect()
}

/// Runs a scan of every column, or of the given ones, telling `on_event`
/// what the search is doing.
pub(crate) fn scan_columns(
    loaded: &regrex_io::Loaded,
    columns: &[String],
    config: &ScanConfig,
    on_event: &(dyn Fn(ScanEvent) + Sync),
) -> Result<ScanResult, String> {
    if columns.is_empty() {
        return Ok(scan_detailed(&loaded.table, config, on_event));
    }
    // As in a full scan: copies are not used as inputs.
    let copies = find_copies(&loaded.table, config);
    let mut out = ScanResult::default();
    for name in columns {
        let index = column_index(&loaded.table, name)?;
        if config.search.stop.is_stopped() {
            out.stopped.push(index);
            continue;
        }
        let e = explain_column_detailed(&loaded.table, index, config, &copies, on_event);
        out.derived.extend(e.found);
        out.near_misses.extend(e.near_misses);
    }
    Ok(out)
}

/// One line on stderr per formula found or improved, and per stage, for
/// `--progressive`.
fn print_stage(table: &Table, update: &regrex_core::StageUpdate) {
    match update {
        regrex_core::StageUpdate::Column {
            depth,
            found: Some(d),
            improved: true,
            ..
        } => eprintln!(
            "{depth}: {} = {}   {}/{} rows",
            table.names[d.target], d.formula_text, d.matched, d.checked
        ),
        regrex_core::StageUpdate::Finished { depth, result } => eprintln!(
            "{depth} search done: {} formulas{}",
            result.derived.len(),
            if result.stopped.is_empty() {
                String::new()
            } else {
                format!(", {} columns not searched to the end", result.stopped.len())
            }
        ),
        _ => {}
    }
}

/// One line on stderr per [`ScanEvent`], for `--verbose`.
fn print_event(table: &Table, event: &ScanEvent) {
    let name = |c: usize| table.names[c].as_str();
    let line = match event {
        ScanEvent::Started {
            target,
            inputs,
            rows,
        } => {
            let inputs: Vec<&str> = inputs.iter().map(|&c| name(c)).collect();
            format!(
                "{}: searching {rows} rows with {}",
                name(*target),
                inputs.join(", ")
            )
        }
        ScanEvent::Best {
            target,
            formula,
            matched,
            checked,
        } => format!(
            "{}: best so far {formula} ({matched}/{checked} rows)",
            name(*target)
        ),
        ScanEvent::SecondFormula { target, rows } => format!(
            "{}: looking for a second formula on the {rows} rows that break it",
            name(*target)
        ),
        ScanEvent::Done {
            target,
            found,
            near_misses,
        } => {
            let what = if *found { "found" } else { "no formula" };
            let almost = match near_misses {
                0 => String::new(),
                1 => ", 1 near miss".to_string(),
                n => format!(", {n} near misses"),
            };
            format!("{}: {what}{almost}", name(*target))
        }
        // Events added later are not shown.
        _ => return,
    };
    eprintln!("{line}");
}

/// Searches formulas for one column, using the rows with no missing values.
///
/// The target may not be one of its own inputs: `total = total` is a
/// perfect fit and a useless answer, and an agent reading the report could
/// mistake it for a discovered rule. Repeated inputs are dropped.
/// `stop` lets the MCP server cancel the search; the CLI passes a switch
/// nobody flips.
pub(crate) fn fit_column(
    loaded: &regrex_io::Loaded,
    target: &str,
    inputs: &[String],
    max_size: usize,
    results: usize,
    stop: &Stop,
    allow_partial: bool,
) -> Result<output::FitReport, String> {
    check_fit_options(max_size, results)?;
    let table = &loaded.table;
    let t = column_index(table, target)?;
    if table.is_category(t) {
        // Its numbers are codes for labels: a formula for them means nothing.
        let labels = table
            .labels
            .get(t)
            .and_then(Option::as_ref)
            .map_or(0, Vec::len);
        let labels = if labels > 0 {
            format!("{labels} labels")
        } else {
            "labels".to_string()
        };
        return Err(format!(
            "{} is text read as {labels} (a category), so no formula computes it; `regrex describe` (MCP describe_table) lists the rules on other columns that set categories, such as `who = child when age < 16`",
            table.names[t]
        ));
    }
    // Categories are never inputs either: their codes are arbitrary.
    let mut input_cols: Vec<usize> = if inputs.is_empty() {
        (0..table.columns.len())
            .filter(|&c| c != t && !table.is_category(c))
            .collect()
    } else {
        inputs
            .iter()
            .map(|n| {
                let c = column_index(table, n)?;
                if table.is_category(c) {
                    return Err(format!(
                        "{} is text read as labels (a category), so it cannot be an input of a formula",
                        table.names[c]
                    ));
                }
                Ok(c)
            })
            .collect::<Result<_, _>>()?
    };
    if input_cols.contains(&t) {
        return Err(format!(
            "the target column {target:?} cannot be one of its own inputs"
        ));
    }
    // Drop repeats, keeping the order the caller asked for.
    let mut seen: Vec<usize> = Vec::new();
    input_cols.retain(|c| {
        if seen.contains(c) {
            false
        } else {
            seen.push(*c);
            true
        }
    });
    if input_cols.is_empty() {
        return Err("at least one input column is needed".into());
    }
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| {
            table.columns[t][r].is_finite()
                && input_cols.iter().all(|&c| table.columns[c][r].is_finite())
        })
        .collect();
    let x: Vec<Vec<f64>> = input_cols
        .iter()
        .map(|&c| rows.iter().map(|&r| table.columns[c][r]).collect())
        .collect();
    let y: Vec<f64> = rows.iter().map(|&r| table.columns[t][r]).collect();
    // Use units only when every column involved has one.
    let mut config = SearchConfig::default();
    config.max_size = max_size;
    config.max_results = results;
    let dims: Option<Vec<_>> = input_cols
        .iter()
        .map(|&c| table.unit(c).map(|u| u.dim))
        .collect();
    if let (Some(dims), Some(unit)) = (dims, table.unit(t)) {
        config.input_dims = Some(dims);
        config.target_dim = Some(unit.dim);
    }
    config.relative = regrex_core::spans_orders_of_magnitude(&y);
    config.local_search = true;
    config.stop = stop.clone();
    let found = search(&x, &y, &config).map_err(|e| e.to_string())?;
    if stop.is_stopped() && !allow_partial {
        // A cancelled search returns what it had found so far, which for a
        // fit would look like a finished answer. Say so instead.
        return Err("cancelled".into());
    }
    let names: Vec<String> = input_cols.iter().map(|&c| table.names[c].clone()).collect();
    Ok(
        output::FitReport::new(&table.names[t], &names, rows.len(), &found)
            .ranked_within_1pct(config.relative),
    )
}

/// The table an exported SQL query reads: the sheet or SQLite table, else
/// the file name without its extension.
fn table_name(file: &FileArgs) -> String {
    file.sheet
        .clone()
        .or_else(|| {
            file.file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "data".to_string())
}

/// Prints the formulas found as code (`--export`).
fn print_export(
    file: &FileArgs,
    loaded: &regrex_io::Loaded,
    derived: &[regrex_core::DerivedColumn],
    target: regrex_io::export::Target,
    stopped: &[usize],
) {
    let exported = regrex_io::export::export(loaded, derived, target);
    print!(
        "{}",
        regrex_io::export::render(&exported, target, &table_name(file))
    );
    if exported.is_empty() {
        eprintln!("No formulas found to export.");
    }
    let note = partial_text(&loaded.table, stopped);
    if !note.is_empty() {
        eprint!("{note}");
    }
}

/// Parses `--min-confidence`.
pub(crate) fn parse_confidence(text: &str) -> Result<regrex_core::confidence::Confidence, String> {
    use regrex_core::confidence::Confidence;
    match text {
        "sure" => Ok(Confidence::Sure),
        "likely" => Ok(Confidence::Likely),
        "doubtful" => Ok(Confidence::Doubtful),
        other => Err(format!("expected sure, likely or doubtful, got {other:?}")),
    }
}

/// Parses `--time-limit`: a number of seconds above 0.
fn parse_time_limit(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(t) if t > 0.0 && t.is_finite() => Ok(t),
        _ => Err(format!("must be a number of seconds above 0, got {text:?}")),
    }
}

/// A switch that turns itself on after `time_limit` seconds, if given.
fn stop_after(time_limit: Option<f64>) -> Stop {
    match time_limit {
        Some(t) => Stop::new().with_time_limit(std::time::Duration::from_secs_f64(t)),
        None => Stop::new(),
    }
}

/// The `partial` note of a scan stopped by `--time-limit`: the columns it
/// did not search. `None` when every column was searched.
fn partial_note(table: &Table, stopped: &[usize]) -> Option<serde_json::Value> {
    if stopped.is_empty() {
        return None;
    }
    let names: Vec<&str> = stopped.iter().map(|&c| table.names[c].as_str()).collect();
    Some(serde_json::json!({ "reason": "time_limit", "not_searched": names }))
}

/// Adds the `partial` note to a JSON report, as the MCP server does.
fn with_partial(json: String, partial: Option<&serde_json::Value>) -> String {
    with_fields(json, &[("partial", partial)])
}

/// Adds fields to a JSON report, leaving out those that are `None`.
fn with_fields(json: String, fields: &[(&str, Option<&serde_json::Value>)]) -> String {
    if fields.iter().all(|(_, v)| v.is_none()) {
        return json;
    }
    match serde_json::from_str::<serde_json::Value>(&json) {
        Ok(mut value) if value.is_object() => {
            for (key, v) in fields {
                if let Some(v) = v {
                    value[*key] = (*v).clone();
                }
            }
            serde_json::to_string_pretty(&value).unwrap_or(json)
        }
        _ => json,
    }
}

/// The line the text report ends with when `--time-limit` cut the scan.
fn partial_text(table: &Table, stopped: &[usize]) -> String {
    if stopped.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = stopped.iter().map(|&c| table.names[c].as_str()).collect();
    format!(
        "\nTime limit reached: not searched to the end: {}\n",
        names.join(", ")
    )
}

/// A one-line progress display on stderr (`3/7 columns done · searching
/// weight · 12 s`),
/// rewritten in place. Shown only when stderr is a terminal, so logs and
/// pipes stay clean.
struct Progress {
    shown: bool,
    total: usize,
    started: std::time::Instant,
    state: std::sync::Mutex<(usize, String)>,
}

impl Progress {
    fn new(enabled: bool, total: usize) -> Self {
        use std::io::IsTerminal;
        Progress {
            shown: enabled && std::io::stderr().is_terminal(),
            total,
            started: std::time::Instant::now(),
            state: std::sync::Mutex::new((0, String::new())),
        }
    }

    fn event(&self, table: &Table, event: &ScanEvent) {
        if !self.shown {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match event {
            ScanEvent::Started { target, .. } => state.1 = table.names[*target].clone(),
            ScanEvent::Done { .. } => state.0 += 1,
            _ => return,
        }
        eprint!(
            "\r\x1b[2K{}/{} columns done · searching {} · {} s",
            state.0,
            self.total,
            state.1,
            self.started.elapsed().as_secs()
        );
    }

    fn finish(&self) {
        if self.shown {
            eprint!("\r\x1b[2K");
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Scan {
            file,
            columns,
            min_match,
            depth,
            max_size,
            tolerance,
            max_formulas,
            mermaid,
            export,
            quick,
            sample,
            progressive,
            agent,
            verbose,
            time_limit,
        } => {
            // Bad options fail before the file is read, not after.
            let mut config = scan_config(depth, min_match, max_size, tolerance, max_formulas)?;
            config.search.stop = stop_after(time_limit);
            let opened = load(&file)?;
            let loaded = &opened.loaded;
            let table = &loaded.table;
            let columns = own_names(table, &columns)?;
            let name = file.file.display().to_string();
            let stopped: Vec<usize>;
            let export_json: Option<serde_json::Value>;
            let mut report = if quick {
                let size = sample.unwrap_or(regrex_io::open::default_sample(table.n_rows()));
                let q = regrex_core::scan_quick(table, &config, size, |d, confirmed| {
                    let stage = if confirmed {
                        "confirmed"
                    } else {
                        "provisional"
                    };
                    eprintln!("{stage}: {} = {}", table.names[d.target], d.formula_text);
                });
                stopped = q.stopped.clone();
                export_json = export
                    .map(|t| regrex_io::export::to_json(loaded, &q.derived, t, &table_name(&file)));
                if let (Some(target), false, false) = (export, agent, file.json) {
                    print_export(&file, loaded, &q.derived, target, &stopped);
                    return Ok(());
                }
                if agent {
                    let report =
                        regrex_io::agent::AgentReport::new(&name, loaded, &q.derived, &[], &[])
                            .with_join(opened.joined.as_ref())
                            .with_quick(table, &q)
                            .with_tolerance(tolerance);
                    let partial = partial_note(table, &stopped);
                    println!(
                        "{}",
                        with_fields(
                            report.to_json(),
                            &[
                                ("partial", partial.as_ref()),
                                ("export", export_json.as_ref())
                            ]
                        )
                    );
                    return Ok(());
                }
                output::ScanReport::new(&name, loaded, &q.derived)
                    .with_quick(table, &q)
                    .with_tolerance(tolerance)
            } else {
                let total = if columns.is_empty() {
                    table.columns.len()
                } else {
                    columns.len()
                };
                let progress =
                    Progress::new(!verbose && !agent && !file.json && !progressive, total);
                let on_event = |e: ScanEvent| {
                    if verbose {
                        print_event(table, &e);
                    }
                    progress.event(table, &e);
                };
                let found = if progressive {
                    Ok(regrex_core::scan_in_stages(
                        table,
                        &config,
                        &on_event,
                        &|u| print_stage(table, &u),
                    ))
                } else {
                    scan_columns(loaded, &columns, &config, &on_event)
                };
                progress.finish();
                let found = found?;
                stopped = found.stopped.clone();
                export_json = export.map(|t| {
                    regrex_io::export::to_json(loaded, &found.derived, t, &table_name(&file))
                });
                if let (Some(target), false, false) = (export, agent, file.json) {
                    print_export(&file, loaded, &found.derived, target, &stopped);
                    return Ok(());
                }
                if agent {
                    let report = regrex_io::agent::AgentReport::new(
                        &name,
                        loaded,
                        &found.derived,
                        &found.near_misses,
                        &columns,
                    )
                    .with_join(opened.joined.as_ref())
                    .with_tolerance(tolerance);
                    let partial = partial_note(table, &stopped);
                    println!(
                        "{}",
                        with_fields(
                            report.to_json(),
                            &[
                                ("partial", partial.as_ref()),
                                ("export", export_json.as_ref())
                            ]
                        )
                    );
                    return Ok(());
                }
                output::ScanReport::new(&name, loaded, &found.derived)
                    .with_near_misses(table, &found.near_misses)
                    .with_tolerance(tolerance)
            };
            report = report.with_join(opened.joined.as_ref());
            if !columns.is_empty() {
                report = report.with_requested(table, &columns);
            }
            if file.json {
                let partial = partial_note(table, &stopped);
                println!(
                    "{}",
                    with_fields(
                        report.to_json(),
                        &[
                            ("partial", partial.as_ref()),
                            ("export", export_json.as_ref())
                        ]
                    )
                );
            } else if mermaid {
                print!("{}", report.to_mermaid());
            } else {
                print!("{}", report.to_text());
                print!("{}", partial_text(table, &stopped));
            }
            Ok(())
        }
        Command::Fit {
            file,
            target,
            inputs,
            max_size,
            results,
            time_limit,
        } => {
            check_fit_options(max_size, results)?;
            let opened = load(&file)?;
            let stop = stop_after(time_limit);
            let report = fit_column(
                &opened.loaded,
                &target,
                &inputs,
                max_size,
                results,
                &stop,
                true,
            )?;
            let partial = stop
                .is_stopped()
                .then(|| serde_json::json!({ "reason": "time_limit" }));
            if file.json {
                println!("{}", with_partial(report.to_json(), partial.as_ref()));
            } else {
                print!("{}", report.to_text());
                if partial.is_some() {
                    println!("\nTime limit reached: these are the best formulas found so far.");
                }
            }
            Ok(())
        }
        Command::Check {
            file,
            report: None,
            formula: Some(formula),
            target,
            tolerance,
        } => {
            let opened = load(&file)?;
            let loaded = &opened.loaded;
            let own = regrex_io::own_formula::parse_own_formula(
                &loaded.table.names,
                target.as_deref(),
                &formula,
            )?;
            let config = scan_config(Depth::Normal, 0.9, None, tolerance, None)?;
            let (found, value) =
                regrex_io::own_formula::check_own_formula(&loaded.table, &own, &config)?;
            if file.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            for w in &own.warnings {
                println!("Warning: {w}");
            }
            let name = file.file.display().to_string();
            let mut report = output::ScanReport::new(&name, loaded, std::slice::from_ref(&found))
                .with_tolerance(tolerance);
            // Only the formula asked about.
            report.trends.clear();
            report.not_found.clear();
            print!("{}", report.to_text());
            if let Some(constants) = value["constants"].as_object() {
                let list: Vec<String> = constants
                    .iter()
                    .map(|(k, v)| match v.as_f64() {
                        Some(x) => format!("{k} = {}", regrex_core::expr::format_number(x)),
                        None => format!("{k} (fitted, not shown)"),
                    })
                    .collect();
                println!("\nFitted constants: {}", list.join(", "));
            }
            Ok(())
        }
        Command::Check { file, report, .. } => {
            let report = report.ok_or("give --formula or --report")?;
            let opened = load(&file)?;
            let r = check_report(&file.file.display().to_string(), &opened.loaded, &report)?;
            if file.json {
                println!("{}", r.to_json());
            } else {
                print!("{}", r.to_text());
            }
            Ok(())
        }
        Command::Fill {
            file,
            report,
            output,
            flag,
            overwrite,
            min_confidence,
        } => {
            if file.with.is_some() {
                return Err("fill works on one file: --with is not supported".into());
            }
            let opened = load(&file)?;
            let loaded = &opened.loaded;
            let derived = match &report {
                Some(path) => {
                    let text = std::fs::read_to_string(path)
                        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                    let saved: serde_json::Value = serde_json::from_str(&text)
                        .map_err(|e| format!("{} is not JSON: {e}", path.display()))?;
                    regrex_io::recheck::saved_derived(loaded, &saved)?
                }
                None => scan_columns(loaded, &[], &ScanConfig::default(), &|_| {})?.derived,
            };
            let options = regrex_io::fill::FillOptions {
                flag,
                overwrite,
                min_confidence,
            };
            let filled = regrex_io::fill::fill(loaded, &derived, options);
            if file.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&filled.columns).map_err(|e| e.to_string())?
                );
                return Ok(());
            }
            let csv = filled.to_csv()?;
            match &output {
                Some(path) => {
                    std::fs::write(path, csv)
                        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                    print!("{}", filled.summary());
                }
                None => {
                    print!("{csv}");
                    eprint!("{}", filled.summary());
                }
            }
            Ok(())
        }
        Command::Describe { file } => {
            let opened = load(&file)?;
            let d = regrex_io::describe::Description::new(
                &file.file.display().to_string(),
                &opened.loaded,
                opened.joined.as_ref(),
            );
            if file.json {
                println!("{}", d.to_json());
            } else {
                print!("{}", d.to_text());
            }
            Ok(())
        }
        Command::Mcp {
            allow,
            max_file_size,
        } => {
            let access = mcp::Access::new(&allow, max_file_size)?;
            mcp::serve(std::io::stdin().lock(), std::io::stdout(), &access)
                .map_err(|e| e.to_string())
        }
    }
}
