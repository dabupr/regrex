//! `regrex`: find the formulas behind your data, from the command line.

use clap::{Args, Parser, Subcommand};
use regrex_core::{
    explain_column_detailed, find_copies, scan_detailed, search, ScanConfig, ScanEvent, ScanResult,
    SearchConfig, Stop, Table,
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
        /// Maximum formula size (1 to 9); larger finds more but is slower.
        #[arg(long, default_value_t = 5)]
        max_size: usize,
        /// For measured data: a row matches when the formula is within this
        /// share of its value (0.01 = 1%), not only within the column's
        /// rounding. Up to 0.5.
        #[arg(long)]
        tolerance: Option<f64>,
        /// At most this many formulas per column (1 to 5), the main one
        /// included: rows that break it may follow a second formula (another
        /// tax rate), a third, and so on.
        #[arg(long, default_value_t = 2)]
        max_formulas: usize,
        /// Print the column dependencies as a Mermaid diagram (renders on GitHub).
        #[arg(long, conflicts_with = "json")]
        mermaid: bool,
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
        /// Print a compact JSON report for AI agents: every column with what
        /// it holds, each formula with its errors, the near misses and the
        /// inputs tried for the columns left unexplained.
        #[arg(long, conflicts_with_all = ["json", "mermaid"])]
        agent: bool,
        /// Tell on stderr what the search is doing, column by column: the
        /// inputs it tries, the best formula so far and how it ended.
        #[arg(long, short)]
        verbose: bool,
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
    },
    /// Check the formulas of a saved report (`regrex scan --json` or
    /// `--agent`) on a file, such as next month's export, without searching:
    /// whether each still holds, and the rows that break it.
    Check {
        #[command(flatten)]
        file: FileArgs,
        /// The saved report whose formulas are checked.
        #[arg(long, value_name = "REPORT")]
        report: PathBuf,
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
pub(crate) fn scan_config(
    min_match: f64,
    max_size: usize,
    tolerance: Option<f64>,
    max_formulas: usize,
) -> Result<ScanConfig, String> {
    if !(1..=MAX_FORMULAS).contains(&max_formulas) {
        return Err(format!(
            "max formulas must be from 1 to {MAX_FORMULAS}, got {max_formulas}"
        ));
    }
    if !(min_match.is_finite() && (0.0..=1.0).contains(&min_match)) {
        return Err(format!("min match must be from 0 to 1, got {min_match}"));
    }
    check_max_size(max_size)?;
    let mut config = ScanConfig {
        min_match,
        max_formulas,
        ..ScanConfig::default()
    };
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
) -> Result<output::FitReport, String> {
    check_fit_options(max_size, results)?;
    let table = &loaded.table;
    let t = column_index(table, target)?;
    let mut input_cols: Vec<usize> = if inputs.is_empty() {
        (0..table.columns.len()).filter(|&c| c != t).collect()
    } else {
        inputs
            .iter()
            .map(|n| column_index(table, n))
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
    let mut config = SearchConfig {
        max_size,
        max_results: results,
        ..SearchConfig::default()
    };
    let dims: Option<Vec<_>> = input_cols
        .iter()
        .map(|&c| table.unit(c).map(|u| u.dim))
        .collect();
    if let (Some(dims), Some(unit)) = (dims, table.unit(t)) {
        config.input_dims = Some(dims);
        config.target_dim = Some(unit.dim);
    }
    config.relative = regrex_core::spans_orders_of_magnitude(&y);
    config.stop = stop.clone();
    let found = search(&x, &y, &config).map_err(|e| e.to_string())?;
    if stop.is_stopped() {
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

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Scan {
            file,
            columns,
            min_match,
            max_size,
            tolerance,
            max_formulas,
            mermaid,
            quick,
            sample,
            agent,
            verbose,
        } => {
            // Bad options fail before the file is read, not after.
            let config = scan_config(min_match, max_size, tolerance, max_formulas)?;
            let opened = load(&file)?;
            let loaded = &opened.loaded;
            let table = &loaded.table;
            let name = file.file.display().to_string();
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
                if agent {
                    let report =
                        regrex_io::agent::AgentReport::new(&name, loaded, &q.derived, &[], &[])
                            .with_join(opened.joined.as_ref())
                            .with_quick(table, &q)
                            .with_tolerance(tolerance);
                    println!("{}", report.to_json());
                    return Ok(());
                }
                output::ScanReport::new(&name, loaded, &q.derived)
                    .with_quick(table, &q)
                    .with_tolerance(tolerance)
            } else {
                let on_event = |e: ScanEvent| {
                    if verbose {
                        print_event(table, &e);
                    }
                };
                let found = scan_columns(loaded, &columns, &config, &on_event)?;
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
                    println!("{}", report.to_json());
                    return Ok(());
                }
                output::ScanReport::new(&name, loaded, &found.derived)
                    .with_near_misses(table, &found.near_misses)
                    .with_tolerance(tolerance)
            };
            report = report.with_join(opened.joined.as_ref());
            if !columns.is_empty() {
                report = report.only_columns(&columns);
            }
            if file.json {
                println!("{}", report.to_json());
            } else if mermaid {
                print!("{}", report.to_mermaid());
            } else {
                print!("{}", report.to_text());
            }
            Ok(())
        }
        Command::Fit {
            file,
            target,
            inputs,
            max_size,
            results,
        } => {
            check_fit_options(max_size, results)?;
            let opened = load(&file)?;
            let report = fit_column(
                &opened.loaded,
                &target,
                &inputs,
                max_size,
                results,
                &Stop::new(),
            )?;
            if file.json {
                println!("{}", report.to_json());
            } else {
                print!("{}", report.to_text());
            }
            Ok(())
        }
        Command::Check { file, report } => {
            let opened = load(&file)?;
            let r = check_report(&file.file.display().to_string(), &opened.loaded, &report)?;
            if file.json {
                println!("{}", r.to_json());
            } else {
                print!("{}", r.to_text());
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
