//! # regrex-io
//!
//! Reads CSV files, spreadsheets (`.xlsx`, `.xls`, `.ods`) and JSON
//! (`.json`, `.ndjson`, `.jsonl`) into a
//! [`regrex_core::Table`], working out number formats on the way: decimal
//! points or commas, thousands separators, percentages and currency symbols.
//!
//! Optional cargo features add more formats:
//!
//! - `parquet`: Apache Parquet (`.parquet`);
//! - `arrow`: Arrow IPC files and streams (`.arrow`, `.feather`, `.arrows`,
//!   `.ipc`);
//! - `sqlite`: SQLite databases (`.sqlite`, `.sqlite3`, `.db`), where each
//!   table is offered like a sheet;
//! - `all-formats`: all of them.
//!
//! Files are recognised by their first bytes as well as by their extension.
//!
//! Works on native targets and in WebAssembly ([`load_bytes`] needs no file
//! system; the optional formats are meant for native builds).

#![warn(missing_docs)]

pub mod agent;
mod cells;
#[cfg(any(feature = "parquet", feature = "arrow"))]
mod columnar;
mod dates;
mod hidden;
pub mod join;
pub mod library_search;
pub mod operators;
pub use join::{join, Joined};
pub mod describe;
pub mod export;
pub mod fill;
pub mod fit;
pub mod open;
pub mod own_formula;
pub mod recheck;
pub use open::{open, JoinedJson, Opened};
pub mod text_relations;
pub mod text_rows;
pub use text_relations::{text_relations, TextRelation};
pub use text_rows::{Row, TextRows};
mod json;
pub mod report;
pub mod shown;
#[cfg(feature = "sqlite")]
mod sqlite;

use calamine::{open_workbook_auto_from_rs, Data, Reader, Sheets};
use regrex_core::Table;
use std::fmt;
use std::io::Cursor;

/// A loaded file.
#[derive(Debug, Clone)]
pub struct Loaded {
    /// The numeric columns.
    pub table: Table,
    /// Names of the text columns that were left out: free text, with
    /// about as many different values as rows.
    pub skipped: Vec<String>,
    /// Names of the text columns read as categories (see
    /// [`regrex_core::Table::labels`]): codes, names, types and modes, which
    /// can decide which formula applies but are not computed with.
    pub categories: Vec<String>,
    /// Every column name, numeric or not, in file order.
    pub header: Vec<String>,
    /// Every data row as text, in file order (row 1 is `rows[0]`), for
    /// previews and for showing the rows that break a formula.
    pub rows: TextRows,
    /// Sheet names, for spreadsheets.
    pub sheets: Vec<String>,
    /// Columns that were not plain numbers but were read as numbers, with
    /// how: `(column, "times as minutes")`. Covers `true`/`false`, times,
    /// dates and numbers followed by a unit.
    pub converted: Vec<(String, String)>,
    /// Lines above the header of a CSV file that were left out: a title,
    /// a date, a blank line (see [`header_line`]).
    pub lines_above_header: usize,
    /// Whether the last row was left out because it holds the totals of
    /// the rows above (see [`without_total_row`]).
    pub total_row_left_out: bool,
    /// Rows that repeat the header, as files joined one after the other
    /// have, left out.
    pub header_rows_left_out: usize,
    /// Notes below the data (`Source: ...`, `* provisional`) that were
    /// left out (see [`notes_below`]).
    pub lines_below_data: usize,
    /// Rows, counted from 1 as in the reports, with more cells than the
    /// header has names, the extra ones not empty: most often a comma
    /// inside a value that is not quoted (`$8,169.69`), which moves the
    /// cells after it. The extra cells are left out. At most 100.
    pub rows_with_extra_cells: Vec<usize>,
    /// Where a sheet's cells start, counted from 0: `(1, 1)` when the first
    /// cell with a value is B2, `(0, 0)` for other files. The header is
    /// `lines_above_header` rows below it.
    pub sheet_origin: (usize, usize),
    /// The position in the file of each column of `header`, when empty
    /// columns of the file were left out; empty when none was.
    pub file_columns: Vec<usize>,
    /// Whether the header takes two lines, the first naming groups of
    /// columns (`Sales,,Costs,`) and the second the columns (`Q1,Q2,Q1,Q2`),
    /// joined in the names (`Sales Q1`).
    pub second_header_line: bool,
    /// Columns left out on request (`--ignore`), as they were asked for.
    pub ignored: Vec<String>,
    /// The sheet read in place of the first one, which has fewer than the
    /// two numeric columns a formula needs, when no sheet was asked for.
    pub sheet_read: Option<String>,
    /// The sheet or table read, when the file has two or more.
    pub sheet: Option<String>,
    /// Columns of a workbook that hold formulas but no saved values, as a
    /// file written by a script is: `(column, formula)`, the formula in
    /// column names when it only uses cells of its own row (`Quantitat *
    /// Preu` for `=C4*D4`), else as written (`=SUM(C4:C28)`).
    pub formulas_without_values: Vec<(String, String)>,
}

/// The sheets of `loaded` for a report: all of them when there are two or
/// more, else none (a CSV file, a workbook of one sheet).
pub(crate) fn other_sheets(loaded: &Loaded) -> Vec<String> {
    if loaded.sheets.len() > 1 {
        loaded.sheets.clone()
    } else {
        Vec::new()
    }
}

impl Loaded {
    /// The position in [`Loaded::header`] of the numeric column `name`: its
    /// header is `name`, or `name` with a unit (`net (EUR)` for `net`).
    /// `None` for a column read from inside a text column (`id#num`).
    pub fn header_position(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name).or_else(|| {
            self.header
                .iter()
                .position(|h| one_line(regrex_core::units::split_header(h).0) == name)
        })
    }
}

/// Why a file could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError(pub String);

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LoadError {}

fn err(message: impl Into<String>) -> LoadError {
    LoadError(message.into())
}

/// Whether `bytes` start like an Excel or OpenDocument workbook (a zip
/// archive, or the compound file of an old `.xls`), whatever the file's
/// name says: a workbook saved or renamed as `.csv` is still read.
pub(crate) fn looks_like_workbook(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
}

/// Whether a file name looks like a spreadsheet rather than CSV text.
pub fn is_spreadsheet(file_name: &str) -> bool {
    let ext = file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "xlsx" | "xlsm" | "xls" | "xlsb" | "ods")
}

/// What the parts of `file` are called in messages: `("sheet", "Sheets")`
/// for a workbook, `("table", "Tables")` for a database or a JSON file
/// with several tables.
pub fn part_words(file: &str) -> (&'static str, &'static str) {
    if is_spreadsheet(file) {
        ("sheet", "Sheets")
    } else {
        ("table", "Tables")
    }
}

/// Loads a file from disk. The first row must hold the column names.
pub fn load_path(path: &std::path::Path, sheet: Option<&str>) -> Result<Loaded, LoadError> {
    let (bytes, name) = if path == std::path::Path::new("-") {
        // `-` is standard input, as in `head -n 1000 data.csv | regrex scan -`.
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut bytes)
            .map_err(|e| err(format!("cannot read standard input: {e}")))?;
        let name = stdin_name(&bytes);
        (bytes, name)
    } else {
        let bytes = std::fs::read(path).map_err(|e| {
            err(crate::open::not_a_file(path)
                .unwrap_or_else(|| format!("cannot read {}: {e}", path.display())))
        })?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        (bytes, name)
    };
    let ((header, rows, sheets), shape) = parse_bytes(name, &bytes, sheet)?;
    // The file is read: only its cells are kept from here on.
    drop(bytes);
    finish(header, rows, sheets, shape)
}

/// A file name for data read from standard input, which has none: JSON
/// when it starts with `[` or `{`, else CSV. Binary formats (Parquet,
/// Arrow, SQLite, workbooks, gzip) are told by their first bytes anyway.
fn stdin_name(bytes: &[u8]) -> &'static str {
    match bytes.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(b'[' | b'{') => "stdin.json",
        _ => "stdin.csv",
    }
}

/// Loads a table given as text cells, row by row, as a CSV file with that
/// header would be read: numbers, dates, times, `true`/`false`, categories
/// and units in the header (`time (s)`). For data frames whose columns are
/// not all numbers.
pub fn load_rows(header: Vec<String>, rows: Vec<Vec<String>>) -> Result<Loaded, LoadError> {
    finish(
        header,
        rows.into_iter().collect::<TextRows>(),
        Vec::new(),
        Shape::default(),
    )
}

/// Whether a file name looks like JSON (`.json`) or JSON lines (`.ndjson`,
/// `.jsonl`).
pub fn is_json(file_name: &str) -> bool {
    let ext = file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "json" | "ndjson" | "jsonl" | "geojson")
}

/// File formats read by the optional cargo features.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Columnar {
    Parquet,
    Arrow,
    Sqlite,
}

impl Columnar {
    /// The format of a file, from its first bytes or else its extension.
    fn of(file_name: &str, bytes: &[u8]) -> Option<Columnar> {
        if bytes.starts_with(b"PAR1") {
            return Some(Columnar::Parquet);
        }
        if bytes.starts_with(b"ARROW1") || bytes.starts_with(b"FEA1") {
            return Some(Columnar::Arrow);
        }
        if bytes.starts_with(b"SQLite format 3\0") {
            return Some(Columnar::Sqlite);
        }
        let ext = file_name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "parquet" | "pq" => Some(Columnar::Parquet),
            "arrow" | "feather" | "arrows" | "ipc" => Some(Columnar::Arrow),
            "sqlite" | "sqlite3" | "db" => Some(Columnar::Sqlite),
            _ => None,
        }
    }

    fn read(self, bytes: &[u8], sheet: Option<&str>) -> Result<Parsed, LoadError> {
        let _ = (bytes, sheet);
        match self {
            #[cfg(feature = "parquet")]
            Columnar::Parquet => columnar::parquet(bytes).map(|(h, r)| (h, r, Vec::new())),
            #[cfg(feature = "arrow")]
            Columnar::Arrow => columnar::arrow(bytes).map(|(h, r)| (h, r, Vec::new())),
            #[cfg(feature = "sqlite")]
            Columnar::Sqlite => sqlite::read(bytes, sheet),
            #[allow(unreachable_patterns)]
            other => {
                let (format, feature) = match other {
                    Columnar::Parquet => ("Parquet", "parquet"),
                    Columnar::Arrow => ("Arrow", "arrow"),
                    Columnar::Sqlite => ("SQLite", "sqlite"),
                };
                Err(err(format!(
                    "{format} files are not supported in this build \
                     (regrex-io feature `{feature}`); convert the file to CSV"
                )))
            }
        }
    }
}

/// Loads a file from its bytes; `file_name` is only used to tell CSV from
/// spreadsheets and JSON. The first row of CSV and spreadsheets must hold
/// the column names. For a SQLite database, `sheet` names the table.
pub fn load_bytes(file_name: &str, bytes: &[u8], sheet: Option<&str>) -> Result<Loaded, LoadError> {
    let ((header, rows, sheets), shape) = parse_bytes(file_name, bytes, sheet)?;
    finish(header, rows, sheets, shape)
}

/// The header and rows of a file, as text, and its sheets.
fn parse_bytes(
    file_name: &str,
    bytes: &[u8],
    sheet: Option<&str>,
) -> Result<(Parsed, Shape), LoadError> {
    // A gzipped file (`data.csv.gz`) is read as the file inside.
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut inside = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::MultiGzDecoder::new(bytes), &mut inside)
            .map_err(|e| err(format!("cannot unpack the gzipped file: {e}")))?;
        let name = file_name.strip_suffix(".gz").unwrap_or(file_name);
        return parse_bytes(name, &inside, sheet);
    }
    Ok(if let Some(format) = Columnar::of(file_name, bytes) {
        (format.read(bytes, sheet)?, Shape::default())
    } else if is_spreadsheet(file_name) || looks_like_workbook(bytes) {
        read_spreadsheet(bytes, sheet).map_err(|e| {
            if bytes.starts_with(b"PK") && !is_spreadsheet(file_name) {
                err("the file is a zip archive, not a workbook: unzip it and read the file inside")
            } else {
                e
            }
        })?
    } else if is_json(file_name) {
        let text = decode_text(bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let (header, rows) = json::parse(text)?;
        ((header, rows.into(), Vec::new()), Shape::default())
    } else {
        let text = decode_text(bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let above = header_line(sep_line(text).map_or(text, |(_, rest)| rest));
        let (header, rows) = parse_csv(text)?;
        let shape = Shape {
            above,
            ..Shape::default()
        };
        ((header, rows, Vec::new()), shape)
    })
}

/// The text of a CSV or JSON file: UTF-8, UTF-16 with a byte order mark
/// (Excel's "Unicode text"), or else Windows-1252, the encoding of CSV
/// files saved by Excel on Windows in western Europe, so `descripció` is
/// not read as `descripci�`.
fn decode_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let utf16 = |bytes: &[u8], word: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| word(c)).collect();
        Cow::Owned(String::from_utf16_lossy(&units))
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(bytes.iter().map(|&b| windows_1252(b)).collect()),
    }
}

/// A byte of Windows-1252 as a character: Latin-1, except 0x80 to 0x9F,
/// which hold the euro sign, curly quotes and dashes.
fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

/// What a file holds besides its header and rows.
#[derive(Debug, Default)]
struct Shape {
    /// Lines (or sheet rows) above the header that were left out.
    above: usize,
    /// The formulas of a sheet's columns that have no saved values.
    formulas: Vec<(String, String)>,
    /// Where a sheet's cells start (row, column), from 0.
    origin: (usize, usize),
}

fn finish(
    header: Vec<String>,
    rows: TextRows,
    sheets: Vec<String>,
    shape: Shape,
) -> Result<Loaded, LoadError> {
    if header.is_empty() {
        return Err(err("the file is empty"));
    }
    Ok(Loaded {
        lines_above_header: shape.above,
        formulas_without_values: shape.formulas,
        sheet_origin: shape.origin,
        ..build_table(header, rows, sheets)
    })
}

/// Lines a report exported from a bank, an ERP or an accounting tool puts
/// above its header (`Sales report 2025`, a date, a blank line), which
/// [`parse_csv`] leaves out: the header is the first line with at least
/// two cells that the next two non-blank lines match in number of cells
/// (one line, when only one follows), when every line above it is blank or
/// a single cell. 0 otherwise, so the first line is taken as before.
pub fn header_line(text: &str) -> usize {
    const LOOK: usize = 30;
    let lines: Vec<&str> = csv_lines(text, LOOK + 3)
        .into_iter()
        .map(|(_, l)| l)
        .collect();
    let fields = |line: &str, d: u8| -> usize {
        if line.trim().is_empty() {
            return 0;
        }
        csv::ReaderBuilder::new()
            .delimiter(d)
            .has_headers(false)
            .flexible(true)
            .from_reader(line.as_bytes())
            .records()
            .next()
            .and_then(Result::ok)
            .map_or(0, |r| r.len())
    };
    // Comment lines, as scientific and log files start with: `# units: m, s`.
    let comment = |line: &str| line.trim_start().starts_with('#');
    for (i, line) in lines.iter().enumerate().take(LOOK) {
        if comment(line) {
            continue;
        }
        let d = delimiter_of(line);
        let n = fields(line, d);
        if n < 2 {
            continue;
        }
        // Only lines of one cell (a title, a date), comments or blank ones
        // are left out: a line of several cells is the header, even when
        // the rows below have one more (a trailing separator).
        if lines[..i].iter().any(|l| !comment(l) && fields(l, d) > 1) {
            return 0;
        }
        let next: Vec<usize> = lines[i + 1..]
            .iter()
            .filter(|l| !l.trim().is_empty())
            .take(2)
            .map(|l| fields(l, d))
            .collect();
        if !next.is_empty() && next.iter().all(|&m| m == n) {
            // The last comment is the header when it names as many columns
            // and this line is data: `#d,t,v` above `3,1.5,2`.
            let above = lines[..i].iter().rposition(|l| !l.trim().is_empty());
            if let Some(a) = above.filter(|&a| comment(lines[a])) {
                let names = lines[a].trim_start().trim_start_matches('#');
                let has_number = |l: &str| {
                    l.split(d as char)
                        .any(|c| parse_number_with(c, false).is_some())
                };
                if fields(names, d) == n && has_number(line) && !has_number(names) {
                    return a;
                }
            }
            return i;
        }
    }
    0
}

/// The first `max` lines of CSV text and where each starts, a quoted cell
/// that holds a line break (`"unit\nprice"`) kept in its line.
fn csv_lines(text: &str, max: usize) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, b) in text.bytes().enumerate() {
        if lines.len() >= max {
            return lines;
        }
        match b {
            b'"' => quoted = !quoted,
            b'\n' if !quoted => {
                lines.push((start, text[start..i].trim_end_matches('\r')));
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < text.len() && lines.len() < max {
        lines.push((start, text[start..].trim_end_matches('\r')));
    }
    lines
}

/// `text` with tabs between its cells when its columns are separated by
/// spaces only: no `,`, `;`, tab or `|` on its first lines, and each of
/// them split by spaces into the same number of cells, two or more.
/// `None` for any other text.
fn whitespace_table(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(20)
        .collect();
    if lines.len() < 2 || lines.iter().any(|l| l.contains([',', ';', '\t', '|', '"'])) {
        return None;
    }
    let width = lines[0].split_whitespace().count();
    if width < 2 || lines.iter().any(|l| l.split_whitespace().count() != width) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split_whitespace().collect();
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }
    Some(out)
}

/// Excel's first line naming the delimiter, `sep=;`, and the text after it.
fn sep_line(text: &str) -> Option<(u8, &str)> {
    let end = text.find('\n').unwrap_or(text.len());
    let line = text[..end].trim_end_matches('\r').trim();
    let d = line
        .strip_prefix("sep=")
        .or_else(|| line.strip_prefix("SEP="))?;
    let &[b] = d.as_bytes() else {
        return None;
    };
    Some((b, text.get(end + 1..).unwrap_or("")))
}

/// The delimiter a CSV header line uses: the most frequent of `|`, `;`,
/// tab and `,` (a comma when none is there).
fn delimiter_of(line: &str) -> u8 {
    b"|;\t,"
        .iter()
        .copied()
        .max_by_key(|d| line.bytes().filter(|b| b == d).count())
        .unwrap_or(b',')
}

/// Parses CSV text, guessing the delimiter (`,`, `;`, tab or `|`) from the
/// header line. Returns the header and the rows as text.
pub fn parse_csv(text: &str) -> Result<(Vec<String>, TextRows), LoadError> {
    // `sep=;`, as Excel writes and reads it, names the delimiter.
    let (text, named) = match sep_line(text) {
        Some((d, rest)) => (rest, Some(d)),
        None => (text, None),
    };
    // Tables drawn with box characters (`│ a │ b │`, `║`, psql's unicode
    // style, tabulate's fancy grid): their bars are `|`.
    let boxed;
    let text = if text.contains(['│', '║', '┃']) {
        boxed = text.replace(['│', '║', '┃'], "|");
        boxed.as_str()
    } else {
        text
    };
    // A table pasted from Markdown or a text tool: its rules and borders
    // are no rows, and a border above the header is no title.
    let unruled;
    let text = if text.lines().any(rule_line) {
        unruled = text
            .split_inclusive('\n')
            .filter(|l| !rule_line(l))
            .collect::<String>();
        unruled.as_str()
    } else {
        text
    };
    // Skip a title, a date or blank lines above the header.
    let skip = header_line(text);
    let text = if skip > 0 {
        let start = csv_lines(text, skip + 1)
            .get(skip)
            .map_or(text.len(), |&(i, _)| i);
        &text[start..]
    } else {
        text
    };
    // Columns lined up with spaces (`numpy.savetxt`, `.dat` files): read
    // as separated by tabs.
    let spaced;
    let text = match whitespace_table(text) {
        Some(t) => {
            spaced = t;
            spaced.as_str()
        }
        None => text,
    };
    let first_line = csv_lines(text, 1).first().map_or("", |&(_, l)| l);
    let delimiter = named.unwrap_or_else(|| delimiter_of(first_line));
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let mut header: Vec<String> = reader
        .headers()
        .map_err(|e| err(format!("invalid CSV header: {e}")))?
        .iter()
        .map(str::to_string)
        .collect();
    // A header written as a comment: `#d,t,v`, `#CHROM`.
    if let Some(first) = header.first_mut() {
        let bare = first.trim_start_matches('#').trim();
        if first.starts_with('#') && !bare.is_empty() && skip > 0 {
            *first = bare.to_string();
        }
    }
    // Room for every row at once: the cells hold at most the file's bytes,
    // and most rows have as many cells as the header.
    let lines = text.bytes().filter(|&b| b == b'\n').count() + 1;
    let mut rows = TextRows::with_capacity(lines, lines * header.len(), text.len());
    // A first line of numbers only is a row, not a header (a file saved
    // with no names): the columns are `column1`, `column2`... Years
    // (`2023,2024`) name columns, so they stay names.
    let is_number =
        |s: &str| parse_number_with(s, false).is_some() || parse_number_with(s, true).is_some();
    let is_year =
        |s: &str| s.len() == 4 && s.parse::<u32>().is_ok_and(|y| (1800..=2200).contains(&y));
    if !header.is_empty()
        && header.iter().all(|h| is_number(h.trim()))
        && !header.iter().all(|h| is_year(h.trim()))
    {
        rows.push(header.iter());
        header = (1..=header.len()).map(|i| format!("column{i}")).collect();
    }
    let mut record = csv::StringRecord::new();
    // `="00123"`, as exports write a code so that Excel keeps its zeros: the
    // text in the quotes.
    let formula_text =
        |c: &str| -> bool { c.starts_with("=\"") && c.ends_with('"') && c.len() >= 3 };
    loop {
        match reader.read_record(&mut record) {
            Ok(true) if record.iter().any(formula_text) => rows.push(record.iter().map(|c| {
                if formula_text(c) {
                    &c[2..c.len() - 1]
                } else {
                    c
                }
            })),
            Ok(true) => rows.push(record.iter()),
            Ok(false) => break,
            Err(e) => return Err(err(format!("invalid CSV: {e}"))),
        }
    }
    rows.shrink_to_fit();
    Ok((header, rows))
}

/// Whether `line` only draws a table: the rule under a Markdown header
/// (`|---|--:|`), the borders of a text table (`+-----+-----+`), or a line
/// of `===`.
fn rule_line(line: &str) -> bool {
    let line = line.trim();
    let box_rule = |c: char| ('\u{2500}'..='\u{257F}').contains(&c);
    line.chars().all(|c| "-=:+| \t".contains(c) || box_rule(c))
        && line
            .chars()
            .filter(|&c| c == '-' || c == '=' || box_rule(c))
            .count()
            >= 3
}

type Parsed = (Vec<String>, TextRows, Vec<String>);

/// The sheet's header, rows and sheet names, and the rows above its header
/// that were left out (a title, a date, blank rows: see [`sheet_header_row`]).
fn read_spreadsheet(bytes: &[u8], sheet: Option<&str>) -> Result<(Parsed, Shape), LoadError> {
    let mut workbook: Sheets<_> = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|e| {
            err(format!(
                "cannot open the spreadsheet ({e}). It may be damaged, protected with a password, \
                 or not really a spreadsheet: open it in your spreadsheet program and save it again \
                 as .xlsx or CSV"
            ))
        })?;
    let sheets = workbook.sheet_names().to_vec();
    let name = match sheet {
        Some(s) => pick_sheet(&sheets, s, "sheet", "the workbook")?,
        None => sheets
            .first()
            .cloned()
            .ok_or_else(|| err("the workbook has no sheets"))?,
    };
    let range = workbook
        .worksheet_range(&name)
        .map_err(|e| err(format!("cannot read sheet {name:?}: {e}")))?;
    let mut rows = range
        .rows()
        .map(|r| r.iter().map(cell_text).collect::<Vec<String>>());
    let first: Vec<Vec<String>> = rows.by_ref().take(HEADER_LOOK + 3).collect();
    let above = sheet_header_row(&first);
    let mut rows = first.into_iter().skip(above).chain(rows);
    let header = rows.next().ok_or_else(|| err("the sheet is empty"))?;
    let rows = rows.collect::<TextRows>();
    // Columns with no value, whose formulas tell what they would hold.
    let empty: Vec<usize> = (0..header.len())
        .filter(|&c| !header[c].trim().is_empty())
        .filter(|&c| {
            !rows.is_empty()
                && rows
                    .iter()
                    .all(|r| r.get(c).is_none_or(|v| v.trim().is_empty()))
        })
        .collect();
    let mut formulas = Vec::new();
    let start = range.start().filter(|_| !empty.is_empty());
    let sheet_formulas = start.and_then(|_| workbook.worksheet_formula(&name).ok());
    if let (Some((top, left)), Some(cells)) = (start, sheet_formulas) {
        // The sheet row of the first row of data, counted from 0.
        let row = top + above as u32 + 1;
        for c in empty {
            let at = (row, left + c as u32);
            if let Some(f) = cells.get_value(at).filter(|f| !f.is_empty()) {
                let text =
                    same_row_formula(f, row + 1, left, &header).unwrap_or_else(|| format!("={f}"));
                formulas.push((header[c].trim().to_string(), text));
            }
        }
    }
    let origin = range
        .start()
        .map_or((0, 0), |(top, left)| (top as usize, left as usize));
    let shape = Shape {
        above,
        formulas,
        origin,
    };
    Ok(((header, rows, sheets), shape))
}

/// A sheet formula in column names, when every cell it names is in its own
/// row (`C4*D4*(1-E4)` on row 4 is `Quantitat * Preu * (1 - E)`, as the
/// header names them). `None` when it names a cell of another row or sheet,
/// a range, or a column with no name.
fn same_row_formula(formula: &str, row: u32, left: u32, header: &[String]) -> Option<String> {
    if formula.contains([':', '!', '"']) {
        return None;
    }
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let after_name = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
        if (c.is_ascii_uppercase() || c == '$') && !after_name {
            // A reference: `$`, letters, `$`, digits.
            let mut j = i + usize::from(c == '$');
            let letters_from = j;
            while j < chars.len() && chars[j].is_ascii_uppercase() {
                j += 1;
            }
            let letters: String = chars[letters_from..j].iter().collect();
            j += usize::from(j < chars.len() && chars[j] == '$');
            let digits_from = j;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let is_ref = !letters.is_empty()
                && letters.len() <= 3
                && j > digits_from
                && !(j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '('));
            if is_ref {
                let at_row: u32 = chars[digits_from..j]
                    .iter()
                    .collect::<String>()
                    .parse()
                    .ok()?;
                if at_row != row {
                    return None;
                }
                let col = letters
                    .chars()
                    .fold(0u32, |n, l| n * 26 + (l as u32 - 'A' as u32 + 1))
                    - 1;
                let name = header.get(col.checked_sub(left)? as usize)?.trim();
                if name.is_empty() {
                    return None;
                }
                out.push_str(name);
                i = j;
                continue;
            }
            // A function name such as `ROUND`.
            out.extend(&chars[i..j.max(i + 1)]);
            i = j.max(i + 1);
            continue;
        }
        if "+-*/^".contains(c) {
            out.push_str(&format!(" {c} "));
        } else if c != ' ' {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
        i += 1;
    }
    Some(
        out.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace("( ", "(")
            .replace(" )", ")"),
    )
}

/// How many of the first rows of a sheet the header is looked for in.
const HEADER_LOOK: usize = 30;

/// The row of a sheet's header: the first one with two cells or more, when
/// only rows of one cell (a title, a date) or blank ones are above it and the
/// next row with cells has two or more too. 0 otherwise.
fn sheet_header_row(rows: &[Vec<String>]) -> usize {
    let filled = |r: &Vec<String>| r.iter().filter(|c| !c.trim().is_empty()).count();
    let Some(i) = rows.iter().take(HEADER_LOOK).position(|r| filled(r) >= 2) else {
        return 0;
    };
    let next = rows[i + 1..].iter().map(filled).find(|&m| m > 0);
    if next.is_some_and(|m| m >= 2) {
        i
    } else {
        0
    }
}

/// The name in `names` that `wanted` means: the same name, or else the only
/// one that differs from it in case (`sales` for `Sales`). Otherwise an
/// error that lists the names there are.
pub(crate) fn pick_sheet(
    names: &[String],
    wanted: &str,
    kind: &str,
    holder: &str,
) -> Result<String, LoadError> {
    if names.iter().any(|n| n == wanted) {
        return Ok(wanted.to_string());
    }
    let same_case: Vec<&String> = names
        .iter()
        .filter(|n| n.to_lowercase() == wanted.to_lowercase())
        .collect();
    if let [only] = same_case[..] {
        return Ok(only.clone());
    }
    Err(err(format!(
        "no {kind} named {wanted:?}; {holder} has: {}",
        names.join(", ")
    )))
}

fn cell_text(c: &Data) -> String {
    match c {
        Data::Empty => String::new(),
        Data::Float(f) => excel_number_text(*f),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        Data::DateTime(d) if d.is_datetime() => excel_date_text(d),
        Data::DateTime(d) if d.is_duration() => excel_duration_text(d.as_f64()),
        Data::DurationIso(iso) => {
            iso_duration_days(iso).map_or_else(|| iso.clone(), excel_duration_text)
        }
        other => other.to_string(),
    }
}

/// An Excel number as Excel shows it, to its 15 significant digits: a cell
/// computed as 3 × 13.7 holds 41.099999999999994 and reads as 41.1. Without
/// this the binary noise shows in the preview and counts as 15 decimals.
fn excel_number_text(f: f64) -> String {
    if !f.is_finite() {
        return f.to_string();
    }
    format!("{f:.14e}")
        .parse::<f64>()
        .map_or_else(|_| f.to_string(), |g| g.to_string())
}

/// An Excel date as the text a CSV file would have, so that it is read as a
/// date (or a time of day) and not as the serial number Excel stores, such as
/// 45292 for 2024-01-01.
fn excel_date_text(d: &calamine::ExcelDateTime) -> String {
    let (year, month, day, hour, minute, second, _) = d.to_ymd_hms_milli();
    let time = format!("{hour:02}:{minute:02}:{second:02}");
    if d.as_f64() < 1.0 {
        // A time with no date, such as a departure at 08:15.
        time
    } else if (hour, minute, second) == (0, 0, 0) {
        format!("{year:04}-{month:02}-{day:02}")
    } else {
        format!("{year:04}-{month:02}-{day:02} {time}")
    }
}

/// An Excel duration (a cell formatted `[h]:mm`), which Excel stores in days,
/// as the text a CSV file would have (`26:30:00`), so that it is read as
/// minutes like any other time.
fn excel_duration_text(days: f64) -> String {
    let seconds = (days.abs() * 86_400.0).round() as i64;
    let sign = if days < 0.0 { "-" } else { "" };
    format!(
        "{sign}{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// An ISO 8601 duration, as OpenDocument sheets store `[h]:mm` cells
/// (`PT26H30M00S`, `P1DT2H`), in days.
pub(crate) fn iso_duration_days(iso: &str) -> Option<f64> {
    let rest = iso.strip_prefix('P')?;
    let (date, time) = rest.split_once('T').unwrap_or((rest, ""));
    let mut days = 0.0;
    let mut read = |part: &str, units: &[(char, f64)]| -> Option<()> {
        let mut number = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                number.push(c);
            } else {
                let per = units.iter().find(|(u, _)| *u == c)?.1;
                days += number.parse::<f64>().ok()? * per;
                number.clear();
            }
        }
        number.is_empty().then_some(())
    };
    read(date, &[('D', 1.0), ('W', 7.0)])?;
    read(
        time,
        &[
            ('H', 1.0 / 24.0),
            ('M', 1.0 / 1440.0),
            ('S', 1.0 / 86_400.0),
        ],
    )?;
    Some(days)
}

/// Parses a number written as `1234.5`, `1,234.5`, `1234,5` or `1.234,5`.
/// Also accepts a trailing `%` (as a fraction) and surrounding currency
/// symbols. Returns the value and the number of decimals written.
///
/// When `comma_decimal` is true a single comma is always the decimal
/// separator (`1,234` is 1.234), as in many European spreadsheets.
pub fn parse_number_with(s: &str, comma_decimal: bool) -> Option<(f64, u32)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // `12.000` among decimal commas groups thousands with a dot.
    let dotted = comma_decimal && s.contains('.') && !s.contains(',') && {
        let digits = s.trim_start_matches(['-', '+']);
        let mut groups = digits.split('.');
        groups
            .next()
            .is_some_and(|g| (1..=3).contains(&g.len()) && g != "0")
            && groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
    };
    if !dotted {
        if let Some(plain) = plain_number(s) {
            return Some(plain);
        }
    }
    // A footnote after the number, as tables copied from Wikipedia have
    // them: `48,592,909[3]`, `10,467,366[a]`.
    let mut s = s;
    while let Some(rest) = s.strip_suffix(']') {
        match rest.rfind('[') {
            Some(i)
                if (1..=8).contains(&(rest.len() - i - 1))
                    && i > 0
                    && !rest[i + 1..].contains('[') =>
            {
                s = rest[..i].trim_end();
            }
            _ => break,
        }
    }
    // The minus sign of typeset text (U+2212), as word processors and
    // web pages write it: −5%.
    let typeset;
    let s = if s.contains('\u{2212}') {
        typeset = s.replace('\u{2212}', "-");
        typeset.as_str()
    } else {
        s
    };
    // Accounts write a negative amount in brackets: (396.83) is -396.83.
    let (s, bracketed) = match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        Some(inner) => (inner.trim(), true),
        None => (s, false),
    };
    let (s, percent) = match s.strip_suffix('%') {
        Some(rest) => (rest.trim(), true),
        None => (s, false),
    };
    // Per mille: `3.6 ‰` is 0.0036.
    let (s, per_mille) = match s.strip_suffix('\u{2030}') {
        Some(rest) if !percent => (rest.trim(), true),
        _ => (s, false),
    };
    // A minus sign before the currency sign: -$12.50.
    let (s, minus) = match s.strip_prefix('-') {
        Some(rest) if rest.starts_with(|c: char| cells::CURRENCIES.contains(c)) => (rest, true),
        _ => (s, false),
    };
    let s = s.trim_matches(|c: char| c == ' ' || cells::CURRENCIES.contains(c));
    // Some accounting exports write the minus after the amount: 123.45-.
    let (s, minus) = match s.strip_suffix('-') {
        Some(rest) if !minus && rest.starts_with(|c: char| c.is_ascii_digit()) => (rest, true),
        _ => (s, minus),
    };
    if (bracketed || minus) && s.starts_with(['-', '+']) {
        return None;
    }
    // Thousands grouped with spaces, as in French and in ISO: 1 234,56
    // (also with the no-break spaces that spreadsheets write).
    let spaced;
    let s = if s.contains(GROUP_SPACES) {
        spaced = without_group_spaces(s)?;
        spaced.as_str()
    } else {
        s
    };
    let last_comma = s.rfind(',');
    let last_dot = s.rfind('.');
    // The right-most separator is the decimal one, unless a lone comma is
    // followed by exactly three digits (a thousands separator: 1,234).
    let normalized: String = match (last_comma, last_dot) {
        (Some(c), Some(d)) if c > d => s.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => s.replace(',', ""),
        (Some(c), None) => {
            let after = &s[c + 1..];
            if s.matches(',').count() > 1
                || !comma_decimal && after.len() == 3 && !s.starts_with("0,")
            {
                s.replace(',', "")
            } else {
                s.replace(',', ".")
            }
        }
        // `1.234.567`, or `12.000` in a file of decimal commas: thousands.
        (None, Some(d)) => {
            let after = &s[d + 1..];
            let grouped = s
                .split('.')
                .skip(1)
                .all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()));
            if grouped
                && (s.matches('.').count() > 1
                    || comma_decimal && after.len() == 3 && !s.starts_with("0."))
            {
                s.replace('.', "")
            } else {
                s.to_string()
            }
        }
        _ => s.to_string(),
    };
    let value: f64 = normalized.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let mut decimals = match normalized.find('.') {
        Some(i) => normalized[i + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .count() as u32,
        None => 0,
    };
    // `5.048E+03` is written to the unit, `4.63e-03` to 5 decimals.
    if let Some(e) = normalized.find(['e', 'E']) {
        let exponent: i32 = normalized[e + 1..].parse().ok()?;
        decimals = (decimals as i32 - exponent).clamp(0, 30) as u32;
    }
    let value = if percent {
        decimals += 2;
        value / 100.0
    } else if per_mille {
        decimals += 3;
        value / 1000.0
    } else {
        value
    };
    Some((if bracketed || minus { -value } else { value }, decimals))
}

/// A number written plainly (`-12.50`, `7`): a sign, digits and at most one
/// dot, read without the copies the other ways of writing a number need.
/// `None` for anything else, which [`parse_number_with`] reads.
fn plain_number(s: &str) -> Option<(f64, u32)> {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s).as_bytes();
    let dot = digits.iter().position(|&b| b == b'.');
    let (whole, fraction) = match dot {
        Some(i) => (&digits[..i], &digits[i + 1..]),
        None => (digits, &digits[..0]),
    };
    let all_digits = |part: &[u8]| part.iter().all(u8::is_ascii_digit);
    if whole.len() + fraction.len() == 0 || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let value: f64 = s.parse().ok()?;
    value.is_finite().then_some((value, fraction.len() as u32))
}

/// Spaces that group the thousands of a number, and the apostrophes that
/// Swiss files write for them (`1'234.50`).
const GROUP_SPACES: [char; 6] = [' ', '\u{a0}', '\u{202f}', '\u{2009}', '\'', '\u{2019}'];

/// `1 234 567,5` without its spaces, when they group the digits by three
/// before the decimal separator; `None` for other spaces (`12 34`).
fn without_group_spaces(s: &str) -> Option<String> {
    let (sign, digits) = match s.strip_prefix(['-', '+']) {
        Some(rest) => (&s[..1], rest),
        None => ("", s),
    };
    let end = digits.find([',', '.']).unwrap_or(digits.len());
    let groups: Vec<&str> = digits[..end].split(GROUP_SPACES).collect();
    let grouped = groups.len() > 1
        && (1..=3).contains(&groups[0].len())
        && groups[1..].iter().all(|g| g.len() == 3)
        && groups.iter().all(|g| g.chars().all(|c| c.is_ascii_digit()));
    // With spaces for the thousands, a comma can only be the decimal one.
    grouped.then(|| {
        format!(
            "{sign}{}{}",
            groups.concat(),
            digits[end..].replacen(',', ".", 1)
        )
    })
}

/// Whether a cell can only be read with a decimal comma (`1,5`, `0,25`).
pub(crate) fn clearly_decimal_comma(s: &str) -> bool {
    // The number before a unit or a currency: `121,1 g`, `0,419 g/cm³`.
    let s = s
        .trim()
        .split(|c: char| c.is_alphabetic() || "%°µ/".contains(c) || cells::CURRENCIES.contains(c))
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches(['-', '+', '\u{2212}']);
    s.matches(',').count() == 1
        && !s.contains('.')
        && s.rsplit(',').next().is_some_and(|after| {
            let digits = !after.is_empty() && after.chars().all(|c| c.is_ascii_digit());
            // `0,419`: no thousands are written with a leading zero.
            digits && (after.len() != 3 || s.starts_with("0,"))
        })
}

/// Reads a text column as categories: each different (trimmed) text gets a
/// number, in order of first appearance, and missing cells none. Columns
/// with about as many texts as rows (free text, unique ids) are not
/// categories: nothing repeats to tell rows apart.
fn read_categories(cells: &[&str]) -> Option<(Vec<Option<f64>>, Vec<String>)> {
    let mut labels: Vec<String> = Vec::new();
    let mut index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut present = 0;
    let codes: Vec<Option<f64>> = cells
        .iter()
        .map(|s| {
            if cells::is_missing(s) {
                return None;
            }
            present += 1;
            let s = s.trim();
            let next = labels.len();
            let i = *index.entry(s).or_insert_with(|| {
                labels.push(s.to_string());
                next
            });
            Some(i as f64)
        })
        .collect();
    (present > 0 && labels.len() * 2 <= present).then_some((codes, labels))
}

/// Adds the numbers read out of a text column (see [`hidden`]) as columns.
fn push_hidden(
    table: &mut Table,
    converted: &mut Vec<(String, String)>,
    header_name: &str,
    hidden: Vec<hidden::Hidden>,
) {
    for h in hidden {
        converted.push((header_name.to_string(), format!("{}: {}", h.name, h.note)));
        table.names.push(h.name);
        table.units.push(None);
        table
            .columns
            .push(h.values.iter().map(|v| v.unwrap_or(f64::NAN)).collect());
        table.decimals.push(h.decimals);
        table.timestamps.push(false);
        table.labels.push(None);
    }
}

/// Keeps columns where most non-empty cells are numbers, or can be read as
/// numbers (see [`cells`]).
/// The header and rows of a table whose header takes two lines, as reports
/// group their columns: `region,Sales,,Costs,` above `,Q1,Q2,Q1,Q2` gives
/// `region`, `Sales Q1`, `Sales Q2`, `Costs Q1`, `Costs Q2`, and the rows
/// below. `None` when the first row is data.
///
/// The first row is a second header line when it has no number, names at
/// least two columns, and the columns it names hold numbers below it. A
/// group name stands for the empty cells after it.
fn with_second_header_line(header: &[String], rows: &TextRows) -> Option<(Vec<String>, TextRows)> {
    if rows.len() < 3 || header.len() < 2 {
        return None;
    }
    let first = rows.row(0);
    let cell = |c: usize| first.get(c).unwrap_or("").trim();
    let named: Vec<usize> = (0..header.len()).filter(|&c| !cell(c).is_empty()).collect();
    let is_number =
        |s: &str| parse_number_with(s, false).is_some() || parse_number_with(s, true).is_some();
    // Years are labels there too: `Sales` over `2024,2025`.
    let is_year =
        |s: &str| s.len() == 4 && s.parse::<u32>().is_ok_and(|y| (1800..=2200).contains(&y));
    if named.len() < 2
        || named
            .iter()
            .any(|&c| is_number(cell(c)) && !is_year(cell(c)))
    {
        return None;
    }
    // A row of units under the names (`Length,Width` over `m,m`): the
    // units go into the names, `Length (m)`, where Regrex reads them.
    let units_row = named.iter().all(|&c| {
        let u = cell(c).trim_start_matches('[').trim_end_matches(']');
        let u = u.trim_start_matches('(').trim_end_matches(')');
        !header[c].trim().is_empty()
            && !is_number(u)
            && u.chars().count() <= 12
            && regrex_core::units::parse_unit(u).is_ok()
    });
    // Else the header must leave some of these columns unnamed or name a
    // group over several of them, or the first row is just a row of text.
    if !units_row && !named.iter().any(|&c| header[c].trim().is_empty()) {
        return None;
    }
    let below = (1..rows.len()).take(20);
    let numbers_below = named.iter().all(|&c| {
        let cells: Vec<&str> = below
            .clone()
            .map(|r| rows.row(r).get(c).unwrap_or("").trim())
            .filter(|s| !s.is_empty())
            .collect();
        !cells.is_empty() && 2 * cells.iter().filter(|s| is_number(s)).count() > cells.len()
    });
    if !numbers_below {
        return None;
    }
    if units_row {
        let names = (0..header.len())
            .map(|c| {
                let top = header[c].trim();
                let u = cell(c)
                    .trim_start_matches(['[', '('])
                    .trim_end_matches([']', ')']);
                if u.is_empty() {
                    top.to_string()
                } else {
                    format!("{top} ({u})")
                }
            })
            .collect();
        let mut kept = TextRows::new();
        for r in 1..rows.len() {
            kept.push(rows.row(r).iter());
        }
        return Some((names, kept));
    }
    let mut group = String::new();
    let names = (0..header.len())
        .map(|c| {
            let top = header[c].trim();
            if !top.is_empty() {
                group = top.to_string();
            }
            match cell(c) {
                "" => top.to_string(),
                name if group.is_empty() => name.to_string(),
                name => format!("{group} {name}"),
            }
        })
        .collect();
    let mut kept = TextRows::new();
    for r in 1..rows.len() {
        kept.push(rows.row(r).iter());
    }
    Some((names, kept))
}

/// Header names that tell the columns apart: an empty one is `column3`
/// (counted from 1), and a repeated one gets `_2`, `_3`: two columns
/// called `price` would make `total = price * price` out of a price and a
/// quantity.
fn unique_header(header: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    header
        .into_iter()
        .enumerate()
        .map(|(c, raw)| {
            let (name, _) = regrex_core::units::split_header(&raw);
            let (name, raw) = if name.is_empty() {
                let name = format!("column{}", c + 1);
                (name.clone(), name)
            } else {
                (name, raw)
            };
            if seen.insert(name.clone()) {
                return raw;
            }
            let mut k = 2;
            while !seen.insert(format!("{name}_{k}")) {
                k += 1;
            }
            raw.replacen(&name, &format!("{name}_{k}"), 1)
        })
        .collect()
}

/// A name written on two lines in a spreadsheet (`unit⏎price`) as one,
/// with a space.
pub(crate) fn one_line(name: String) -> String {
    if name.contains(['\n', '\r', '\t']) {
        name.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        name
    }
}

fn build_table(header: Vec<String>, rows: TextRows, sheets: Vec<String>) -> Loaded {
    let (header, rows, second_header_line) = match with_second_header_line(&header, &rows) {
        Some((header, rows)) => (header, rows, true),
        None => (header, rows, false),
    };
    let header = unique_header(header);
    let mut table = Table::default();
    let mut skipped = Vec::new();
    let mut categories = Vec::new();
    let mut converted = Vec::new();
    let (header, rows, file_columns) = without_blank_columns(header, rows);
    // If any cell in the file clearly uses a decimal comma, they all do.
    let comma_decimal = rows.iter().any(|r| r.iter().any(clearly_decimal_comma));
    let lines_below_data = notes_below(&rows, header.len());
    let rows = if lines_below_data == 0 {
        rows
    } else {
        let mut kept = TextRows::new();
        let blank = |r: &text_rows::Row<'_>| r.iter().all(|c| c.trim().is_empty());
        let mut end = rows.len();
        while end > 0 && (blank(&rows.row(end - 1)) || is_note(&rows.row(end - 1))) {
            end -= 1;
        }
        for r in 0..end {
            kept.push(rows.row(r).iter());
        }
        kept
    };
    // Files joined one after another repeat their header.
    let same_as_header = |r: &text_rows::Row<'_>| {
        header.len() >= 2
            && r.len() == header.len()
            && r.iter().zip(&header).all(|(c, h)| c.trim() == h.trim())
    };
    // Only a few: a file whose rows all look like its first line has
    // rows of data, not headers.
    let header_rows_left_out = match rows.iter().filter(|r| same_as_header(r)).count() {
        n if 2 * n < rows.len() => n,
        _ => 0,
    };
    // Blank rows between blocks of a sheet hold nothing: no row of data.
    let blank_row = |r: &text_rows::Row<'_>| r.iter().all(|c| c.trim().is_empty());
    let rows = if header_rows_left_out == 0 && !rows.iter().any(|r| blank_row(&r)) {
        rows
    } else {
        let mut kept = TextRows::new();
        for r in rows
            .iter()
            .filter(|r| !blank_row(r) && (header_rows_left_out == 0 || !same_as_header(r)))
        {
            kept.push(r.iter());
        }
        kept
    };
    let (rows, total_row_left_out) = match without_total_row(&rows, comma_decimal) {
        Some(rows) => (rows, true),
        None => (rows, false),
    };
    let rows_with_extra_cells: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.iter().skip(header.len()).any(|c| !c.trim().is_empty()))
        .map(|(i, _)| i + 1)
        .take(100)
        .collect();
    for (c, header_name) in header.iter().enumerate() {
        let cells: Vec<&str> = rows.iter().map(|r| r.get(c).unwrap_or("")).collect();
        let mut non_empty = 0;
        let parsed: Vec<Option<(f64, u32)>> = cells
            .iter()
            .map(|s| {
                if cells::is_missing(s) {
                    None
                } else {
                    non_empty += 1;
                    parse_number_with(s, comma_decimal)
                }
            })
            .collect();
        let numeric = parsed.iter().filter(|p| p.is_some()).count();
        // `speed (m/s)` is the column `speed`, in metres per second.
        let (name, mut unit) = regrex_core::units::split_header(header_name);
        let name = one_line(name);
        let name = if name.is_empty() {
            format!("column{}", c + 1)
        } else {
            name
        };
        let mut labels = None;
        let mut hidden = Vec::new();
        let (values, decimals, timestamp) = if non_empty > 0 && numeric * 10 >= non_empty * 9 {
            (
                parsed.iter().map(|p| p.map(|(v, _)| v)).collect::<Vec<_>>(),
                parsed.iter().flatten().map(|(_, d)| *d).max(),
                false,
            )
        } else if let Some(reading) = cells::minutes_header(header_name)
            .then(|| cells::read_minutes_seconds(&cells))
            .flatten()
            // `5:28` under `Pace (min/km)` is 5 minutes 28 seconds, not 5 hours.
            .or_else(|| cells::read_column(&cells, comma_decimal))
        {
            if unit.is_none() {
                unit = reading
                    .unit_text
                    .as_deref()
                    .and_then(|u| regrex_core::units::parse_unit(u).ok());
            }
            converted.push((header_name.clone(), reading.note));
            (reading.values, reading.decimals, reading.timestamp)
        } else {
            hidden = hidden::hidden_numbers(&name, &cells, comma_decimal);
            if let Some((codes, names)) = read_categories(&cells) {
                categories.push(header_name.clone());
                labels = Some(names);
                (codes, Some(0), false)
            } else {
                skipped.push(header_name.clone());
                push_hidden(&mut table, &mut converted, header_name, hidden);
                continue;
            }
        };
        table.names.push(name);
        table.units.push(unit);
        table
            .columns
            .push(values.iter().map(|v| v.unwrap_or(f64::NAN)).collect());
        table.decimals.push(decimals);
        table.timestamps.push(timestamp);
        table.labels.push(labels);
        push_hidden(&mut table, &mut converted, header_name, hidden);
    }
    Loaded {
        table,
        skipped,
        categories,
        rows,
        header,
        sheets,
        converted,
        lines_above_header: 0,
        total_row_left_out,
        header_rows_left_out,
        lines_below_data,
        rows_with_extra_cells,
        sheet_origin: (0, 0),
        file_columns,
        second_header_line,
        ignored: Vec::new(),
        sheet_read: None,
        sheet: None,
        formulas_without_values: Vec::new(),
    }
}

/// Whether a row is a note, as reports put below their data: a single cell
/// of words (`Source: National Statistics Office`, `* 2014 provisional`).
fn is_note(row: &text_rows::Row<'_>) -> bool {
    let first = row.get(0).unwrap_or("").trim();
    row.iter().skip(1).all(|c| c.trim().is_empty())
        && first.contains(char::is_whitespace)
        && parse_number_with(first, false).is_none()
}

/// How many notes end a table of `width` columns: the rows at its end, past
/// blank ones, that are a single cell of words while the table has two
/// columns or more. They are left out, as title lines above the header are.
pub fn notes_below(rows: &TextRows, width: usize) -> usize {
    if width < 2 {
        return 0;
    }
    let blank = |r: &text_rows::Row<'_>| r.iter().all(|c| c.trim().is_empty());
    let mut notes = 0;
    for r in (0..rows.len()).rev() {
        let row = rows.row(r);
        if is_note(&row) {
            notes += 1;
        } else if !blank(&row) {
            break;
        }
    }
    // Some data must be left, and a note is no value its column has above
    // (a last row `New York` with its other cells empty is a row).
    let data = rows.len() - notes;
    let first_cells: std::collections::HashSet<&str> = (0..data)
        .map(|r| rows.row(r).get(0).unwrap_or("").trim())
        .collect();
    let all_new =
        (data..rows.len()).all(|r| !first_cells.contains(rows.row(r).get(0).unwrap_or("").trim()));
    if notes >= rows.len() || !all_new {
        return 0;
    }
    notes
}

/// `rows` without its last row when that row sums up the rows above, as a
/// spreadsheet's `Total` or `Average` line does: it is not one more order,
/// and it would break every formula and stretch every range.
///
/// The last row is a summary when, of the columns with numbers, at least
/// two hold the sum of the column above it, or its average when the row
/// says `Average` or is written with more decimals (one is enough when the
/// row's first text cell says `Total`, `Sum` or `Average`), and fewer don't
/// than do. A column of zeros proves nothing and doesn't count. `None`
/// when it is an ordinary row.
pub fn without_total_row(rows: &TextRows, comma_decimal: bool) -> Option<TextRows> {
    // The last row with a cell, and the data above it without the blank
    // rows a sheet often has before its total.
    let blank = |r: usize| rows.row(r).iter().all(|c| c.trim().is_empty());
    let total = (0..rows.len()).rev().find(|&r| !blank(r))?;
    let data_end = (0..total).rev().find(|&r| !blank(r)).map_or(0, |r| r + 1);
    if data_end < 3 {
        return None;
    }
    let n = rows.len();
    let last = rows.row(total);
    let width = (0..n).map(|r| rows.row(r).len()).max().unwrap_or(0);
    let number = |s: &str| {
        if cells::is_missing(s) {
            None
        } else {
            parse_number_with(s, comma_decimal)
        }
    };
    let labelled = (0..width)
        .filter_map(|c| last.get(c))
        .find(|s| !s.trim().is_empty() && number(s).is_none())
        .is_some_and(|label| {
            let label = label.trim().to_lowercase();
            [
                "total",
                "totals",
                "average",
                "mean",
                "avg",
                "mitjana",
                "media",
                "promedio",
                "moyenne",
                "grand total",
                "sum",
                "suma",
                "totaal",
                "gesamt",
                "summe",
            ]
            .iter()
            .any(|w| {
                label == *w
                    || label.starts_with(&format!("{w} "))
                    || label.starts_with(&format!("{w}:"))
            })
        });
    let (mut sums, mut breaks) = (0, 0);
    for c in 0..width {
        let Some((value, decimals)) = last.get(c).and_then(number) else {
            continue;
        };
        let above: Vec<Option<(f64, u32)>> = (0..data_end)
            .map(|r| rows.row(r).get(c).and_then(number))
            .collect();
        // A column of numbers: most cells above it are numbers.
        let numbers = above.iter().flatten().count();
        if 2 * numbers < data_end || numbers < 2 {
            continue;
        }
        if above.iter().flatten().all(|&(v, _)| v == 0.0) {
            continue;
        }
        let sum: f64 = above.iter().flatten().map(|&(v, _)| v).sum();
        let mean = sum / numbers as f64;
        let written = above.iter().flatten().map(|&(_, d)| d).max().unwrap_or(0);
        let step = 0.5 * 10f64.powi(-(decimals.min(written) as i32));
        // A total, or an average written to the row's decimals.
        let mean_step = 0.5 * 10f64.powi(-(decimals as i32));
        // An average only counts on a row that says so, or that is written
        // with more decimals than the column: a row of whole numbers near
        // the middle of their columns is no average.
        let average = (labelled || decimals > written)
            && (value - mean).abs() <= mean_step + 1e-9 * mean.abs();
        if (value - sum).abs() <= step + 1e-9 * sum.abs() || average {
            sums += 1;
        } else {
            breaks += 1;
        }
    }
    let needed = if labelled { 1 } else { 2 };
    if sums < needed || breaks >= sums {
        return None;
    }
    let mut kept = TextRows::new();
    for r in 0..data_end {
        kept.push(rows.row(r).iter());
    }
    Some(kept)
}

/// `header` and `rows` without the columns that have no name and no
/// value, such as the one a comma at the end of every line makes.
/// Also gives the position in the file of each column kept, when some are
/// left out (empty otherwise).
fn without_blank_columns(
    header: Vec<String>,
    rows: TextRows,
) -> (Vec<String>, TextRows, Vec<usize>) {
    let blank = |c: usize| {
        let h = header[c].trim();
        (h.is_empty() || h == format!("column{}", c + 1))
            && rows
                .iter()
                .all(|r| r.get(c).unwrap_or("").trim().is_empty())
    };
    let keep: Vec<usize> = (0..header.len()).filter(|&c| !blank(c)).collect();
    if keep.len() == header.len() || keep.is_empty() {
        return (header, rows, Vec::new());
    }
    let mut kept = TextRows::new();
    for r in rows.iter() {
        kept.push(keep.iter().map(|&c| r.get(c).unwrap_or("")));
    }
    (
        keep.iter().map(|&c| header[c].clone()).collect(),
        kept,
        keep,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_durations_are_days() {
        assert!((super::iso_duration_days("PT26H30M00S").unwrap() - 26.5 / 24.0).abs() < 1e-12);
        assert!((super::iso_duration_days("P1DT2H").unwrap() - 26.0 / 24.0).abs() < 1e-12);
        assert_eq!(super::iso_duration_days("PT1X"), None);
        assert_eq!(super::excel_duration_text(26.5 / 24.0), "26:30:00");
    }

    use super::*;

    fn parse_number(s: &str) -> Option<(f64, u32)> {
        parse_number_with(s, false)
    }

    #[test]
    fn numbers_in_many_formats() {
        assert_eq!(parse_number("12"), Some((12.0, 0)));
        assert_eq!(parse_number("1.21"), Some((1.21, 2)));
        assert_eq!(parse_number("1,21"), Some((1.21, 2)));
        assert_eq!(parse_number("1,234"), Some((1234.0, 0)));
        assert_eq!(parse_number("1,234.50"), Some((1234.5, 2)));
        assert_eq!(parse_number("1.234,5"), Some((1234.5, 1)));
        assert_eq!(parse_number("0,125"), Some((0.125, 3)));
        assert_eq!(parse_number("21%"), Some((0.21, 2)));
        assert_eq!(parse_number("€ 9.99"), Some((9.99, 2)));
        assert_eq!(parse_number("-3.5"), Some((-3.5, 1)));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("inf"), None);
        assert_eq!(parse_number_with("1,234", true), Some((1.234, 3)));
        // Among decimal commas a dot groups thousands: 12.000 is twelve thousand.
        assert_eq!(parse_number_with("12.000", true), Some((12000.0, 0)));
        // Footnotes after a number, as in tables copied from Wikipedia.
        assert_eq!(
            parse_number_with("48,592,909[3]", false),
            Some((48_592_909.0, 0))
        );
        assert_eq!(
            parse_number_with("10,467,366 [a][4]", false),
            Some((10_467_366.0, 0))
        );
        assert_eq!(parse_number_with("[3]", false), None);
        assert_eq!(parse_number_with("1.234.567", true), Some((1234567.0, 0)));
        assert_eq!(parse_number_with("12.000", false), Some((12.0, 3)));
        assert_eq!(parse_number_with("0.500", true), Some((0.5, 3)));
        assert_eq!(parse_number_with("1.5", true), Some((1.5, 1)));
        assert_eq!(parse_number_with("1.234.567", false), Some((1234567.0, 0)));
    }

    #[test]
    fn csv_saved_by_excel_in_windows_1252_or_utf_16() {
        // "descripció;preu" and "cafè;1,5" as Excel saves them on Windows.
        let latin = b"descripci\xf3;preu\ncaf\xe8 \x80;1,5\n";
        let loaded = load_bytes("a.csv", latin, None).unwrap();
        assert_eq!(loaded.header, ["descripció", "preu"]);
        assert_eq!(loaded.rows.cell(0, 0), "cafè €");
        // "Unicode text": UTF-16 little endian with a byte order mark.
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(
            "preu\tquantitat\n1,5\t2\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        let loaded = load_bytes("a.txt", &utf16, None).unwrap();
        assert_eq!(loaded.header, ["preu", "quantitat"]);
        assert_eq!(loaded.table.columns[0], [1.5]);
        // UTF-8 is read as it is.
        let loaded = load_bytes("a.csv", "descripció,preu\ncafè,1\n".as_bytes(), None).unwrap();
        assert_eq!(loaded.header, ["descripció", "preu"]);
    }

    #[test]
    fn negative_amounts_in_brackets_or_before_a_currency_sign() {
        assert_eq!(parse_number_with("(396.83)", false), Some((-396.83, 2)));
        assert_eq!(parse_number_with("3.6 \u{2030}", false), Some((0.0036, 4)));
        // Scientific notation: written to the unit, or to 5 decimals.
        assert_eq!(parse_number_with("5.048E+03", false), Some((5048.0, 0)));
        assert_eq!(parse_number_with("4.63e-03", false), Some((0.00463, 5)));
        // The typeset minus sign (U+2212).
        assert_eq!(parse_number_with("\u{2212}5%", false), Some((-0.05, 2)));
        assert_eq!(parse_number_with("\u{2212}12.5", false), Some((-12.5, 1)));
        // Thousands grouped with spaces, and a minus after the amount.
        assert_eq!(parse_number_with("1 234,56", false), Some((1234.56, 2)));
        assert_eq!(
            parse_number_with("1\u{a0}234\u{a0}567,5 €", false),
            Some((1234567.5, 1))
        );
        assert_eq!(
            parse_number_with("12\u{202f}500", false),
            Some((12500.0, 0))
        );
        // Swiss thousands (#531).
        assert_eq!(parse_number_with("9'636.44", false), Some((9636.44, 2)));
        assert_eq!(
            parse_number_with("1\u{2019}234\u{2019}567", false),
            Some((1234567.0, 0))
        );
        assert_eq!(parse_number_with("12'34", false), None);
        assert_eq!(
            parse_number_with("₹21,73,815.00", false),
            Some((2173815.0, 2))
        );
        assert_eq!(parse_number_with("1 234,500", false), Some((1234.5, 3)));
        assert_eq!(parse_number_with("12 34", false), None);
        assert_eq!(parse_number_with("123.45-", false), Some((-123.45, 2)));
        assert_eq!(parse_number_with("-123-", false), None);
        assert_eq!(parse_number_with("($1,250.00)", false), Some((-1250.0, 2)));
        assert_eq!(parse_number_with("-$12.50", false), Some((-12.5, 2)));
        assert_eq!(parse_number_with("-12,5 €", true), Some((-12.5, 1)));
        assert_eq!(parse_number_with("(-3)", false), None);
        assert_eq!(parse_number_with("(A)", false), None);
    }

    #[test]
    fn empty_and_repeated_header_names_are_told_apart() {
        let loaded = load_bytes("a.csv", b"price,price,,total,price\n1,2,3,4,5\n", None).unwrap();
        assert_eq!(
            loaded.header,
            ["price", "price_2", "column3", "total", "price_3"]
        );
        assert_eq!(
            loaded.table.names,
            ["price", "price_2", "column3", "total", "price_3"]
        );
        let loaded = load_bytes("a.csv", b"speed (m/s),speed (m/s)\n1,2\n", None).unwrap();
        assert_eq!(loaded.table.names, ["speed", "speed_2"]);
    }

    #[test]
    fn excel_numbers_are_read_to_the_digits_excel_shows() {
        assert_eq!(super::excel_number_text(3.0 * 13.7), "41.1");
        assert_eq!(super::excel_number_text(82.19999999999999), "82.2");
        assert_eq!(super::excel_number_text(0.1 + 0.2), "0.3");
        assert_eq!(super::excel_number_text(2.5), "2.5");
        assert_eq!(super::excel_number_text(123456789.0), "123456789");
        assert_eq!(
            super::excel_number_text(1.2345678901234e-7),
            "0.00000012345678901234"
        );
        assert_eq!(super::excel_number_text(f64::NAN), "NaN");
    }

    #[test]
    fn formulas_with_no_saved_values_are_read_in_column_names() {
        // Written by a script (openpyxl), which saves formulas but no values.
        let loaded = load_bytes(
            "sales.xlsx",
            include_bytes!("../tests/data/formulas_no_values.xlsx"),
            None,
        )
        .unwrap();
        assert_eq!(loaded.lines_above_header, 2);
        let formulas: Vec<(&str, &str)> = loaded
            .formulas_without_values
            .iter()
            .map(|(c, f)| (c.as_str(), f.as_str()))
            .collect();
        assert_eq!(
            formulas,
            [
                ("net", "qty * price"),
                ("vat", "ROUND(net * 0.21,2)"),
                ("gross", "net + vat"),
                ("total so far", "=SUM(E$4:E4)"),
            ]
        );
    }

    #[test]
    fn a_sheet_formula_in_column_names() {
        let header = ["qty", "price", "rate"].map(String::from);
        assert_eq!(
            same_row_formula("A7*B7*(1-$C7)", 7, 0, &header).as_deref(),
            Some("qty * price * (1 - rate)")
        );
        // Another row, a column with no name, or a range: as written.
        assert_eq!(same_row_formula("A7*B6", 7, 0, &header), None);
        assert_eq!(same_row_formula("A7*D7", 7, 0, &header), None);
        assert_eq!(same_row_formula("SUM(A1:A7)", 7, 0, &header), None);
        // A sheet that starts in column B.
        assert_eq!(
            same_row_formula("B2+C2", 2, 1, &header).as_deref(),
            Some("qty + price")
        );
    }

    #[test]
    fn excel_dates_and_times_are_read_as_dates_and_times() {
        // Written by Excel as serial numbers: 45292 for 2024-01-01, 0.3333
        // for 08:00.
        let loaded = load_bytes(
            "trips.xlsx",
            include_bytes!("../tests/data/dates.xlsx"),
            None,
        )
        .unwrap();
        assert_eq!(loaded.header, ["day", "departure", "arrival", "minutes"]);
        assert_eq!(
            loaded.rows.row(0).to_vec(),
            ["2024-01-01", "08:00:00", "08:20:00", "20"]
        );
        assert!(loaded.table.is_timestamp(0));
        // Times of day in minutes, so arrival - departure is the minutes.
        let (dep, arr) = (&loaded.table.columns[1], &loaded.table.columns[2]);
        assert_eq!(arr[3] - dep[3], 23.0);
    }

    #[test]
    fn date_columns_are_marked_as_timestamps() {
        let text = "pickup,fare\n2019-03-23 20:21:09,7\n2019-03-04 16:11:55,5\n";
        let (header, rows) = parse_csv(text).unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert!(loaded.table.is_timestamp(0));
        assert!(!loaded.table.is_timestamp(1));
    }

    #[test]
    fn decimal_comma_is_detected_for_the_whole_file() {
        // Blank rows between blocks are no rows of data.
        let l = load_bytes("b.csv", b"a,b\n1,2\n,\n3,4\n , \n5,6\n", None).unwrap();
        assert_eq!(l.table.n_rows(), 3);
        // `="00123"` keeps a code's zeros in Excel: the text inside.
        let (_, rows) = parse_csv("ref,qty\n=\"00123\",2\n=\"00124\",4\n").unwrap();
        assert_eq!(rows.row(0).iter().collect::<Vec<_>>(), ["00123", "2"]);
        // Excel's `sep=;` line names the delimiter and is no row.
        let (header, rows) = parse_csv("sep=;\r\nqty;price\r\n2;3,5\r\n4;1,25\r\n").unwrap();
        assert_eq!(header, ["qty", "price"]);
        assert_eq!(rows.row(0).iter().collect::<Vec<_>>(), ["2", "3,5"]);
        let (header, _) = parse_csv("sep=,\na,b;c\n1,2;3\n").unwrap();
        assert_eq!(header, ["a", "b;c"]);
        let (header, rows) = parse_csv("x;y\n1,5;1,234\n2,25;2,000\n").unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.table.columns[1], vec![1.234, 2.0]);
    }

    #[test]
    fn csv_with_semicolons_and_text_columns() {
        let text = "name;price;qty;total\nA;1,50;2;3,00\nB;2,25;4;9,00\nC;10;1;10\n";
        let (header, rows) = parse_csv(text).unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.skipped, vec!["name".to_string()]);
        assert_eq!(loaded.table.names, vec!["price", "qty", "total"]);
        assert_eq!(loaded.table.columns[0], vec![1.5, 2.25, 10.0]);
        assert_eq!(loaded.table.decimals[0], Some(2));
    }

    #[test]
    fn csv_with_pipes() {
        // Database dumps often separate cells with `|`, with or without a
        // decimal comma.
        for text in [
            "price|qty|total\n1.5|2|3\n2.25|4|9\n",
            "price|qty|total\n1,5|2|3\n2,25|4|9\n",
        ] {
            let (header, rows) = parse_csv(text).unwrap();
            let loaded = build_table(header, rows, Vec::new());
            assert_eq!(loaded.table.names, vec!["price", "qty", "total"], "{text}");
            assert_eq!(loaded.table.columns[0], vec![1.5, 2.25], "{text}");
        }
    }

    #[test]
    fn a_header_on_two_lines_is_joined() {
        let text = "region,Sales,,Costs,\n,Q1,Q2,Q1,Q2\nnorth,10,20,6,12\nsouth,30,40,18,24\neast,5,6,3,4\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(
            loaded.header,
            ["region", "Sales Q1", "Sales Q2", "Costs Q1", "Costs Q2"]
        );
        assert!(loaded.second_header_line);
        assert_eq!(loaded.rows.len(), 3);
        // Years label the columns as well.
        let text =
            "shop,Sales,,Costs,\n,2024,2025,2024,2025\na,10,20,6,12\nb,30,40,18,24\nc,5,6,3,4\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(
            loaded.header[1..],
            ["Sales 2024", "Sales 2025", "Costs 2024", "Costs 2025"]
        );
        // A first row of text in a table with text columns is a row.
        let text = "name,city,age\nAnn,Paris,30\nBob,Rome,40\nCid,Oslo,50\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert!(!loaded.second_header_line);
        assert_eq!(loaded.rows.len(), 3);
    }

    #[test]
    fn rows_with_extra_cells_are_named() {
        // An unquoted thousands comma moves the cells after it (#510); a
        // trailing empty cell is no warning.
        let text = "item,qty,total\ni1,2,$8.00\ni2,3,$8,169.69\ni3,4,$10.00,\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.rows_with_extra_cells, vec![2]);
    }

    #[test]
    fn notes_below_the_data_are_left_out() {
        let text =
            "year,pop\n2000,10\n2001,11\n2002,12\n\nSource: the office\n* 2002 provisional\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.lines_below_data, 2);
        assert_eq!(loaded.table.columns[0], vec![2000.0, 2001.0, 2002.0]);
        // A last row with one cell that the column already has is a row.
        let text = "city,pop\nNew York,8\nLos Angeles,4\nNew York,\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.lines_below_data, 0);
        assert_eq!(loaded.rows.len(), 3);
    }

    #[test]
    fn rows_that_repeat_the_header_are_left_out() {
        let text = "a,b\n1,2\n2,4\na,b\n3,6\n";
        let loaded = load_bytes("joined.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.header_rows_left_out, 1);
        assert_eq!(loaded.table.columns[1], vec![2.0, 4.0, 6.0]);
        // Every row like the first line: rows, not headers.
        let text = "a,1\na,1\na,1\n";
        let loaded = load_bytes("same.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.header_rows_left_out, 0);
        assert_eq!(loaded.rows.len(), 2);
    }

    #[test]
    fn a_totals_row_at_the_bottom_is_left_out() {
        let text = "Product,Price,Units,Revenue\nWidget,\"1,200.00\",3,\"3,600.00\"\n\
                    Gadget,450.50,2,901.00\nDoohickey,99.99,10,999.90\nThing,12.00,7,84.00\n\
                    Total,,22,\"5,584.90\"\n";
        let loaded = load_bytes("sales.csv", text.as_bytes(), None).unwrap();
        assert!(loaded.total_row_left_out);
        assert_eq!(loaded.table.n_rows(), 4);
        // An ordinary last row, and a last row that is a sum in one column
        // only, are kept.
        for text in [
            "a,b,c\n1,2,3\n2,3,5\n3,4,7\n4,5,9\n",
            "a,b,c\n1,2,3\n2,3,5\n3,4,7\n6,5,9\n",
            "a,b,c\n0,2,3\n0,3,5\n0,4,7\n0,5,9\n",
        ] {
            let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
            assert!(!loaded.total_row_left_out, "{text}");
            assert_eq!(loaded.table.n_rows(), 4, "{text}");
        }
        // A blank row before the total goes with it.
        let text = "a,b,c\n1,2,x\n2,3,y\n3,4,z\n,,\n6,9,Total\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert!(loaded.total_row_left_out);
        assert_eq!(loaded.table.n_rows(), 3);
        // An average row, said so.
        let text = "item,price,qty\na,2.5,1\nb,3.5,2\nc,1.25,6\nAverage,2.42,3\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert!(loaded.total_row_left_out);
        // Whole numbers near the middle of their columns are a row.
        let text = "a,b\n1,10\n5,30\n9,50\n5,30\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert!(!loaded.total_row_left_out);
        // Labelled `Total`, one sum is enough.
        let text = "item,qty,price\na,1,2.5\nb,2,3\nc,4,1\nTotal,7,\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert!(loaded.total_row_left_out);
    }

    #[test]
    fn comment_lines_above_the_header_are_left_out() {
        let text = "# Sensor log\n# units: m, s, m/s\nd,t\n3,1.5\n6,3\n";
        let loaded = load_bytes("log.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.header, ["d", "t"]);
        assert_eq!(loaded.lines_above_header, 2);
        // A header written as the last comment.
        let text = "##fileformat\n#CHROM\tPOS\n1\t100\n2\t300\n";
        let loaded = load_bytes("v.tsv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.header, ["CHROM", "POS"]);
        // A column named `#` is no comment.
        let text = "#,name,won\n1,Ann,7\n2,Bob,5\n";
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.header, ["#", "name", "won"]);
        assert_eq!(loaded.rows.len(), 2);
    }

    #[test]
    fn markdown_and_text_tables_are_read_without_their_rules() {
        let markdown = "| item | price | qty |\n|------|------:|:---:|\n| pen | 2.50 | 2 |\n| book | 12.10 | 3 |\n";
        let boxed = "+------+-------+\n| item | price |\n+------+-------+\n| pen  |  2.50 |\n| book | 12.10 |\n+------+-------+\n";
        let psql = " item | price\n------+-------\n pen  |  2.50\n book | 12.10\n";
        let unicode = "┌──────┬───────┐\n│ item │ price │\n├──────┼───────┤\n│ pen  │  2.50 │\n│ book │ 12.10 │\n└──────┴───────┘\n";
        let fancy = "╔══════╦═══════╗\n║ item ║ price ║\n╠══════╬═══════╣\n║ pen  ║  2.50 ║\n║ book ║ 12.10 ║\n╚══════╩═══════╝\n";
        let psql_unicode = " item │ price\n──────┼───────\n pen  │  2.50\n book │ 12.10\n";
        for text in [markdown, boxed, psql, unicode, fancy, psql_unicode] {
            let loaded = load_bytes("t.txt", text.as_bytes(), None).unwrap();
            assert_eq!(&loaded.header[..2], ["item", "price"], "{text}");
            assert_eq!(loaded.table.n_rows(), 2, "{text}");
            assert_eq!(loaded.table.columns[0][1], 12.1, "{text}");
        }
    }

    #[test]
    fn title_lines_above_the_header_are_left_out() {
        let text =
            "Sales report 2025\nGenerated 2025-12-01\n\nprice,qty,total\n1.5,2,3\n2.5,4,10\n";
        assert_eq!(header_line(text), 3);
        let (header, rows) = parse_csv(text).unwrap();
        assert_eq!(header, vec!["price", "qty", "total"]);
        assert_eq!(rows.len(), 2);
        let loaded = load_bytes("report.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.lines_above_header, 3);
        assert_eq!(loaded.table.columns[0], vec![1.5, 2.5]);
        // An ordinary file, a single row, one column, rows with a trailing
        // separator: the first line stays the header.
        for text in [
            "a,b\n1,2\n3,4\n",
            "a,b\n1,2\n",
            "a\n1\n2\n",
            "a,b\n1,2,\n3,4,\n5,6,\n",
            "x;y\n1,5;2\n",
        ] {
            assert_eq!(header_line(text), 0, "{text}");
        }
    }

    #[test]
    fn a_sheet_is_found_in_another_case_or_the_names_are_listed() {
        let names = vec!["Cover".to_string(), "Sales".to_string()];
        assert_eq!(
            pick_sheet(&names, "Sales", "sheet", "the workbook").unwrap(),
            "Sales"
        );
        assert_eq!(
            pick_sheet(&names, "sales", "sheet", "the workbook").unwrap(),
            "Sales"
        );
        let e = pick_sheet(&names, "Nope", "sheet", "the workbook").unwrap_err();
        assert_eq!(
            e.to_string(),
            "no sheet named \"Nope\"; the workbook has: Cover, Sales"
        );
        // Two names that differ only in case: neither is guessed.
        let names = vec!["sales".to_string(), "SALES".to_string()];
        assert!(pick_sheet(&names, "Sales", "sheet", "the workbook").is_err());
    }

    #[test]
    fn units_are_read_from_headers() {
        let (header, rows) = parse_csv("time (s),distance [m],note\n1,4.9,a\n2,19.6,b\n").unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.table.names, vec!["time", "distance"]);
        let s = regrex_core::units::parse_unit("s").unwrap();
        assert_eq!(loaded.table.units[0], Some(s));
        assert_eq!(loaded.header[0], "time (s)");
    }

    #[test]
    fn columns_lined_up_with_spaces_are_read() {
        let (header, rows) = parse_csv("t   x    y\n1   2.5  3\n2  3.5   4\n").unwrap();
        assert_eq!(header, ["t", "x", "y"]);
        assert_eq!(rows.row(1).get(1), Some("3.5"));
        // A sentence is no table.
        assert!(whitespace_table("hello world\nbye now\nok\n").is_none());
    }

    #[test]
    fn a_first_line_of_numbers_is_a_row_not_names() {
        let (header, rows) = parse_csv("1.5,2,3\n2.5,3,4\n").unwrap();
        assert_eq!(header, ["column1", "column2", "column3"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.row(0).get(0), Some("1.5"));
        // Years name the columns.
        let (header, rows) = parse_csv("2023,2024\n5,6\n").unwrap();
        assert_eq!(header, ["2023", "2024"]);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn a_row_of_units_under_the_names_goes_into_them() {
        let mut text = String::from("Item,Length,Width,Area\n,m,[m],m²\n");
        for i in 1..=10 {
            text.push_str(&format!("I{i},{i},2,{}\n", 2 * i));
        }
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.rows.len(), 10);
        assert!(loaded.second_header_line);
        assert_eq!(loaded.header[1..], ["Length (m)", "Width (m)", "Area (m²)"]);
    }

    #[test]
    fn a_header_cell_with_a_line_break_stays_one_cell() {
        let mut text = String::from("\"unit\nprice\",qty,total\n");
        for i in 1..=10 {
            text.push_str(&format!("{i},2,{}\n", 2 * i));
        }
        let (header, rows) = parse_csv(&text).unwrap();
        assert_eq!(header, ["unit\nprice", "qty", "total"]);
        assert_eq!(rows.len(), 10);
        assert_eq!(header_line(&text), 0);
        let loaded = load_bytes("t.csv", text.as_bytes(), None).unwrap();
        assert_eq!(loaded.table.names[0], "unit price");
    }

    #[test]
    fn a_decimal_comma_is_told_before_a_unit() {
        assert!(clearly_decimal_comma("121,1 g"));
        assert!(clearly_decimal_comma("0,419 g/cm³"));
        assert!(clearly_decimal_comma("12,50 €"));
        assert!(!clearly_decimal_comma("1,335 g/cm³"));
        assert!(!clearly_decimal_comma("1,234"));
        let text = "m;v;d\nM0;121,1 g;0,419 g/cm³\nM1;88,0 g;1,335 g/cm³\n";
        let loaded = load_bytes("dens.csv", text.as_bytes(), None).unwrap();
        let d = loaded.table.names.iter().position(|n| n == "d").unwrap();
        assert_eq!(loaded.table.columns[d], vec![0.419, 1.335]);
    }

    #[test]
    fn cells_that_are_numbers_in_disguise() {
        let text = "dep,arr,late,dist,ok,line\n08:15,08:40,true,24.1 km,NA,R1\n\
                    23:50,00:10,false,3 km,-,R2\n";
        let (header, rows) = parse_csv(text).unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.skipped, vec!["ok".to_string(), "line".to_string()]);
        assert_eq!(loaded.table.names, vec!["dep", "arr", "late", "dist"]);
        assert_eq!(loaded.table.columns[0], vec![495.0, 1430.0]);
        assert_eq!(loaded.table.columns[2], vec![1.0, 0.0]);
        assert_eq!(loaded.table.columns[3], vec![24.1, 3.0]);
        let km = regrex_core::units::parse_unit("km").unwrap();
        assert_eq!(loaded.table.units[3], Some(km));
        assert_eq!(loaded.converted[0].0, "dep");
        assert_eq!(loaded.converted[3].1, "numbers in km");
    }

    #[test]
    fn missing_markers_do_not_make_a_column_text() {
        let (header, rows) = parse_csv("a,b\n1,2\nNA,4\n-,6\nnull,8\n").unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.table.names, vec!["a", "b"]);
        assert!(loaded.table.columns[0][1].is_nan());
    }

    #[test]
    fn missing_cells_become_nan() {
        let (header, rows) = parse_csv("a,b\n1,2\n,4\n5,6\n").unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert!(loaded.table.columns[0][1].is_nan());
        assert_eq!(loaded.table.columns[1], vec![2.0, 4.0, 6.0]);
    }

    #[test]
    fn title_rows_above_a_sheet_header_are_left_out() {
        let row = |cells: &[&str]| cells.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let rows = [
            row(&["Sales report 2026", ""]),
            row(&["", ""]),
            row(&["net", "vat"]),
            row(&["2", "0.42"]),
        ];
        assert_eq!(sheet_header_row(&rows), 2);
        // A header in the first row stays there, even with empty cells.
        assert_eq!(
            sheet_header_row(&[row(&["net", "vat"]), row(&["2", ""])]),
            0
        );
        assert_eq!(sheet_header_row(&rows[..1]), 0);
    }

    #[test]
    fn a_gzipped_file_is_read_as_the_file_inside() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"x,y\n1,2\n2,4\n").unwrap();
        let loaded = load_bytes("data.csv.gz", &gz.finish().unwrap(), None).unwrap();
        assert_eq!(loaded.header, ["x", "y"]);
        assert_eq!(loaded.table.columns[1], vec![2.0, 4.0]);
    }

    #[test]
    fn standard_input_is_read_as_json_or_csv() {
        assert_eq!(stdin_name(b"  [{\"x\": 1}]"), "stdin.json");
        assert_eq!(stdin_name(b"{\"x\": 1}\n{\"x\": 2}"), "stdin.json");
        assert_eq!(stdin_name(b"x,y\n1,2\n"), "stdin.csv");
    }

    #[test]
    fn a_comma_at_the_end_of_each_line_makes_no_column() {
        let (header, rows) = parse_csv("x,y,\n1,3,\n2,6,\n").unwrap();
        let loaded = build_table(header, rows, Vec::new());
        assert_eq!(loaded.header, ["x", "y"]);
        assert!(loaded.skipped.is_empty());
        // A column with a name is kept even when it is empty.
        let (header, rows) = parse_csv("x,note\n1,\n2,\n").unwrap();
        assert_eq!(build_table(header, rows, Vec::new()).header, ["x", "note"]);
    }
}
