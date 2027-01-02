//! A [Model Context Protocol](https://modelcontextprotocol.io) server, so AI
//! assistants can use Regrex as a tool.
//!
//! The server speaks JSON-RPC 2.0 over stdio: one message per line on stdin,
//! one response per line on stdout. It has no state between calls and only
//! reads the files it is asked about, inside the folders it was allowed to
//! read ([`Access`]).

use crate::{fit_column, scan_columns};
use regrex_core::parse::parse_expr;
use regrex_core::units::{dimension_of, parse_unit, Dim, Dimension};
use regrex_core::{search, BinaryOp, Expr, ScanEvent, SearchConfig, Stop, UnaryOp};
use regrex_io::report::{FitReport, ScanReport};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Mutex};

/// Most row numbers `check_formula` lists; the counts give the rest.
const MAX_EXCEPTION_ROWS: usize = 100;

/// Protocol versions this server understands, newest first.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Regrex finds the formulas behind tabular data. \
Use describe_table to see what a file holds without searching, and scan_dataset to find \
which columns of a CSV or spreadsheet are computed from other columns, and which rows \
break those formulas. Use fit_formula to find candidate formulas for one column, \
fit_values for numbers you already have, check_formula to test a formula you suspect, \
check_report to check the formulas of a saved scan on a new file (next month's export), \
fill_table to fill the empty cells of computed columns (it returns the changed cells and \
writes no file), and check_units to see whether a formula is dimensionally consistent. \
Formulas use + - * / ^, div, mod, sqrt, exp, log, sin, cos, and the constants pi and e.";

/// A path as an assistant may write it, made a file path: spaces around it
/// trimmed, a `file://` URI (MCP roots are written so) turned into its path
/// with `%20` and the like decoded, and a leading `~` read as the home
/// folder. The result is checked against the allowed folders like any
/// other path.
fn as_written(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let text = text.trim();
    let text = match text.strip_prefix("file://") {
        // `file://localhost/x` or `file:///x`.
        Some(rest) => percent_decoded(rest.strip_prefix("localhost").unwrap_or(rest)),
        None => text.to_string(),
    };
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (text.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            PathBuf::from(home).join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(text),
    }
}

/// `text` with its `%XX` escapes decoded; left as it is when they do not
/// make UTF-8.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// Which files the server may open: those inside the allowed folders, up to
/// a size limit. Paths are resolved (`..` and symbolic links) before they are
/// compared, so neither leads out of an allowed folder.
pub struct Access {
    /// Each allowed folder, as given (made absolute) and resolved.
    allowed: Vec<(PathBuf, PathBuf)>,
    max_file_size: u64,
}

impl Access {
    /// The folders in `allow` (the current folder when empty) and the largest
    /// file size in bytes.
    pub fn new(allow: &[PathBuf], max_file_size: u64) -> Result<Self, String> {
        let current =
            std::env::current_dir().map_err(|e| format!("cannot read the current folder: {e}"))?;
        let dirs = if allow.is_empty() {
            vec![current.clone()]
        } else {
            allow.to_vec()
        };
        let allowed = dirs
            .iter()
            .map(|dir| {
                let resolved = dir
                    .canonicalize()
                    .map_err(|e| format!("cannot allow {}: {e}", dir.display()))?;
                if !resolved.is_dir() {
                    return Err(format!("cannot allow {}: not a folder", dir.display()));
                }
                Ok((normalize(&current.join(dir)), resolved))
            })
            .collect::<Result<_, String>>()?;
        Ok(Access {
            allowed,
            max_file_size,
        })
    }

    /// The resolved path of `path`, when the server may open it.
    fn check(&self, path: &Path) -> Result<PathBuf, String> {
        let written = as_written(path);
        let path = written.as_path();
        let outside = || {
            let dirs: Vec<String> = self
                .allowed
                .iter()
                .map(|(given, _)| given.display().to_string())
                .collect();
            format!(
                "{} is outside the folders this server may read ({}); the user can add one by starting it with --allow <folder>",
                path.display(),
                dirs.join(", ")
            )
        };
        // Compare the path as written first, so files outside are refused
        // without telling whether they exist.
        let absolute = normalize(
            &std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(path),
        );
        if !self
            .allowed
            .iter()
            .any(|(given, resolved)| absolute.starts_with(given) || absolute.starts_with(resolved))
        {
            return Err(outside());
        }
        let resolved = path.canonicalize().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                let base = std::env::current_dir()
                    .map(|d| format!("relative paths are read from {}; ", d.display()))
                    .unwrap_or_default();
                format!(
                    "no such file: {} ({base}folders this server may read: {})",
                    path.display(),
                    self.folders()
                )
            } else {
                format!("cannot open {}: {e}", path.display())
            }
        })?;
        if !self
            .allowed
            .iter()
            .any(|(_, dir)| resolved.starts_with(dir))
        {
            // A symbolic link that leads out of the allowed folders.
            return Err(outside());
        }
        if resolved.is_dir() {
            return Err(regrex_io::open::folder_listing(path, &resolved));
        }
        let size = std::fs::metadata(&resolved)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?
            .len();
        if size > self.max_file_size {
            return Err(format!(
                "{} is {}, larger than the {} this server opens; the user can raise the limit by starting it with --max-file-size",
                path.display(),
                show_size(size),
                show_size(self.max_file_size)
            ));
        }
        Ok(resolved)
    }
}

impl Access {
    /// The allowed folders, as given.
    fn folders(&self) -> String {
        self.allowed
            .iter()
            .map(|(given, _)| given.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Removes `.` and `..` from an absolute path without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }

    out
}

/// Parses a size such as `2GB`, `500 MB`, `64k` or `1000000` (bytes).
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let digits = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let number: f64 = number
        .parse()
        .map_err(|_| format!("{text:?} is not a size, such as 500MB or 2GB"))?;
    let factor: f64 = match unit.trim().to_ascii_lowercase().trim_end_matches('b') {
        "" => 1.0,
        "k" => 1e3,
        "m" => 1e6,
        "g" => 1e9,
        "t" => 1e12,
        _ => return Err(format!("{text:?} is not a size, such as 500MB or 2GB")),
    };
    Ok((number * factor) as u64)
}

fn show_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.1} kB", b / 1e3)
    } else {
        format!("{bytes} bytes")
    }
}

/// Reads requests from `input` until it closes and writes responses to `output`.
///
/// Tool calls run one at a time on a second thread, so that requests read
/// meanwhile are still answered: `notifications/cancelled` stops the scan it
/// names, and `ping` gets its answer at once.
pub fn serve(input: impl BufRead, output: impl Write + Send, access: &Access) -> io::Result<()> {
    let output = Mutex::new(output);
    let send = |message: &Value| -> io::Result<()> {
        let mut out = output.lock().unwrap_or_else(|e| e.into_inner());
        writeln!(out, "{message}")?;
        out.flush()
    };
    // The stop switch of each tool call not answered yet, by request id.
    let running: Mutex<HashMap<String, Stop>> = Mutex::new(HashMap::new());
    let (calls, queue) = mpsc::channel::<(Value, Value, Stop)>();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| -> io::Result<()> {
            for (id, params, stop) in queue {
                let token = params.pointer("/_meta/progressToken").cloned();
                let notify = |progress: usize, total: Option<usize>, message: &str| {
                    if let Some(token) = &token {
                        // A client that went away is noticed when the
                        // response is written.
                        let _ = send(&json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/progress",
                            "params": {
                                "progressToken": token,
                                "progress": progress,
                                "total": total,
                                "message": message,
                            },
                        }));
                    }
                };
                let call = Call::new(stop, &notify);
                let response = guarded_tool_response(id.clone(), &params, access, &call);
                lock(&running).remove(&id.to_string());
                send(&response)?;
            }
            Ok(())
        });
        let read = (|| -> io::Result<()> {
            for line in input.lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let message: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                let method = message.get("method").and_then(Value::as_str);
                let params = message.get("params").cloned().unwrap_or(json!({}));
                match (method, message.get("id")) {
                    (Some("notifications/cancelled"), None) => {
                        if let Some(id) = params.get("requestId") {
                            if let Some(stop) = lock(&running).get(&id.to_string()) {
                                stop.stop();
                            }
                        }
                    }
                    (Some("tools/call"), Some(id)) => {
                        let stop = Stop::new();
                        lock(&running).insert(id.to_string(), stop.clone());
                        if calls.send((id.clone(), params, stop)).is_err() {
                            // The worker stopped on a write error.
                            break;
                        }
                    }
                    _ => {
                        if let Some(response) = handle_line(&line, access) {
                            send(&response)?;
                        }
                    }
                }
            }
            Ok(())
        })();
        drop(calls);
        let worked = worker
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("a tool call panicked")));
        read.and(worked)
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a tool call can use while it runs: a switch that stops it (on
/// cancellation or after its time limit) and a way to report progress.
struct Call<'a> {
    stop: Stop,
    notify: &'a (dyn Fn(usize, Option<usize>, &str) + Sync),
    done: Mutex<usize>,
}

impl<'a> Call<'a> {
    fn new(stop: Stop, notify: &'a (dyn Fn(usize, Option<usize>, &str) + Sync)) -> Self {
        Call {
            stop,
            notify,
            done: Mutex::new(0),
        }
    }

    /// One more step done, out of `total` when known.
    fn step(&self, total: Option<usize>, message: &str) {
        // Counted and sent under one lock, so progress only goes up.
        let mut done = lock(&self.done);
        *done += 1;
        (self.notify)(*done, total, message);
    }
}

/// Handles one JSON-RPC message; notifications get no response.
fn handle_line(line: &str, access: &Access) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // A response or an invalid message; there is nothing to answer.
        return message
            .get("id")
            .filter(|_| message.get("result").is_none() && message.get("error").is_none())
            .map(|id| error(id.clone(), -32600, "invalid request"));
    };
    let id = message.get("id")?.clone();
    let params = message.get("params").cloned().unwrap_or(json!({}));
    Some(match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|&&v| v == requested)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            success(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "regrex",
                        "title": "Regrex",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => success(id, json!({})),
        "tools/list" => success(id, json!({ "tools": tools() })),
        "tools/call" => {
            guarded_tool_response(id, &params, access, &Call::new(Stop::new(), &|_, _, _| {}))
        }
        _ => error(id, -32601, &format!("method not found: {method}")),
    })
}

/// The response to a `tools/call` request, with a panic in the tool turned
/// into an error result for that one call.
///
/// Without this, one file or argument combination that panics anywhere in
/// the engine kills the worker thread, the request that caused it never
/// gets a JSON-RPC response, every queued call is lost with it, and the
/// client has to restart the server. The panic message itself is not sent
/// to the client: it can carry file contents and paths the caller did not
/// ask about, and the model cannot act on it anyway.
fn guarded_tool_response(id: Value, params: &Value, access: &Access, call: &Call) -> Value {
    guard_tool_call(id.clone(), || tool_response(id, params, access, call))
}

/// Runs one tool call, converting a panic into an `isError` result.
fn guard_tool_call(id: Value, run: impl FnOnce() -> Value) -> Value {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(response) => response,
        Err(_) => success(
            id,
            json!({
                "content": [{
                    "type": "text",
                    "text": "the tool failed unexpectedly on this input; the server is still running and other calls are unaffected",
                }],
                "isError": true,
            }),
        ),
    }
}

/// An error for an argument that `tool` does not take, such as `colums`:
/// it would be left out without a word, and the call would do something
/// else than the model meant.
fn unknown_argument(tool: &str, args: &Value) -> Option<ToolError> {
    let tools = tools();
    let schema = tools
        .as_array()?
        .iter()
        .find(|t| t["name"] == tool)?
        .get("inputSchema")?
        .get("properties")?
        .as_object()?;
    let known: Vec<String> = schema.keys().cloned().collect();
    let key = args
        .as_object()?
        .keys()
        .find(|k| !schema.contains_key(*k))?;
    let hint = regrex_io::own_formula::likely_column(key, &known)
        .map(|k| format!(" (did you mean {k:?}?)"))
        .unwrap_or_default();
    Some(ToolError::Failed(format!(
        "{tool} takes no argument {key:?}{hint}. It takes: {}",
        known.join(", ")
    )))
}

/// A `report` written as a string of JSON, as models often pass an object
/// they hold, made the object it holds.
fn unquote_report(args: &mut Value) {
    let Some(report) = args.get_mut("report") else {
        return;
    };
    if let Some(parsed) = report
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
    {
        *report = parsed;
    }
}

/// `column` read as `target` by the tools that take a target, as the
/// Python functions and most agents name it (#690).
fn column_as_target(tool: &str, args: &mut Value) {
    let takes = |name: &str| {
        tools().as_array().and_then(|ts| {
            ts.iter()
                .find(|t| t["name"] == tool)
                .and_then(|t| t["inputSchema"]["properties"].get(name))
                .map(|_| ())
        })
    };
    let Some(object) = args.as_object_mut() else {
        return;
    };
    if object.contains_key("target") || takes("target").is_none() || takes("column").is_some() {
        return;
    }
    if let Some(column) = object.remove("column") {
        object.insert("target".to_string(), column);
    }
}

/// The response to a `tools/call` request.
fn tool_response(id: Value, params: &Value, access: &Access, call: &Call) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let mut args = params.get("arguments").cloned().unwrap_or(json!({}));
    unquote_report(&mut args);
    column_as_target(name, &mut args);
    match unknown_argument(name, &args).map_or_else(|| call_tool(name, &args, access, call), Err) {
        Ok(result) => success(
            id,
            json!({
                "content": [{ "type": "text", "text": result.to_string() }],
                "structuredContent": result,
            }),
        ),
        Err(ToolError::Unknown) => {
            // A model that guessed a name (`scan_table`) learns the right one.
            let names: Vec<String> = tools()
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect();
            error(
                id,
                -32602,
                &format!("unknown tool: {name}; the tools are {}", names.join(", ")),
            )
        }
        // Tool failures are reported to the model, which can fix its call.
        Err(ToolError::Failed(message)) => success(
            id,
            json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            }),
        ),
    }
}
fn success(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tools() -> Value {
    let file = json!({
        "path": { "type": "string", "description": "Path to a CSV file or a spreadsheet (.xlsx, .xls, .ods) with column names in the first row, a JSON file (.json, .ndjson, .jsonl) with one object per row, a Parquet or Arrow file (.parquet, .arrow, .feather), or a SQLite database (.sqlite, .db). A gzipped file (data.csv.gz) is read as the file inside. Units can be written in headers, as in \"time (s)\"." },
        "sheet": { "type": "string", "description": "Sheet of a spreadsheet, or table of a SQLite database, to read (default: the first one)." },
        "with": { "type": "string", "description": "Optional path to a second file whose rows are matched with those of the first on the columns both have (text or whole numbers, such as a line, a track and a chainage), so relations between the two files are found. When they share no such column but both give coordinates (x and y columns, or a WKT POINT), each row of the smaller file is matched to the nearest point of the other (switches to the track they sit on). A column whose name is in both files gets the second file's name after it. How the rows were matched is in `joined`." },
        "ignore": { "type": "array", "items": { "type": "string" }, "description": "Columns to ignore, for example IDs." },
    });
    let with_file = |extra: Value| {
        let mut props = file.clone();
        props
            .as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        props
    };
    json!([
        {
            "name": "scan_dataset",
            "title": "Find computed columns",
            "description": "Finds the columns of a table that are computed from other columns, with their formula and the rows that break it (rows are counted from 1 after the header). near_misses lists formulas that hold on many rows but too few to report, or only where another column has some values (holds_when): good places to look next. rules lists the flags and categories set by conditions (grade = A when total >= 90; ...), which check_formula, fill_table and check_report also take.",
            "inputSchema": {
                "type": "object",
                "properties": with_file(json!({
                    "columns": { "type": "array", "items": { "type": "string" }, "description": "Only check these columns (default: all)." },
                    "min_match": { "type": "number", "minimum": 0, "maximum": 1, "description": "Report a column when its formula matches at least this fraction of rows (default 0.9)." },
                    "depth": { "type": "string", "enum": ["fast", "normal", "deep"], "description": "How far to look. fast: seconds rather than minutes (formulas of up to 4 nodes, one per column, none of the long searches); use it for a first look or when time matters. normal (default). deep: larger formulas, more inputs and formulas per column, several times slower; use it on a column that normal left unexplained. max_size and max_formulas change it further." },
                    "max_size": { "type": "integer", "minimum": 1, "maximum": 9, "description": "Maximum formula size (fast 4, normal 5, deep 6); larger is slower." },
                    "tolerance": { "type": "number", "exclusiveMinimum": 0, "maximum": 0.5, "description": "For measured data (physics, astronomy, sensors): a row matches when the formula is within this share of its value (0.01 = 1%), not only within the column's rounding. Without it, only formulas exact up to rounding are found." },
                    "max_formulas": { "type": "integer", "minimum": 1, "maximum": 5, "description": "At most this many formulas per column, the main one included (fast 1, normal 2, deep 3): rows that break it may follow a second formula (another tax rate), a third, and so on. Raise it when a column mixes more kinds of rows." },
                    "format": { "type": "string", "enum": ["report", "agent"], "description": "report (default): the scan report, as regrex scan --json. agent: a compact report for judging the results: every column (text or number, distinct values, range, whether searched and why not), the table structure, text relations and the rules that set flags and categories, each formula with its largest and median error, near misses with their reason, and the inputs tried for unexplained columns." },
                    "export": { "type": "string", "enum": ["sql", "python", "excel"], "description": "Also write the formulas found as code, in export: language, code (an SQL SELECT adding one <column>_regrex column per formula, a pandas function, or Excel formulas for row 2 with the file's column letters) and columns (each column's code, or a note on why it cannot be exported). Use it to apply a formula elsewhere instead of rewriting it by hand." },
                    "time_limit_s": { "type": "number", "exclusiveMinimum": 0, "description": "Optional time limit in seconds: columns not started by then are not searched, and the result says so in partial (reason time_limit, not_searched). The columns being searched when it passes finish first." },
                    "progressive": { "type": "boolean", "description": "Search in stages up to depth: every column fast first (seconds), then normal, then deep where still needed, each stage keeping the earlier formula unless it does better. With time_limit_s, the result then has the best formula found for every column, and partial.depth_reached says which stage ended for all columns. Default: true when time_limit_s is given (and neither columns nor quick), else false." },
                    "quick": { "type": "boolean", "description": "Search every column on a sample of rows first and confirm on all rows only the formulas found there. Several times faster on large files (a third of the time on 250,000 rows) with the same formulas in practice; columns without a formula on the sample are not searched again (listed in quick.not_searched), and near misses are not looked for. Cannot be combined with columns." },
                    "sample": { "type": "integer", "minimum": 1, "description": "Rows in the sample of a quick scan (default: 5% of the rows, at least 2000)." },
                })),
                "required": ["path"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "describe_table",
            "title": "Describe a table",
            "description": "Tells what a table holds without searching for formulas, in about the time it takes to read it: every column (text or number, distinct values, range, missing cells, how it was read), how the table is laid out (columns that split the rows into groups, the column that orders them, and the role of each column: group key, order, regime, code, identifier, flag, constant or measurement) the relations between text columns, and the rules that set flags and categories (adult_male = True when who = man; alone = True when sibsp = 0 and parch = 0). Call it first on a large or unknown file to decide which columns to scan.",
            "inputSchema": {
                "type": "object",
                "properties": file.clone(),
                "required": ["path"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "fit_formula",
            "title": "Fit formulas for a column",
            "description": "Finds candidate formulas for one column of a file from the other columns, from simplest to most accurate, with their error.",
            "inputSchema": {
                "type": "object",
                "properties": with_file(json!({
                    "target": { "type": "string", "description": "The column to explain." },
                    "inputs": { "type": "array", "items": { "type": "string" }, "description": "Columns to use as inputs (default: all others)." },
                    "max_size": { "type": "integer", "minimum": 1, "maximum": 9, "description": "Maximum formula size (default 7)." },
                    "results": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Number of formulas to return (default 10)." },
                    "time_limit_s": { "type": "number", "exclusiveMinimum": 0, "description": "Optional time limit in seconds: the search stops then and returns the best formulas found so far, with partial (reason time_limit). On many rows and inputs a fit can take minutes; give inputs to make it faster." },
                })),
                "required": ["path", "target"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "fit_values",
            "title": "Fit formulas for numbers",
            "description": "Finds candidate formulas target = f(inputs) for values given directly, for example measurements from a conversation. When the target takes a few values set by conditions on the inputs (20 rows or more), rule gives them, such as \"4.99 when subtotal < 50, else 0\".",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "inputs": { "type": "object", "additionalProperties": { "type": "array", "items": { "type": "number" } }, "description": "Input variables: name to list of values." },
                    "target": { "type": "array", "items": { "type": "number" }, "description": "Values to explain, one per row." },
                    "units": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional units of the inputs, such as {\"t\": \"s\"}; with target_unit, rules out formulas that mix units." },
                    "target_unit": { "type": "string", "description": "Optional unit of the target, such as \"m\"." },
                    "max_size": { "type": "integer", "minimum": 1, "maximum": 9, "description": "Maximum formula size (default 7)." },
                    "results": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Number of formulas to return (default 10)." },
                },
                "required": ["inputs", "target"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "check_formula",
            "title": "Check a formula against a file",
            "description": "Checks how many rows of a column follow a given formula over other columns, and lists the first 100 rows that do not; off_by gives the few fixed amounts most of them miss by, when they do (a term the formula leaves out). The formula or rule may be written as pandas, NumPy, a spreadsheet or SQL write it (df['net'] * 0.21, x**2, np.where(...), IF(...), CASE WHEN ... END), so code can be checked before it is used. Names that are not columns are constants to fit: \"rate * net\" finds the rate, given in constants. Names written in another case are read as the column; warnings lists those and any constant that looks like a misspelled column name (check it before trusting the result). A rule as scan_dataset gives it for a flag or a category, such as \"late = yes when delivered > due, else no\", is checked too: matched_rows, checked_rows, the wrong_rows that break it, and for the first of them wrong: what the column holds (actual), what the rule says (expected) and the values it reads.",
            "inputSchema": {
                "type": "object",
                "properties": with_file(json!({
                    "target": { "type": "string", "description": "The column the formula should compute (not needed when the formula starts with it, as in \"vat = 0.21 * net\")." },
                    "formula": { "type": "string", "description": "Formula over column names, such as \"0.21 * net\" or \"vat = 0.21 * net\", a shape with constants to fit, such as \"a * x^b\", or a rule, such as \"band = low when income < 20000; high when income >= 20000\"." },
                    "tolerance": { "type": "number", "exclusiveMinimum": 0, "maximum": 0.5, "description": "For measured data: a row matches when the formula is within this share of its value (0.01 = 1%), not only within the column's rounding." },
                    "export": { "type": "string", "enum": ["sql", "python", "excel"], "description": "Also write the formula or rule checked, with its fitted constants, as code in export (language, code, columns), as scan_dataset does." },
                })),
                "required": ["path", "formula"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "check_report",
            "title": "Check saved formulas on a new file",
            "description": "Checks every formula of a saved scan report (scan_dataset's result, in either format) on a file, without searching and without fitting constants again: for each one, status holds, worse (it lost more than 2% of its rows), broken (under half the rows), missing_columns or not_checkable (a formula per regime, between rows or approximate), the share of rows before and now, and the rows that break it with a diagnosis. Use it to see whether new data still follows rules found before.",
            "inputSchema": {
                "type": "object",
                "properties": with_file(json!({
                    "report": { "anyOf": [{ "type": "object" }, { "type": "string" }], "description": "The saved report: the JSON a scan_dataset call returned (format report or agent), or the path of a saved report." },
                    "report_path": { "type": "string", "description": "Instead of report, the path of a saved report (regrex scan --json or --agent)." },
                })),
                "required": ["path"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "fill_table",
            "title": "Fill the gaps of computed columns",
            "description": "Fills the empty cells of the columns computed from others with their formula, written the way the column writes its values (decimals, or a rounding rule such as truncated to cents), and finds the cells that break it, as regrex fill. Flags and categories set by a rule that holds on every row (grade = A when total >= 90; ...) are filled from the rule too, after the formulas. Writes no file: returns columns (for each formula: filled, breaks with breaks_rows, replaced, ambiguous, or skipped with the reason) and changes (row from 1, column, status filled or replaced, before, after), so the caller can apply them. Only formulas at least min_confidence change cells. Formulas come from a scan, from a saved report (report or report_path) to skip it, or from the formulas and rules you give (formulas).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": file["path"].clone(),
                    "sheet": file["sheet"].clone(),
                    "ignore": file["ignore"].clone(),
                    "report": { "anyOf": [{ "type": "object" }, { "type": "string" }], "description": "Optional saved report whose formulas are used instead of scanning: the JSON a scan_dataset call returned (format report or agent), or the path of a saved report." },
                    "report_path": { "type": "string", "description": "Instead of report, the path of a saved report (regrex scan --json or --agent)." },
                    "formulas": { "anyOf": [{ "type": "array", "items": { "type": "string" } }, { "type": "string" }], "description": "Instead of a scan or a report, the formulas and rules to fill from, each with its column: [\"vat = 0.21 * net\", \"late = yes when delivered > due, else no\"]. Fails on one that holds on fewer than half the rows, or that has constants to fit." },
                    "overwrite": { "type": "boolean", "description": "Also replace the cells that break a formula, when the row tells which cell is wrong (default false: they are only listed)." },
                    "min_confidence": { "type": "string", "enum": ["sure", "likely", "doubtful"], "description": "The least confidence a formula needs to change cells (default likely)." },
                    "max_changes": { "type": "integer", "minimum": 1, "description": "At most this many changed cells in changes (default 500); changes_total counts them all." },
                },
                "required": ["path"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
        {
            "name": "check_units",
            "title": "Check units of a formula",
            "description": "Computes the unit dimension of a formula from the units of its variables, and whether it matches an expected unit (expected, or the unit of the column before `=`). When the dimension matches but the units differ in size (d in km, v in km/h, t in min), scale says what one unit of the result is worth in the expected unit and message says what to multiply by; when the formula adds columns in units of different size (km + m), message says so.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "formula": { "type": "string", "description": "Formula, such as \"0.5 * m * v^2\" or \"E = 0.5 * m * v^2\"." },
                    "units": { "anyOf": [{ "type": "object", "additionalProperties": { "type": "string" } }, { "type": "string" }], "description": "Unit of each variable, such as {\"m\": \"kg\", \"v\": \"m/s\"}, or the same as text: \"m: kg, v: m/s\"." },
                    "expected": { "type": "string", "description": "Optional expected unit of the result, such as \"J\"." },
                },
                "required": ["formula", "units"],
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        },
    ])
}

enum ToolError {
    Unknown,
    Failed(String),
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        ToolError::Failed(message)
    }
}

fn call_tool(name: &str, args: &Value, access: &Access, call: &Call) -> Result<Value, ToolError> {
    match name {
        "scan_dataset" => {
            // Arguments are checked before the file is read, so a bad call
            // fails as a bad call and not as a missing file.
            let columns = strings(args, "columns")?;
            let min_match = number(args, "min_match")?.unwrap_or(0.9);
            let depth = match optional_string(args, "depth")? {
                None => regrex_core::Depth::Normal,
                Some(d) => crate::parse_depth(&d)?,
            };
            let max_size = optional_size(args, "max_size", 9)?;
            let tolerance = number(args, "tolerance")?;
            let max_formulas = optional_size(args, "max_formulas", crate::MAX_FORMULAS)?;
            let mut config =
                crate::scan_config(depth, min_match, max_size, tolerance, max_formulas)?;
            let agent = match optional_string(args, "format")?.as_deref() {
                None | Some("report") => false,
                Some("agent") => true,
                Some(other) => {
                    return Err(ToolError::Failed(format!(
                        "unknown format {other:?}, expected \"report\" or \"agent\""
                    )))
                }
            };
            let quick = optional_bool(args, "quick")?.unwrap_or(false);
            if quick && !columns.is_empty() {
                return Err("quick cannot be combined with columns".to_string().into());
            }
            let time_limit = number(args, "time_limit_s")?;
            let progressive = optional_bool(args, "progressive")?
                .unwrap_or(time_limit.is_some() && columns.is_empty() && !quick);
            if progressive && (quick || !columns.is_empty()) {
                return Err("progressive cannot be combined with quick or columns"
                    .to_string()
                    .into());
            }
            let export = optional_string(args, "export")?
                .map(|t| regrex_io::export::Target::parse(&t))
                .transpose()?;
            let (path, opened) = load(args, access)?;
            let columns = crate::own_names(&opened.loaded.table, &columns)?;
            let table_name = match optional_string(args, "sheet")? {
                Some(sheet) => sheet,
                None => PathBuf::from(&path)
                    .file_stem()
                    .map_or("data".to_string(), |s| s.to_string_lossy().into_owned()),
            };
            let with_export = |derived: &[regrex_core::DerivedColumn], mut value: Value| -> Value {
                if let Some(target) = export {
                    value["export"] = regrex_io::export::to_json(
                        &opened.loaded,
                        derived,
                        target,
                        &table_name,
                        opened.joined.as_ref(),
                    );
                }
                value
            };
            let loaded = &opened.loaded;
            let table = &loaded.table;
            config.search.stop = match time_limit {
                Some(t) if t > 0.0 && t.is_finite() => call
                    .stop
                    .clone()
                    .with_time_limit(std::time::Duration::from_secs_f64(t)),
                Some(t) => {
                    return Err(format!("time_limit_s must be above 0, got {t}").into());
                }
                None => call.stop.clone(),
            };
            let started = std::time::Instant::now();
            let partial = |stopped: &[usize], mut value: Value| -> Value {
                if !stopped.is_empty() {
                    let timed_out =
                        time_limit.is_some_and(|t| started.elapsed().as_secs_f64() >= t);
                    let names: Vec<&str> =
                        stopped.iter().map(|&c| table.names[c].as_str()).collect();
                    value["partial"] = json!({
                        "reason": if timed_out { "time_limit" } else { "cancelled" },
                        "not_searched": names,
                    });
                }
                value
            };
            let joined = opened.joined.as_ref();
            if quick {
                let default = regrex_io::open::default_sample(table.n_rows());
                let sample = size(args, "sample", default, 100_000_000)?;
                let q = regrex_core::scan_quick(table, &config, sample, |d, confirmed| {
                    if confirmed {
                        call.step(
                            None,
                            &format!("{} = {}", table.names[d.target], d.formula_text),
                        );
                    }
                });
                let value = if agent {
                    to_value(
                        &regrex_io::agent::AgentReport::new_stopped(
                            &path,
                            loaded,
                            &q.derived,
                            &[],
                            &[],
                            &q.stopped,
                        )
                        .with_join(joined)
                        .with_quick(table, &q)
                        .with_tolerance(tolerance),
                    )
                } else {
                    to_value(
                        &ScanReport::new_stopped(&path, loaded, &q.derived, &q.stopped)
                            .with_quick(table, &q)
                            .with_join(joined)
                            .with_tolerance(tolerance),
                    )
                }?;
                return Ok(partial(&q.stopped, with_export(&q.derived, value)));
            }
            let total = if columns.is_empty() {
                table.columns.len()
            } else {
                columns.len()
            };
            let on_event = |event: ScanEvent| {
                if let ScanEvent::Done { target, found, .. } = event {
                    let name = &table.names[target];
                    let message = if found {
                        format!("{name}: formula found")
                    } else {
                        format!("{name}: no formula")
                    };
                    call.step(Some(total), &message);
                }
            };
            let reached = std::sync::Mutex::new(None);
            let found = if progressive {
                regrex_core::scan_in_stages(table, &config, &|_| {}, &|u| match u {
                    regrex_core::StageUpdate::Column {
                        depth,
                        found: Some(d),
                        improved: true,
                        ..
                    } => call.step(
                        None,
                        &format!("{depth}: {} = {}", table.names[d.target], d.formula_text),
                    ),
                    regrex_core::StageUpdate::Finished { depth, result }
                        if result.stopped.is_empty() =>
                    {
                        *reached.lock().unwrap() = Some(depth);
                    }
                    _ => {}
                })
            } else {
                scan_columns(loaded, &columns, &config, &on_event)?
            };
            let value = if agent {
                to_value(
                    &regrex_io::agent::AgentReport::new_stopped(
                        &path,
                        loaded,
                        &found.derived,
                        &found.near_misses,
                        &columns,
                        &found.stopped,
                    )
                    .with_join(joined)
                    .with_tolerance(tolerance),
                )
            } else {
                let mut report =
                    ScanReport::new_stopped(&path, loaded, &found.derived, &found.stopped)
                        .with_near_misses(table, &found.near_misses)
                        .with_join(joined)
                        .with_tolerance(tolerance);
                if !columns.is_empty() {
                    report = report.with_requested(table, &columns);
                }
                to_value(&report)
            }?;
            let mut value = partial(&found.stopped, with_export(&found.derived, value));
            if progressive && value.get("partial").is_some() {
                value["partial"]["depth_reached"] =
                    json!(reached.into_inner().unwrap().map(|d| d.as_str()));
            }
            Ok(value)
        }
        "describe_table" => {
            let (path, opened) = load_with(args, access, regrex_io::open::open_any)?;
            to_value(&regrex_io::describe::Description::new(
                &path,
                &opened.loaded,
                opened.joined.as_ref(),
            ))
        }
        "fit_formula" => {
            let time_limit = number(args, "time_limit_s")?;
            let stop = match time_limit {
                Some(t) if t > 0.0 && t.is_finite() => call
                    .stop
                    .clone()
                    .with_time_limit(std::time::Duration::from_secs_f64(t)),
                Some(t) => return Err(format!("time_limit_s must be above 0, got {t}").into()),
                None => call.stop.clone(),
            };
            let (_, opened) = load(args, access)?;
            let loaded = opened.loaded;
            let started = std::time::Instant::now();
            let report = fit_column(
                &loaded,
                &string(args, "target")?,
                &strings(args, "inputs")?,
                size(args, "max_size", 7, 9)?,
                size(args, "results", 10, 50)?,
                &stop,
                true,
            )?;
            let timed_out = time_limit.is_some_and(|t| started.elapsed().as_secs_f64() >= t);
            if stop.is_stopped() && !timed_out {
                // Cancelled: what was found so far would look finished.
                return Err("cancelled".to_string().into());
            }
            let mut value = to_value(&report)?;
            if stop.is_stopped() {
                value["partial"] = json!({ "reason": "time_limit" });
            }
            Ok(value)
        }
        "fit_values" => fit_values(args, call),
        "check_formula" => {
            let export = optional_string(args, "export")?
                .map(|t| regrex_io::export::Target::parse(&t))
                .transpose()?;
            let (path, opened) = load(args, access)?;
            let loaded = &opened.loaded;
            let table = &loaded.table;
            let table_name = match optional_string(args, "sheet")? {
                Some(sheet) => sheet,
                None => PathBuf::from(&path)
                    .file_stem()
                    .map_or("data".to_string(), |s| s.to_string_lossy().into_owned()),
            };
            let target = optional_string(args, "target")?;
            let formula = string(args, "formula")?;
            if regrex_io::rule_check::is_rule(&formula) {
                // `late = yes when delivered > due, else no` (#610).
                let rule = regrex_io::rule_check::check_rule(table, target.as_deref(), &formula)?;
                let mut value = to_value(&rule)?;
                if let Some(t) = export {
                    let code = regrex_io::export::export_rules(loaded, table, &[rule], t);
                    value["export"] = regrex_io::export::checked_to_json(&code, t, &table_name);
                }
                return Ok(value);
            }
            let mut own = regrex_io::own_formula::parse_own_formula(
                &table.names,
                target.as_deref(),
                &formula,
            )?;
            regrex_io::own_formula::warn_about_percent(loaded, &mut own);
            let tolerance = number(args, "tolerance")?;
            let config =
                crate::scan_config(regrex_core::Depth::Normal, 0.9, None, tolerance, None)?;
            let (found, mut value) =
                regrex_io::own_formula::check_own_formula(table, &own, &config)?;
            // Thousands of row numbers tell an agent nothing the counts and
            // `off_by` do not (#665).
            if let Some(rows) = value["exception_rows"].as_array_mut() {
                if rows.len() > MAX_EXCEPTION_ROWS {
                    let all = rows.len();
                    rows.truncate(MAX_EXCEPTION_ROWS);
                    value["exception_rows_shown"] =
                        json!(format!("the first {MAX_EXCEPTION_ROWS} of {all}"));
                }
            }
            if let Some(t) = export {
                let code = regrex_io::export::export_on(loaded, table, &[found], t);
                value["export"] = regrex_io::export::checked_to_json(&code, t, &table_name);
            }
            Ok(value)
        }
        "check_report" => {
            let (report_value, report_path) = report_args(args)?;
            let (path, opened) = load(args, access)?;
            let report =
                match (&report_value, report_path.as_deref()) {
                    (Some(report), _) => {
                        regrex_io::recheck::recheck(&path, &opened.loaded, report, "report")?
                    }
                    (_, Some(saved)) => {
                        let saved = access.check(Path::new(saved))?;
                        crate::check_report(&path, &opened.loaded, &saved)?
                    }
                    _ => return Err(
                        "give the saved report as report (the JSON, or its path) or report_path"
                            .to_string()
                            .into(),
                    ),
                };
            to_value(&report)
        }
        "fill_table" => {
            let overwrite = optional_bool(args, "overwrite")?.unwrap_or(false);
            let min_confidence = match optional_string(args, "min_confidence")? {
                None => regrex_core::confidence::Confidence::Likely,
                Some(level) => crate::parse_confidence(&level)?,
            };
            let max_changes = size(args, "max_changes", 500, 1_000_000)?;
            let (report_value, report_path) = report_args(args)?;
            let report = report_value.as_ref();
            if args.get("with").is_some_and(|w| !w.is_null()) {
                return Err("fill works on one file: with is not supported"
                    .to_string()
                    .into());
            }
            let (_, opened) = load(args, access)?;
            let loaded = &opened.loaded;
            let formulas: Vec<String> = match args.get("formulas") {
                None | Some(Value::Null) => Vec::new(),
                // One formula: its commas are its own (`, else no`).
                Some(Value::String(one)) => vec![one.clone()],
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned))
                    .collect::<Option<_>>()
                    .ok_or_else(|| "formulas must be a list of strings".to_string())?,
                Some(_) => return Err("formulas must be a list of strings".to_string().into()),
            };
            if !formulas.is_empty() && (report.is_some() || report_path.is_some()) {
                return Err("give formulas or a report, not both".to_string().into());
            }
            let saved: Option<Value> = match (report, report_path) {
                _ if !formulas.is_empty() => Some(regrex_io::fill::report_of(loaded, &formulas)?),
                (Some(saved), _) => Some(saved.clone()),
                (None, Some(saved)) => {
                    let saved = access.check(Path::new(&saved))?;
                    let text = std::fs::read_to_string(&saved)
                        .map_err(|e| format!("cannot read {}: {e}", saved.display()))?;
                    Some(
                        serde_json::from_str(&text)
                            .map_err(|e| format!("{} is not JSON: {e}", saved.display()))?,
                    )
                }
                (None, None) => None,
            };
            let derived = match &saved {
                Some(saved) => regrex_io::recheck::saved_derived(loaded, saved)?,
                None => {
                    let mut config = regrex_core::ScanConfig::default();
                    config.search.stop = call.stop.clone();
                    let found = scan_columns(loaded, &[], &config, &|_| {})?;
                    if call.stop.is_stopped() {
                        return Err("cancelled".to_string().into());
                    }
                    found.derived
                }
            };
            let options = regrex_io::fill::FillOptions {
                flag: false,
                overwrite,
                min_confidence,
            };
            let rules = regrex_io::fill::rules_to_fill(loaded, saved.as_ref(), min_confidence);
            let filled = regrex_io::fill::fill_with_rules(loaded, &derived, &rules, options);
            Ok(filled.to_json_value(loaded, max_changes))
        }
        "check_units" => check_units(args),
        _ => Err(ToolError::Unknown),
    }
}

/// The saved report of `check_report` and `fill_table`: `report` as an
/// object, or as text holding the JSON or the path of a saved report (what
/// `regrex check --report` takes), and `report_path`.
fn report_args(args: &Value) -> Result<(Option<Value>, Option<String>), ToolError> {
    let mut report_path = optional_string(args, "report_path")?;
    let report = match args.get("report") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(v) if v.is_object() => Some(v),
            _ if report_path.is_none() => {
                report_path = Some(text.clone());
                None
            }
            _ => return Err(both_reports()),
        },
        Some(v) if v.is_object() => Some(v.clone()),
        Some(_) => {
            return Err(
                "\"report\" must be an object (the JSON a scan_dataset call returned) or the path of a saved report"
                    .to_string()
                    .into(),
            )
        }
    };
    if report.is_some() && report_path.is_some() {
        return Err(both_reports());
    }
    Ok((report, report_path))
}

fn both_reports() -> ToolError {
    "give the saved report once: as report or as report_path"
        .to_string()
        .into()
}

fn fit_values(args: &Value, call: &Call) -> Result<Value, ToolError> {
    let inputs = args
        .get("inputs")
        .and_then(Value::as_object)
        .ok_or_else(|| "\"inputs\" must be an object of name to values".to_string())?;
    let names: Vec<String> = inputs.keys().cloned().collect();
    let columns = inputs
        .iter()
        .map(|(name, values)| {
            numbers(values).ok_or_else(|| format!("input {name:?} must be a list of numbers"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // The target may be named as the inputs are: {"cost": [...]} (#666).
    let (target_name, target) = match args.get("target") {
        Some(Value::Object(one)) if one.len() == 1 => {
            let (name, values) = one.iter().next().expect("one entry");
            (name.as_str(), numbers(values))
        }
        other => ("y", other.and_then(numbers)),
    };
    let target = target.ok_or_else(|| {
        "\"target\" must be a list of numbers, or an object of its name to them".to_string()
    })?;
    if columns.iter().any(|c| c.len() != target.len()) {
        return Err("every input needs as many values as the target"
            .to_string()
            .into());
    }
    let mut config = SearchConfig::default();
    config.max_size = size(args, "max_size", 7, 9)?;
    config.max_results = size(args, "results", 10, 50)?;
    config.local_search = true;
    if let Some(target_unit) = optional_string(args, "target_unit")? {
        let units = unit_map(args)?;
        let dims = names
            .iter()
            .map(|n| units.iter().find(|(k, _)| k == n).map(|(_, d)| *d))
            .collect::<Option<Vec<Dim>>>()
            .ok_or_else(|| "with target_unit, every input needs a unit".to_string())?;
        config.input_dims = Some(dims);
        config.target_dim = Some(parse_unit(&target_unit).map_err(|e| e.to_string())?.dim);
    }
    config.relative = regrex_core::spans_orders_of_magnitude(&target);
    // Cancellation reaches this search too: without the stop switch, a
    // cancelled fit_values kept the single worker busy and every call
    // queued behind it waited for a result nobody wanted any more.
    config.stop = call.stop.clone();
    let mut found = search(&columns, &target, &config).map_err(|e| e.to_string())?;
    regrex_io::fit::tidy_candidates(&mut found, &columns, &target);
    if call.stop.is_stopped() {
        return Err("cancelled".to_string().into());
    }
    let mut report = FitReport::new(target_name, &names, target.len(), &found)
        .ranked_within_1pct(config.relative);
    report.rule = regrex_io::fit::rule_for_values(&names, &columns, &target, target_name);
    to_value(&report)
}

fn check_units(args: &Value) -> Result<Value, ToolError> {
    let units = unit_map(args)?;
    let names: Vec<&str> = units.iter().map(|(n, _)| n.as_str()).collect();
    let dims: Vec<Dim> = units.iter().map(|(_, d)| *d).collect();
    // `v = d / t`: the right side is the formula, and the unit given for
    // `v` is the one expected, unless `expected` says otherwise.
    // `v**2` and `np.sqrt(…)`, as Python writes them (#676).
    let text = regrex_io::own_formula::as_regrex_writes(&string(args, "formula")?);
    let (left, right) = regrex_io::own_formula::split_target(&text);
    let formula = parse_expr(right, &names).map_err(|e| e.to_string())?;
    let dimension = dimension_of(&formula, &dims);
    let texts = unit_texts(args)?;
    let expected_by_name = left.and_then(|l| {
        texts
            .iter()
            .find(|(n, _)| n == l)
            .map(|(_, unit)| unit.clone())
    });
    let mut result = match dimension {
        Dimension::Known(d) => json!({ "consistent": true, "dimension": d.to_string() }),
        Dimension::Any => json!({ "consistent": true, "dimension": null }),
        Dimension::Invalid => json!({
            "consistent": false,
            "dimension": null,
            "message": "the formula adds or compares quantities with different units",
        }),
    };
    if let Some(expected) = optional_string(args, "expected")?.or(expected_by_name) {
        let want = parse_unit(&expected).map_err(|e| e.to_string())?.dim;
        let matches = match dimension {
            Dimension::Known(d) => d == want,
            Dimension::Any => true,
            Dimension::Invalid => false,
        };
        result["expected"] = json!(want.to_string());
        result["matches_expected"] = json!(matches);
        // Same dimension, another size: `d = v * t` with d in km, v in
        // km/h and t in min gives sixtieths of a km.
        let factors: Vec<f64> = units_of(args)?.iter().map(|(_, u)| u.factor).collect();
        let want = parse_unit(&expected).map_err(|e| e.to_string())?.factor;
        let scale = scale_of(&formula, &factors);
        if matches && scale.is_none() && formula.num_params() == 0 {
            result["message"] = json!(
                "the dimension is right, but the formula adds columns (or takes a function of them) whose units differ by a factor, such as km and m: convert them to one unit first"
            );
        }
        if let (true, Some(f)) = (matches, scale) {
            let ratio = f / want;
            // `speed * time / 60` with speed in km/h and time in min: the
            // 1/60 is the conversion the units need, so the result is in km.
            let converts = constant_factor(&formula)
                .is_some_and(|k| (ratio - 1.0).abs() > 1e-9 && (k / ratio - 1.0).abs() < 1e-6);
            if converts {
                let k = constant_factor(&formula).expect("checked");
                let written = if k.abs() < 1.0 {
                    format!("/ {}", regrex_core::expr::format_number(1.0 / k))
                } else {
                    format!("* {}", regrex_core::expr::format_number(k))
                };
                result["message"] = json!(format!(
                    "the dimension is right, and the formula's constant ({written}) is the conversion these units need: its result is in {expected}"
                ));
            } else if (ratio - 1.0).abs() > 1e-9 {
                // 60 km/h for 30 min: v * t = 1800, and 1800 * (1/60) = 30 km.
                let (r, inverse) = (
                    regrex_core::expr::format_number(ratio),
                    regrex_core::expr::format_number(1.0 / ratio),
                );
                let how = if ratio < 1.0 {
                    format!("multiply it by {r} (divide by {inverse})")
                } else {
                    format!("multiply it by {r}")
                };
                result["scale"] = json!(ratio);
                result["message"] = json!(format!(
                    "the dimension is right, but with these units each 1 of the formula's result is {r} {expected}: {how} to get {expected}"
                ));
            }
        }
    }
    Ok(result)
}

fn load(args: &Value, access: &Access) -> Result<(String, regrex_io::Opened), ToolError> {
    load_with(args, access, regrex_io::open)
}

/// Opens with `open`: [`regrex_io::open()`], or [`regrex_io::open::open_any`]
/// to describe a table that may have no numbers.
fn load_with(
    args: &Value,
    access: &Access,
    open: regrex_io::open::OpenFn,
) -> Result<(String, regrex_io::Opened), ToolError> {
    let path = PathBuf::from(string(args, "path")?);
    let sheet = optional_string(args, "sheet")?;
    let with = optional_string(args, "with")?;
    let resolved = access.check(&path)?;
    // Open the resolved path of the second file too, as for the first:
    // checking one path and opening another leaves a window in which a
    // symbolic link can be swapped for one that leads outside.
    let with = match with {
        Some(other) => Some(access.check(&PathBuf::from(other))?),
        None => None,
    };
    regrex_io::open::check_sheet(&path, sheet.as_deref())?;
    let opened = open(
        &resolved,
        sheet.as_deref(),
        with.as_deref(),
        &strings(args, "ignore")?,
    )?;
    Ok((path.display().to_string(), opened))
}

fn to_value(report: &impl serde::Serialize) -> Result<Value, ToolError> {
    serde_json::to_value(report).map_err(|e| ToolError::Failed(e.to_string()))
}

fn string(args: &Value, key: &str) -> Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ToolError::Failed(format!("missing string argument {key:?}")))
}

/// An optional string argument. A value of the wrong type is an error, not
/// an absent argument: silently ignoring `{"sheet": 123}` would scan the
/// default sheet and return results for a table the caller did not ask
/// about, with nothing in the answer saying so.
fn optional_string(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| ToolError::Failed(format!("{key:?} must be a string"))),
    }
}

/// An optional boolean argument, strict about its type like
/// [`optional_string`].
fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| ToolError::Failed(format!("{key:?} must be a boolean"))),
    }
}

fn strings(args: &Value, key: &str) -> Result<Vec<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        // One name for a list of one, or names separated by commas
        // (`"price, qty"`), as a model may write them.
        Some(Value::String(one)) => Ok(one
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| ToolError::Failed(format!("{key:?} must be a list of strings"))),
        Some(_) => Err(ToolError::Failed(format!(
            "{key:?} must be a list of strings"
        ))),
    }
}

fn number(args: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        // A number written as text (`"10"`), as a model may write it.
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| ToolError::Failed(format!("{key:?} must be a number"))),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| ToolError::Failed(format!("{key:?} must be a number"))),
    }
}

/// An integer argument between 1 and `max`, or `default` when absent.
fn size(args: &Value, key: &str, default: usize, max: usize) -> Result<usize, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .map(|n| n as usize)
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| {
                ToolError::Failed(format!("{key:?} must be an integer from 1 to {max}"))
            }),
    }
}

fn optional_size(args: &Value, key: &str, max: usize) -> Result<Option<usize>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        _ => size(args, key, 1, max).map(Some),
    }
}

fn numbers(value: &Value) -> Option<Vec<f64>> {
    value.as_array()?.iter().map(Value::as_f64).collect()
}

fn unit_map(args: &Value) -> Result<Vec<(String, Dim)>, ToolError> {
    Ok(units_of(args)?
        .into_iter()
        .map(|(name, unit)| (name, unit.dim))
        .collect())
}

/// The `units` argument: an object of column name to unit, or the same as
/// text, `"p: kg*m/s, m: kg, v: km/h"`.
fn units_of(args: &Value) -> Result<Vec<(String, regrex_core::units::Unit)>, ToolError> {
    unit_texts(args)?
        .into_iter()
        .map(|(name, text)| {
            let unit = parse_unit(&text).map_err(|e| ToolError::Failed(format!("{name}: {e}")))?;
            Ok((name, unit))
        })
        .collect()
}

/// The `units` argument as written: column name and unit text.
fn unit_texts(args: &Value) -> Result<Vec<(String, String)>, ToolError> {
    Ok(match args.get("units") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) => text
            .split([',', ';'])
            .filter(|p| !p.trim().is_empty())
            .map(|p| {
                let (name, unit) = p.split_once([':', '=']).ok_or_else(|| {
                    ToolError::Failed(format!(
                        "\"units\" must be an object, or text such as \"m: kg, v: m/s\"; {p:?} has no ':'"
                    ))
                })?;
                Ok((name.trim().to_string(), unit.trim().to_string()))
            })
            .collect::<Result<_, ToolError>>()?,
        Some(Value::Object(map)) => map
            .iter()
            .map(|(name, unit)| {
                unit.as_str()
                    .map(|u| (name.clone(), u.to_string()))
                    .ok_or_else(|| ToolError::Failed(format!("unit of {name:?} must be a string")))
            })
            .collect::<Result<_, ToolError>>()?,
        Some(_) => {
            return Err(ToolError::Failed(
                "\"units\" must be an object, or text such as \"m: kg, v: m/s\"".to_string(),
            ))
        }
    })
}

/// How many SI units one unit of the result is when every column is in its
/// unit (`v * t` with km/h and min: 1000 / 60 m), or `None` when it cannot
/// be told (a fitted constant) or the formula adds terms whose units
/// differ by a factor (`km + m`).
/// The number a formula that only multiplies, divides and raises to
/// powers multiplies its columns by: `1/60` for `speed * time / 60`.
/// `None` for a sum or a function.
fn constant_factor(e: &Expr) -> Option<f64> {
    match e {
        Expr::Var(_) => Some(1.0),
        Expr::Const(c) => Some(*c),
        Expr::Unary(UnaryOp::Neg, a) => constant_factor(a).map(|k| -k),
        Expr::Unary(UnaryOp::Square, a) => constant_factor(a).map(|k| k * k),
        Expr::Binary(BinaryOp::Mul, a, b) => Some(constant_factor(a)? * constant_factor(b)?),
        Expr::Binary(BinaryOp::Div, a, b) => Some(constant_factor(a)? / constant_factor(b)?),
        Expr::Binary(BinaryOp::Pow, a, b) => match **b {
            Expr::Const(p) => Some(constant_factor(a)?.powf(p)),
            _ => None,
        },
        _ => None,
    }
    .filter(|k| k.is_finite() && *k != 0.0)
}

fn scale_of(e: &Expr, factors: &[f64]) -> Option<f64> {
    match e {
        Expr::Var(i) => factors.get(*i).copied(),
        Expr::Const(_) => Some(1.0),
        Expr::Param(_) => None,
        Expr::Unary(op, a) => {
            let f = scale_of(a, factors)?;
            match op {
                UnaryOp::Neg | UnaryOp::Abs => Some(f),
                UnaryOp::Square => Some(f * f),
                UnaryOp::Sqrt => Some(f.sqrt()),
                _ => ((f - 1.0).abs() < 1e-12).then_some(1.0),
            }
        }
        Expr::Binary(op, a, b) => {
            let (fa, fb) = (scale_of(a, factors)?, scale_of(b, factors)?);
            match op {
                BinaryOp::Mul => Some(fa * fb),
                BinaryOp::Div => Some(fa / fb),
                BinaryOp::Add | BinaryOp::Sub => {
                    ((fa - fb).abs() <= 1e-9 * fa.abs().max(fb.abs())).then_some(fa)
                }
                BinaryOp::Pow => match &**b {
                    Expr::Const(k) => Some(fa.powf(*k)),
                    _ => ((fa - 1.0).abs() < 1e-12).then_some(1.0),
                },
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests write their files in the temporary folder.
    fn temp_access() -> Access {
        Access::new(&[std::env::temp_dir()], u64::MAX).unwrap()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        handle_line(&line.to_string(), &temp_access()).expect("a response")
    }

    fn call(name: &str, arguments: Value) -> Value {
        request(
            1,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )["result"]
            .clone()
    }

    #[test]
    fn initialize_negotiates_the_version() {
        let r = request(
            1,
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "0" } }),
        );
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "regrex");
        let r = request(2, "initialize", json!({ "protocolVersion": "1999-01-01" }));
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_response() {
        assert!(handle_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &temp_access()
        )
        .is_none());
    }

    #[test]
    fn protocol_errors() {
        assert_eq!(
            handle_line("{not json", &temp_access()).unwrap()["error"]["code"],
            -32700
        );
        assert_eq!(
            request(1, "resources/list", json!({}))["error"]["code"],
            -32601
        );
        let r = request(1, "tools/call", json!({ "name": "nope", "arguments": {} }));
        assert_eq!(r["error"]["code"], -32602);
        let message = r["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("the tools are ") && message.contains("scan_dataset"),
            "{message}"
        );
    }

    #[test]
    fn lists_tools_with_schemas() {
        let tools = request(1, "tools/list", json!({}))["result"]["tools"].clone();
        let names: Vec<&str> = tools
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "scan_dataset",
                "describe_table",
                "fit_formula",
                "fit_values",
                "check_formula",
                "check_report",
                "fill_table",
                "check_units"
            ]
        );
        for tool in tools.as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object");
        }
    }

    #[test]
    fn fit_values_finds_a_formula() {
        let r = call(
            "fit_values",
            json!({
                "inputs": { "t": [0.5, 1.0, 1.5, 2.0, 2.5, 3.0] },
                "target": [1.22625, 4.905, 11.03625, 19.62, 30.65625, 44.145],
                "units": { "t": "s" },
                "target_unit": "m",
                "max_size": 5,
            }),
        );
        assert_eq!(
            r["structuredContent"]["candidates"][0]["formula"],
            "4.905 * t^2"
        );
        // The target named as the inputs are (#666).
        let r = call(
            "fit_values",
            json!({
                "inputs": { "weight": [1, 2, 3, 5, 10] },
                "target": { "cost": [5.5, 7, 8.5, 11.5, 19] },
            }),
        );
        let out = &r["structuredContent"];
        assert_eq!(out["target"], "cost", "{r}");
        assert_eq!(out["candidates"][0]["formula"], "1.5 * weight + 4", "{r}");
    }

    #[test]
    fn fit_values_writes_round_constants() {
        // bmi rounded to 0.1 fits 10001 * w / h^2; written as 10000 (#509).
        let r = call(
            "fit_values",
            json!({
                "inputs": {
                    "w": [50, 60, 70, 80, 90, 55, 65],
                    "h": [160, 170, 175, 180, 190, 150, 200],
                },
                "target": [19.5, 20.8, 22.9, 24.7, 24.9, 24.4, 16.3],
            }),
        );
        let best = &r["structuredContent"]["candidates"][0];
        assert_eq!(best["formula"], "10000 * w / h^2");
        assert!(best["max_abs_error"].as_f64().unwrap() <= 0.0500001);
    }

    #[test]
    fn tool_errors_are_results() {
        let r = call(
            "fit_values",
            json!({ "inputs": { "x": [1, 2] }, "target": [1] }),
        );
        assert_eq!(r["isError"], true);
        let r = call("scan_dataset", json!({ "path": "does-not-exist.csv" }));
        assert_eq!(r["isError"], true);
    }

    #[test]
    fn tolerance_finds_laws_of_measured_data() {
        // A falling time measured to 1 %: never exact within rounding.
        let mut csv = String::from("h,t\n");
        for i in 1..=60 {
            let h = f64::from(i) * 0.5;
            let noise = 1.0 + 0.008 * if i % 2 == 0 { 1.0 } else { -1.0 } * f64::from(i % 5) / 4.0;
            csv.push_str(&format!("{h},{:.4}\n", (2.0 * h / 9.81).sqrt() * noise));
        }
        let dir = std::env::temp_dir().join(format!("regrex-mcp-tol-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fall.csv");
        std::fs::write(&path, csv).unwrap();
        let path = path.to_str().unwrap();

        let exact = call("scan_dataset", json!({ "path": path, "columns": ["t"] }));
        assert_eq!(exact["structuredContent"]["derived"], json!([]));
        assert!(exact["structuredContent"].get("tolerance").is_none());

        let r = call(
            "scan_dataset",
            json!({ "path": path, "columns": ["t"], "tolerance": 0.02 }),
        );
        let report = &r["structuredContent"];
        assert_eq!(report["tolerance"], 0.02);
        assert_eq!(report["derived"][0]["column"], "t", "{report}");
        assert_eq!(report["derived"][0]["matched_rows"], 60, "{report}");

        let r = call(
            "scan_dataset",
            json!({ "path": path, "tolerance": 0.02, "format": "agent" }),
        );
        assert_eq!(r["structuredContent"]["tolerance"], 0.02);

        let r = call("scan_dataset", json!({ "path": path, "tolerance": 0.9 }));
        assert_eq!(r["isError"], true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn max_formulas_finds_a_third_rate() {
        let rates = [0.21, 0.1, 0.04];
        let mut csv = String::from("net,vat\n");
        for i in 0..90 {
            let net = 20.0 + ((i * 37) % 101) as f64 + ((i * 13) % 7) as f64 / 5.0;
            let vat = (net * rates[(i * 7) % 3] * 100.0).round() / 100.0;
            csv.push_str(&format!("{net:.2},{vat:.2}\n"));
        }
        let dir = std::env::temp_dir().join(format!("regrex-mcp-rates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rates.csv");
        std::fs::write(&path, csv).unwrap();
        let path = path.to_str().unwrap();

        let two = call("scan_dataset", json!({ "path": path, "columns": ["vat"] }));
        assert_eq!(two["structuredContent"]["derived"], json!([]));

        let r = call(
            "scan_dataset",
            json!({ "path": path, "columns": ["vat"], "max_formulas": 3 }),
        );
        let vat = &r["structuredContent"]["derived"][0];
        assert_eq!(vat["column"], "vat", "{r}");
        assert_eq!(
            vat["more_formulas"].as_array().map(Vec::len),
            Some(1),
            "{vat}"
        );

        let r = call(
            "scan_dataset",
            json!({ "path": path, "max_formulas": 3, "format": "agent" }),
        );
        let found = &r["structuredContent"]["found"][0];
        assert_eq!(found["more"][0]["rows"], 30, "{found}");
        assert_eq!(found["wrong_count"], 0, "{found}");

        // The deep search looks for a third formula where two leave rows.
        let r = call(
            "scan_dataset",
            json!({ "path": path, "columns": ["vat"], "depth": "deep" }),
        );
        let vat = &r["structuredContent"]["derived"][0];
        assert_eq!(
            vat["more_formulas"].as_array().map(Vec::len),
            Some(1),
            "{r}"
        );

        let r = call("scan_dataset", json!({ "path": path, "max_formulas": 6 }));
        assert_eq!(r["isError"], true);
        let r = call("scan_dataset", json!({ "path": path, "depth": "deepest" }));
        assert_eq!(r["isError"], true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_report_finds_a_changed_rate() {
        let dir = std::env::temp_dir().join(format!("regrex-mcp-recheck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.csv");
        let new = dir.join("new.csv");
        let mut a = String::from("net,vat\n");
        let mut b = a.clone();
        for i in 1..=40 {
            let net = f64::from(i) * 3.5;
            a.push_str(&format!("{net},{:.2}\n", 0.21 * net));
            let rate = if i <= 10 { 0.23 } else { 0.21 };
            b.push_str(&format!("{net},{:.2}\n", rate * net));
        }
        std::fs::write(&old, a).unwrap();
        std::fs::write(&new, b).unwrap();
        let saved = call("scan_dataset", json!({ "path": old.to_str().unwrap() }));
        let saved = saved["structuredContent"].clone();
        assert_eq!(saved["derived"][0]["formula"], "0.21 * net", "{saved}");

        let r = call(
            "check_report",
            json!({ "path": new.to_str().unwrap(), "report": saved }),
        );
        let check = &r["structuredContent"]["checks"][0];
        assert_eq!(check["status"], "worse", "{check}");
        assert_eq!(check["match_ratio"], 0.75);
        assert_eq!(
            check["result"]["exceptions"][0]["diagnosis"]["kind"],
            "wrong_constant"
        );

        let r = call(
            "check_report",
            json!({ "path": old.to_str().unwrap(), "report": saved }),
        );
        assert_eq!(r["structuredContent"]["checks"][0]["status"], "holds");
        let r = call("check_report", json!({ "path": old.to_str().unwrap() }));
        assert_eq!(r["isError"], true);
        // The report as text: its JSON, or the path of a saved one.
        let file = dir.join("report.json");
        std::fs::write(&file, saved.to_string()).unwrap();
        for report in [saved.to_string(), file.to_str().unwrap().to_string()] {
            let r = call(
                "check_report",
                json!({ "path": new.to_str().unwrap(), "report": report }),
            );
            assert_eq!(
                r["structuredContent"]["checks"][0]["status"], "worse",
                "{r}"
            );
            let r = call(
                "fill_table",
                json!({ "path": old.to_str().unwrap(), "report": report }),
            );
            assert_eq!(r["structuredContent"]["changes_total"], 0, "{r}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_units_sees_the_constant_that_converts() {
        // `speed * time / 60` as regrex finds it for km/h and min (#530).
        let r = call(
            "check_units",
            json!({ "formula": "distance = speed * time / 60", "units": { "speed": "km/h", "time": "min", "distance": "km" } }),
        );
        let out = &r["structuredContent"];
        assert_eq!(out["matches_expected"], true, "{out}");
        assert!(out.get("scale").is_none(), "{out}");
        assert!(
            out["message"]
                .as_str()
                .unwrap()
                .contains("(/ 60) is the conversion"),
            "{out}"
        );
        // Without it, the result is in sixtieths of a km.
        let r = call(
            "check_units",
            json!({ "formula": "distance = speed * time", "units": { "speed": "km/h", "time": "min", "distance": "km" } }),
        );
        assert!(r["structuredContent"]["scale"].as_f64().unwrap() < 0.02);
    }

    #[test]
    fn check_units_of_energy() {
        let r = call(
            "check_units",
            json!({ "formula": "0.5 * m * v**2", "units": { "m": "kg", "v": "m/s" }, "expected": "J" }),
        );
        assert_eq!(r["structuredContent"]["matches_expected"], true);
        let r = call(
            "check_units",
            json!({ "formula": "m + v", "units": { "m": "kg", "v": "m/s" } }),
        );
        assert_eq!(r["structuredContent"]["consistent"], false);
        // With its column, whose unit is the one expected.
        let r = call(
            "check_units",
            json!({ "formula": "E = m * v", "units": { "m": "kg", "v": "m/s", "E": "J" } }),
        );
        assert_eq!(r["structuredContent"]["matches_expected"], false, "{r}");
        // Right dimension, units of another size.
        let r = call(
            "check_units",
            json!({ "formula": "d = v * t", "units": "d: km, v: km/h, t: min" }),
        );
        let out = &r["structuredContent"];
        assert_eq!(out["matches_expected"], true, "{r}");
        assert!(
            (out["scale"].as_f64().unwrap() - 1.0 / 60.0).abs() < 1e-12,
            "{r}"
        );
        assert!(
            out["message"].as_str().unwrap().contains("divide by 60"),
            "{r}"
        );
        let r = call(
            "check_units",
            json!({ "formula": "d = a + b", "units": { "d": "m", "a": "km", "b": "m" } }),
        );
        assert!(
            r["structuredContent"]["message"]
                .as_str()
                .unwrap()
                .contains("km and m"),
            "{r}"
        );
        let r = call(
            "check_units",
            json!({ "formula": "a + b", "units": "a m, b m" }),
        );
        assert_eq!(r["isError"], true, "{r}");
    }

    #[test]
    fn a_panicking_tool_is_an_error_result_not_a_dead_server() {
        let r = guard_tool_call(json!(7), || panic!("boom: secret file contents"));
        assert_eq!(r["id"], 7);
        assert_eq!(r["result"]["isError"], true);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("still running"), "{text}");
        assert!(!text.contains("boom"), "panic details stay private: {text}");
        // The next call is answered normally.
        let r = guard_tool_call(json!(8), || success(json!(8), json!({ "ok": true })));
        assert_eq!(r["result"]["ok"], true);
    }

    #[test]
    fn arguments_of_the_wrong_type_are_errors_not_absent() {
        for (name, arguments, expected) in [
            (
                "scan_dataset",
                json!({ "path": "x.csv", "sheet": 123 }),
                "\"sheet\" must be a string",
            ),
            (
                "scan_dataset",
                json!({ "path": "x.csv", "with": 123 }),
                "\"with\" must be a string",
            ),
            (
                "scan_dataset",
                json!({ "path": "x.csv", "quick": "yes" }),
                "\"quick\" must be a boolean",
            ),
            (
                "scan_dataset",
                json!({ "path": "x.csv", "format": 3 }),
                "\"format\" must be a string",
            ),
            (
                "check_units",
                json!({ "formula": "m", "units": [] }),
                "\"units\" must be an object",
            ),
            (
                "check_units",
                json!({ "formula": "m", "units": { "m": "kg" }, "expected": 3 }),
                "\"expected\" must be a string",
            ),
            (
                "fit_values",
                json!({ "inputs": { "x": [1, 2] }, "target": [2, 4], "target_unit": 3 }),
                "\"target_unit\" must be a string",
            ),
            (
                "check_report",
                json!({ "path": "x.csv", "report": [] }),
                "\"report\" must be an object",
            ),
            (
                "check_report",
                json!({ "path": "x.csv", "report_path": 3 }),
                "\"report_path\" must be a string",
            ),
        ] {
            let r = call(name, arguments);
            assert_eq!(r["isError"], true, "{name}: {r}");
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(expected), "{name}: {text}");
        }
    }

    #[test]
    fn path_errors_say_what_to_do() {
        let dir = std::env::temp_dir().join(format!("regrex-mcp-paths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.csv"), "x,y\n1,2\n2,4\n").unwrap();
        std::fs::write(dir.join("notes.md"), "not data").unwrap();
        let text = |r: Value| r["content"][0]["text"].as_str().unwrap().to_string();

        let r = call("describe_table", json!({ "path": dir.to_str().unwrap() }));
        assert_eq!(r["isError"], true);
        let t = text(r);
        assert!(
            t.contains("is a folder; files Regrex can read in it: a.csv"),
            "{t}"
        );
        assert!(!t.contains("notes.md"), "{t}");

        let missing = dir.join("nope.csv");
        let t = text(call(
            "describe_table",
            json!({ "path": missing.to_str().unwrap() }),
        ));
        assert!(t.starts_with("no such file:"), "{t}");
        assert!(t.contains("relative paths are read from"), "{t}");

        let a = dir.join("a.csv");
        let t = text(call(
            "describe_table",
            json!({ "path": a.to_str().unwrap(), "sheet": "Sheet1" }),
        ));
        assert!(t.contains("is a CSV file, which has no sheets"), "{t}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_formula_lists_the_first_rows_that_break_it() {
        // 300 rows off by 1: 100 row numbers and the amount (#665).
        let dir = std::env::temp_dir().join(format!("regrex-mcp-many-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.csv");
        let mut csv = String::from("a,b\n");
        for i in 1..=400 {
            csv.push_str(&format!("{i},{}\n", i + usize::from(i > 100)));
        }
        std::fs::write(&path, csv).unwrap();
        let r = call(
            "check_formula",
            json!({ "path": path.to_str().unwrap(), "formula": "b = a" }),
        );
        let out = &r["structuredContent"];
        assert_eq!(out["exception_rows"].as_array().unwrap().len(), 100, "{r}");
        assert_eq!(out["exception_rows_shown"], "the first 100 of 300", "{r}");
        assert_eq!(out["off_by"][0]["rows"], 300, "{r}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_formula_takes_column_as_the_target() {
        // As the Python `check(df, column, formula)` names it (#690).
        let dir = std::env::temp_dir().join(format!("regrex-mcp-column-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.csv");
        let mut csv = String::from("a,b\n");
        for i in 1..=20 {
            csv.push_str(&format!("{i},{}\n", 2 * i));
        }
        std::fs::write(&path, csv).unwrap();
        let r = call(
            "check_formula",
            json!({ "path": path.to_str().unwrap(), "column": "b", "formula": "2 * a" }),
        );
        assert_eq!(r["structuredContent"]["match_ratio"], 1.0, "{r}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn check_formula_warns_about_misspelled_columns() {
        let dir = std::env::temp_dir().join(format!("regrex-mcp-typo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tips.csv");
        let mut csv = String::from("total_bill,tip\n");
        for i in 1..=20 {
            let bill = f64::from(i) * 10.0;
            csv.push_str(&format!("{bill},{:.2}\n", 0.15 * bill));
        }
        std::fs::write(&path, csv).unwrap();
        let path = path.to_str().unwrap();

        // A misspelled column is fitted as a constant, with a warning.
        let r = call(
            "check_formula",
            json!({ "path": path, "target": "tip", "formula": "0.15 * totalbill" }),
        );
        let out = &r["structuredContent"];
        assert!(out["constants"].get("totalbill").is_some(), "{r}");
        let warning = out["warnings"][0].as_str().unwrap();
        assert!(warning.contains("did you mean total_bill?"), "{warning}");

        // Another case is the column; the target can lead the formula.
        let r = call(
            "check_formula",
            json!({ "path": path, "formula": "Tip = rate * Total_Bill" }),
        );
        let out = &r["structuredContent"];
        assert_eq!(out["column"], "tip", "{r}");
        assert_eq!(out["matched_rows"], 20, "{r}");
        assert_eq!(out["constants"]["rate"], 0.15, "{r}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fill_table_fills_gaps_without_writing() {
        let dir = std::env::temp_dir().join(format!("regrex-mcp-fill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("invoices.csv");
        let mut csv = String::from("net,vat\n");
        for i in 1..=30 {
            let net = f64::from(i) * 10.0;
            if i == 7 {
                csv.push_str(&format!("{net},\n"));
            } else {
                csv.push_str(&format!("{net},{:.2}\n", 0.21 * net));
            }
        }
        std::fs::write(&path, &csv).unwrap();
        let r = call("fill_table", json!({ "path": path.to_str().unwrap() }));
        let out = &r["structuredContent"];
        assert_eq!(out["changes_total"], 1, "{r}");
        assert_eq!(
            out["changes"][0],
            json!({ "row": 7, "column": "vat", "status": "filled", "after": "14.70" })
        );
        // The file is left as it was.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), csv);
        // The formula to fill from may be given (#643); one string is one
        // formula, commas and all.
        let r = call(
            "fill_table",
            json!({ "path": path.to_str().unwrap(), "formulas": "vat = 0.21 * net" }),
        );
        assert_eq!(r["structuredContent"]["changes_total"], 1, "{r}");
        let r = call(
            "fill_table",
            json!({ "path": path.to_str().unwrap(), "formulas": ["vat = 0.5 * net"] }),
        );
        assert_eq!(r["isError"], true, "{r}");
        // check_formula writes the formula checked as code (#645).
        let r = call(
            "check_formula",
            json!({ "path": path.to_str().unwrap(), "formula": "vat = rate * net", "export": "sql" }),
        );
        let code = r["structuredContent"]["export"]["columns"][0]["code"].clone();
        assert_eq!(code, r#"ROUND(0.21 * "net", 2)"#, "{r}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_column_cannot_explain_itself() {
        let dir = std::env::temp_dir().join(format!("regrex-mcp-identity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("invoices.csv");
        let mut csv = String::from("net,vat,total\n");
        for i in 1..=20 {
            let net = f64::from(i) * 10.0;
            csv.push_str(&format!("{net},{:.2},{:.2}\n", 0.21 * net, 1.21 * net));
        }
        std::fs::write(&path, csv).unwrap();
        let path = path.to_str().unwrap();

        for formula in ["total", "total - vat", "2 * total - net"] {
            let r = call(
                "check_formula",
                json!({ "path": path, "target": "total", "formula": formula }),
            );
            assert_eq!(r["isError"], true, "{formula}: {r}");
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("uses total itself"), "{formula}: {text}");
        }
        let r = call(
            "fit_formula",
            json!({ "path": path, "target": "total", "inputs": ["total", "net"] }),
        );
        assert_eq!(r["isError"], true, "{r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("cannot be one of its own inputs"), "{text}");
        // Names separated by commas, as a model may write a list.
        let r = call(
            "fit_formula",
            json!({ "path": path, "target": "total", "inputs": "net, vat" }),
        );
        assert_ne!(r["isError"], true, "{r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(r#""inputs":["net","vat"]"#), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancelled_fit_says_so_instead_of_answering() {
        let stop = Stop::new();
        stop.stop();
        let call = Call::new(stop, &|_, _, _| {});
        let r = fit_values(
            &json!({ "inputs": { "x": [1, 2, 3] }, "target": [2, 4, 6] }),
            &call,
        );
        match r {
            Err(ToolError::Failed(message)) => assert_eq!(message, "cancelled"),
            _ => panic!("expected a cancellation error"),
        }
    }

    #[test]
    fn serve_answers_line_by_line() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            "\n",
            r#"{"jsonrpc":"2.0","id":"b","method":"ping"}"#,
            "\n",
        );
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out, &temp_access()).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["id"], "b");
    }

    fn scan_with(access: &Access, arguments: Value) -> Value {
        let line = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "scan_dataset", "arguments": arguments },
        });
        handle_line(&line.to_string(), access).expect("a response")["result"].clone()
    }

    #[test]
    fn reads_only_inside_the_allowed_folders() {
        let root = std::env::temp_dir().join(format!("regrex-mcp-access-{}", std::process::id()));
        let inside = root.join("allowed");
        let outside = root.join("private");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let mut csv = String::from("net,vat\n");
        for i in 1..=20 {
            let net = f64::from(i) * 2.5;
            csv.push_str(&format!("{net},{:.2}\n", 0.21 * net));
        }
        std::fs::write(inside.join("a.csv"), &csv).unwrap();
        std::fs::write(outside.join("secret.csv"), &csv).unwrap();
        let access = Access::new(std::slice::from_ref(&inside), u64::MAX).unwrap();
        let path = |p: &Path| p.to_str().unwrap().to_string();

        let r = scan_with(&access, json!({ "path": path(&inside.join("a.csv")) }));
        assert_eq!(
            r["structuredContent"]["derived"][0]["formula"], "0.21 * net",
            "{r}"
        );

        let refused = |r: &Value| {
            assert_eq!(r["isError"], true, "{r}");
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("outside the folders"), "{text}");
        };
        // A file outside, directly, through `..`, as the second file, and a
        // file that does not exist outside (refused the same way).
        refused(&scan_with(
            &access,
            json!({ "path": path(&outside.join("secret.csv")) }),
        ));
        refused(&scan_with(
            &access,
            json!({ "path": path(&inside.join("..").join("private").join("secret.csv")) }),
        ));
        refused(&scan_with(
            &access,
            json!({ "path": path(&inside.join("a.csv")), "with": path(&outside.join("secret.csv")) }),
        ));
        refused(&scan_with(
            &access,
            json!({ "path": path(&outside.join("nothing.csv")) }),
        ));

        // A symbolic link inside that leads out.
        #[cfg(unix)]
        {
            let link = inside.join("link.csv");
            std::os::unix::fs::symlink(outside.join("secret.csv"), &link).unwrap();
            refused(&scan_with(&access, json!({ "path": path(&link) })));
        }

        // A file larger than the limit.
        let small = Access::new(std::slice::from_ref(&inside), 100).unwrap();
        let r = scan_with(&small, json!({ "path": path(&inside.join("a.csv")) }));
        assert_eq!(r["isError"], true);
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("--max-file-size"), "{text}");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("2GB").unwrap(), 2_000_000_000);
        assert_eq!(parse_size("500 mb").unwrap(), 500_000_000);
        assert_eq!(parse_size("64k").unwrap(), 64_000);
        assert_eq!(parse_size("1000").unwrap(), 1000);
        assert_eq!(parse_size("1.5G").unwrap(), 1_500_000_000);
        assert!(parse_size("big").is_err());
        assert!(parse_size("3 parsecs").is_err());
    }

    /// A CSV in the temporary folder with `columns` columns of unrelated
    /// numbers, which take a while to search.
    fn noise_file(name: &str, rows: usize, columns: usize) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("regrex-mcp-{name}-{}.csv", std::process::id()));
        let mut csv = (0..columns)
            .map(|c| format!("c{c}"))
            .collect::<Vec<_>>()
            .join(",");
        csv.push('\n');
        for r in 0..rows {
            let row: Vec<String> = (0..columns)
                .map(|c| (((r * 7919 + c * 104_729) * (c + 3)) % 9973).to_string())
                .collect();
            csv.push_str(&row.join(","));
            csv.push('\n');
        }
        std::fs::write(&path, csv).unwrap();
        path
    }

    fn served(lines: &[Value]) -> Vec<Value> {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out = Vec::new();
        serve(input.as_bytes(), &mut out, &temp_access()).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn scans_send_progress() {
        let path = noise_file("progress", 30, 4);
        let out = served(&[json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": "scan_dataset",
                "arguments": { "path": path.to_str().unwrap(), "max_size": 3 },
                "_meta": { "progressToken": "p1" },
            },
        })]);
        let progress: Vec<&Value> = out
            .iter()
            .filter(|m| m["method"] == "notifications/progress")
            .collect();
        assert_eq!(progress.len(), 4, "{out:?}");
        for (i, p) in progress.iter().enumerate() {
            assert_eq!(p["params"]["progressToken"], "p1");
            assert_eq!(p["params"]["progress"], i + 1);
            assert_eq!(p["params"]["total"], 4);
        }
        let last = out.last().unwrap();
        assert_eq!(last["id"], 7, "the response comes after the progress");
        assert!(last["result"]["structuredContent"].get("partial").is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_cancelled_scan_returns_what_it_found() {
        let path = noise_file("cancel", 300, 40);
        let out = served(&[
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "scan_dataset", "arguments": { "path": path.to_str().unwrap() } },
            }),
            json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": { "requestId": 1, "reason": "the user pressed stop" },
            }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        ]);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.iter().any(|m| m["id"] == 2), "the ping is answered");
        let scan = out.iter().find(|m| m["id"] == 1).unwrap();
        let partial = &scan["result"]["structuredContent"]["partial"];
        assert_eq!(partial["reason"], "cancelled", "{scan}");
        assert!(!partial["not_searched"].as_array().unwrap().is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_progressive_scan_ends_with_the_formulas_of_a_plain_one() {
        let path =
            std::env::temp_dir().join(format!("regrex-mcp-stages-{}.csv", std::process::id()));
        let mut csv = String::from("net,vat,total\n");
        for r in 1..=40 {
            let net = f64::from(r) * 3.7 + f64::from(r % 7);
            let vat = (0.21 * net * 100.0).round() / 100.0;
            csv.push_str(&format!("{net:.2},{vat:.2},{:.2}\n", net + vat));
        }
        std::fs::write(&path, csv).unwrap();
        let path = path.to_str().unwrap();
        let plain = call("scan_dataset", json!({ "path": path }));
        let staged = call(
            "scan_dataset",
            json!({ "path": path, "progressive": true, "depth": "normal" }),
        );
        let formulas = |r: &Value| {
            r["structuredContent"]["derived"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["formula"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(formulas(&staged), formulas(&plain), "{staged}");
        assert!(!formulas(&plain).is_empty(), "{plain}");
        assert!(staged["structuredContent"].get("partial").is_none());
        let r = call(
            "scan_dataset",
            json!({ "path": path, "progressive": true, "quick": true }),
        );
        assert_eq!(r["isError"], true);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn paths_are_read_as_an_assistant_writes_them() {
        assert_eq!(
            as_written(Path::new(" data.csv ")),
            PathBuf::from("data.csv")
        );
        assert_eq!(
            as_written(Path::new("file:///srv/my%20data/a.csv")),
            PathBuf::from("/srv/my data/a.csv")
        );
        assert_eq!(
            as_written(Path::new("file://localhost/srv/a.csv")),
            PathBuf::from("/srv/a.csv")
        );
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(
                as_written(Path::new("~/a.csv")),
                PathBuf::from(home).join("a.csv")
            );
        }
        // Not a home folder: `~x` and a bad escape stay as written.
        assert_eq!(as_written(Path::new("~x/a.csv")), PathBuf::from("~x/a.csv"));
        assert_eq!(percent_decoded("100%"), "100%");
        assert_eq!(percent_decoded("a%zzb"), "a%zzb");
    }

    #[test]
    fn a_time_limit_stops_a_fit_with_what_it_found() {
        let path = noise_file("fit-limit", 50, 3);
        let r = call(
            "fit_formula",
            json!({ "path": path.to_str().unwrap(), "target": "c0", "time_limit_s": 1e-9 }),
        );
        assert_ne!(r["isError"], true, "{r}");
        assert_eq!(
            r["structuredContent"]["partial"]["reason"], "time_limit",
            "{r}"
        );
        let r = call(
            "fit_formula",
            json!({ "path": path.to_str().unwrap(), "target": "c0", "time_limit_s": 0 }),
        );
        assert_eq!(r["isError"], true);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn arguments_written_loosely_are_read() {
        let mut args = json!({ "report": "{\"derived\": []}" });
        unquote_report(&mut args);
        assert_eq!(args["report"], json!({ "derived": [] }));
        let mut args = json!({ "report": "not json" });
        unquote_report(&mut args);
        assert_eq!(args["report"], "not json");
        // One name for a list, and a number written as text, are read too.
        let args = json!({ "columns": "vat", "time_limit_s": "10" });
        assert_eq!(
            strings(&args, "columns").ok(),
            Some(vec!["vat".to_string()])
        );
        assert_eq!(number(&args, "time_limit_s").ok(), Some(Some(10.0)));
        assert!(number(&json!({ "t": "soon" }), "t").is_err());
    }

    #[test]
    fn an_argument_the_tool_does_not_take_is_an_error() {
        let path = noise_file("unknown-arg", 20, 2);
        let r = call(
            "scan_dataset",
            json!({ "path": path.to_str().unwrap(), "colums": ["c0"] }),
        );
        assert_eq!(r["isError"], true, "{r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("did you mean \"columns\""), "{text}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_time_limit_stops_the_scan() {
        let path = noise_file("limit", 50, 6);
        for quick in [false, true] {
            let r = call(
                "scan_dataset",
                json!({ "path": path.to_str().unwrap(), "time_limit_s": 1e-9, "quick": quick, "sample": 10 }),
            );
            let partial = &r["structuredContent"]["partial"];
            assert_eq!(partial["reason"], "time_limit", "{r}");
            assert_eq!(partial["not_searched"].as_array().unwrap().len(), 6);
            // Columns never searched are not reported as searched in vain.
            let not_found = &r["structuredContent"]["not_found"];
            assert!(not_found.as_array().is_none_or(Vec::is_empty), "{r}");
            let r = call(
                "scan_dataset",
                json!({ "path": path.to_str().unwrap(), "time_limit_s": 1e-9, "quick": quick, "sample": 10, "format": "agent" }),
            );
            assert!(
                r["structuredContent"]["unexplained"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "{r}"
            );
        }
        let r = call(
            "scan_dataset",
            json!({ "path": path.to_str().unwrap(), "time_limit_s": 0 }),
        );
        assert_eq!(r["isError"], true);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn scan_writes_the_formulas_as_code_on_request() {
        let path =
            std::env::temp_dir().join(format!("regrex-mcp-export-{}.csv", std::process::id()));
        let mut csv = String::from("net,vat\n");
        for r in 1..=40 {
            let net = f64::from(r) * 3.7;
            csv.push_str(&format!(
                "{net:.2},{:.2}\n",
                (0.21 * net * 100.0).round() / 100.0
            ));
        }
        std::fs::write(&path, csv).unwrap();
        let r = call(
            "scan_dataset",
            json!({ "path": path.to_str().unwrap(), "columns": ["vat"], "export": "sql" }),
        );
        let export = &r["structuredContent"]["export"];
        assert_eq!(export["language"], "sql", "{r}");
        assert!(
            export["code"]
                .as_str()
                .unwrap()
                .contains("AS \"vat_regrex\""),
            "{r}"
        );
        assert_eq!(export["columns"][0]["column"], "vat");
        let r = call(
            "scan_dataset",
            json!({ "path": path.to_str().unwrap(), "export": "cobol" }),
        );
        assert_eq!(r["isError"], true);
        std::fs::remove_file(path).unwrap();
    }
}
