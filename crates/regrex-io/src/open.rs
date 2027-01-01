//! Opening a file for a scan, the same way in the command line tool, the
//! MCP server and the Python package: read it, match its rows with a second
//! file when one is given, and drop the columns to ignore.

use crate::{join, load_path, Joined, Loaded};
use serde::Serialize;
use std::path::Path;

/// A file read by [`open()`].
#[derive(Debug, Clone)]
pub struct Opened {
    /// The table, with the columns of the second file when there is one.
    pub loaded: Loaded,
    /// How the rows of the second file were matched, when there is one.
    pub joined: Option<JoinedJson>,
}

/// How the rows of a second file were matched with those of the first (see
/// [`crate::join()`]), as the reports give it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JoinedJson {
    /// The second file.
    pub file: String,
    /// Its name: a column of it whose name the first file also has is
    /// called `<column> (<name>)`.
    pub name: String,
    /// The columns both files have, matched on; for a match on the nearest
    /// point, also the coordinates of each file, as
    /// `(x, y) ~ (geom#x, geom#y)`.
    pub keys: Vec<String>,
    /// Rows matched.
    pub matched_rows: usize,
    /// Rows of the first file, or for a match on the nearest point, rows
    /// of the smaller file, each matched to the nearest point of the other.
    pub rows: usize,
    /// Rows of the second file left out because their keys repeat an
    /// earlier row.
    pub repeated_rows: usize,
    /// For a match on the nearest point, the median distance between the
    /// matched points.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_distance: Option<f64>,
    /// For a match on the nearest point onto a line with a chainage, the
    /// columns added with where each point falls along it and how far to
    /// its right (see [`Joined::along`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub along: Vec<String>,
}

impl JoinedJson {
    /// Builds it from what [`crate::join()`] tells.
    pub fn new(file: &str, name: &str, j: &Joined) -> Self {
        JoinedJson {
            file: file.to_string(),
            name: name.to_string(),
            keys: j.keys.clone(),
            matched_rows: j.matched,
            rows: j.rows,
            repeated_rows: j.repeated,
            median_distance: j.median_distance,
            along: j.along.clone(),
        }
    }

    /// One sentence, such as `Matched 90 of 100 rows with b on line, pk.`
    pub fn summary(&self) -> String {
        if let Some(d) = self.median_distance {
            let mut s = format!(
                "Matched {} of {} rows to the nearest point of the other file on {}, median distance {}.",
                self.matched_rows,
                self.rows,
                self.keys.join(", "),
                regrex_core::expr::format_number(d)
            );
            if !self.along.is_empty() {
                s.push_str(&format!(
                    " Where each point falls along the line and how far to its right: {}.",
                    self.along.join(", ")
                ));
            }
            return s;
        }
        let mut s = format!(
            "Matched {} of {} rows with {} on {}.",
            self.matched_rows,
            self.rows,
            self.name,
            self.keys.join(", ")
        );
        if self.repeated_rows > 0 {
            s.pop();
            s.push_str(&format!(
                " ({} rows of {} repeat an earlier one and were left out).",
                self.repeated_rows, self.name
            ));
        }
        s
    }
}

/// The column named `name` exactly, or ignoring case.
fn find_exact(table: &regrex_core::Table, name: &str) -> Option<usize> {
    table
        .names
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
}

/// Finds a numeric column by name, or by name ignoring case.
pub fn column_index(table: &regrex_core::Table, name: &str) -> Result<usize, String> {
    let find = |name: &str| {
        table.names.iter().position(|n| n == name).or_else(|| {
            table
                .names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(name))
        })
    };
    // `vat (EUR)`, as the header writes it, is the column `vat`.
    find(name)
        .or_else(|| {
            let (bare, unit) = regrex_core::units::split_header(name);
            unit.and_then(|_| find(&bare))
        })
        .ok_or_else(|| {
            let guess = crate::own_formula::likely_column(name, &table.names)
                .map(|c| format!("; did you mean {c:?}?"))
                .unwrap_or_default();
            format!(
                "no numeric column named {name:?}{guess} (columns: {})",
                table.names.join(", ")
            )
        })
}

/// Reads `path` (its `sheet`, or table of a database), matches its rows
/// with those of `with` on the columns both files have when it is given,
/// and drops the `ignore`d columns.
pub fn open(
    path: &Path,
    sheet: Option<&str>,
    with: Option<&Path>,
    ignore: &[String],
) -> Result<Opened, String> {
    let opened = open_any(path, sheet, with, ignore)?;
    if opened.loaded.table.columns.is_empty() {
        let loaded = &opened.loaded;
        let others: Vec<&str> = loaded
            .sheets
            .iter()
            .map(String::as_str)
            .filter(|s| Some(*s) != sheet)
            .collect();
        if sheet.is_none() && others.len() > 1 {
            return Err(format!(
                "no numeric columns found in {:?}; choose another sheet or table: {}",
                others[0],
                others[1..].join(", ")
            ));
        }
        return Err("no numeric columns found".into());
    }
    Ok(opened)
}

/// The signature of [`open`] and [`open_any`], for callers that pick one.
pub type OpenFn = fn(&Path, Option<&str>, Option<&Path>, &[String]) -> Result<Opened, String>;

/// Like [`open`], also for a table with no numeric column, which can still
/// be described (its text columns, their roles and relations).
pub fn open_any(
    path: &Path,
    sheet: Option<&str>,
    with: Option<&Path>,
    ignore: &[String],
) -> Result<Opened, String> {
    let mut loaded = load_path(path, sheet).map_err(|e| e.to_string())?;
    let mut joined = None;
    if let Some(other) = with {
        let b = load_path(other, None).map_err(|e| e.to_string())?;
        let name = other.file_stem().map_or_else(
            || "second file".to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        let (both, how) = join(&loaded, &b, &name).map_err(|e| e.to_string())?;
        joined = Some(JoinedJson::new(&other.display().to_string(), &name, &how));
        loaded = both;
    }
    for name in ignore {
        // A text column read as numbers (`id` as `id#num`, a point as
        // `point#x` and `point#y`) is ignored by its own name too.
        let inside: Vec<usize> = (0..loaded.table.names.len())
            .rev()
            .filter(|&c| {
                let n = &loaded.table.names[c];
                n.len() > name.len() + 1
                    && n.is_char_boundary(name.len())
                    && n[..name.len()].eq_ignore_ascii_case(name)
                    && n[name.len()..].starts_with('#')
            })
            .collect();
        if !inside.is_empty() && find_exact(&loaded.table, name).is_none() {
            for c in inside {
                loaded.table.remove_column(c);
            }
            continue;
        }
        // A text column, left out of the numbers already, is ignored
        // without an error: the caller need not know which columns were
        // read as numbers.
        if find_exact(&loaded.table, name).is_none()
            && loaded
                .header
                .iter()
                .any(|h| h.trim().eq_ignore_ascii_case(name.trim()))
        {
            continue;
        }
        let index = column_index(&loaded.table, name).map_err(|_| {
            let header: Vec<String> = loaded.header.iter().map(|h| h.trim().to_string()).collect();
            let guess = crate::own_formula::likely_column(name, &header)
                .map(|c| format!("; did you mean {c:?}?"))
                .unwrap_or_default();
            format!(
                "cannot ignore {name:?}: the table has no column by that name{guess} (columns: {})",
                header.join(", ")
            )
        })?;
        loaded.table.remove_column(index);
    }
    // An ignored column is no category, free text or column read as
    // numbers in the report: it is ignored, and said so.
    if !ignore.is_empty() {
        let is_ignored = |column: &str| {
            let bare = column.split('#').next().unwrap_or(column);
            ignore
                .iter()
                .any(|i| i.eq_ignore_ascii_case(column) || i.eq_ignore_ascii_case(bare))
        };
        loaded.skipped.retain(|c| !is_ignored(c));
        loaded.categories.retain(|c| !is_ignored(c));
        loaded.converted.retain(|(c, _)| !is_ignored(c));
        loaded.ignored = ignore.to_vec();
    }
    // The first sheet is a cover, a summary or a list of customers with an
    // ID: with fewer than the two numeric columns a formula needs, the
    // first sheet that has them is the table (as the web app opens it).
    // Numbers read out of codes (`c12` as `name#num`) don't count.
    let numeric = |l: &Loaded| l.table.names.iter().filter(|n| !n.contains('#')).count();
    if sheet.is_none() && numeric(&loaded) < 2 && loaded.sheets.len() > 1 {
        let mut with_numbers = loaded.sheets[1..].iter().filter_map(|name| {
            open_any(path, Some(name), with, ignore)
                .ok()
                .filter(|o| numeric(&o.loaded) >= 2)
                .map(|o| (name, o))
        });
        if let Some((name, mut found)) = with_numbers.next() {
            found.loaded.sheet_read = Some(name.clone());
            found.loaded.sheet = Some(name.clone());
            return Ok(found);
        }
    }
    if loaded.rows.is_empty() && !loaded.header.is_empty() {
        return Err("the file has column names but no rows of data".into());
    }
    if loaded.sheets.len() > 1 {
        loaded.sheet = match sheet {
            Some(asked) => crate::pick_sheet(&loaded.sheets, asked, "sheet", "the file").ok(),
            None => loaded.sheets.first().cloned(),
        };
    }
    Ok(Opened { loaded, joined })
}

/// Why `path` is not a file to read, said so the caller can fix it: a web
/// address (download it first), a folder (with the files in it that Regrex
/// reads), or a missing file (with a file of a similar name in its folder,
/// `Sales.csv` for `sales.csv`). `None` when `path` is a file, or is `-`.
pub fn not_a_file(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    if path == Path::new("-") || path.is_file() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if ["http://", "https://", "ftp://", "s3://", "gs://"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return Some(format!(
            "{text} is a web address: Regrex reads files on this computer; download it first (for example `curl -sLO {text}`), then read the file"
        ));
    }
    if path.is_dir() {
        return Some(folder_listing(path, path));
    }
    if path.exists() {
        return None;
    }
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let name = path.file_name()?.to_string_lossy().to_string();
    let wanted: Vec<char> = name.to_lowercase().chars().collect();
    let mut close: Vec<(usize, String)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|other| {
            let chars: Vec<char> = other.to_lowercase().chars().collect();
            let d = crate::own_formula::edit_distance(&wanted, &chars);
            (d <= 2.min(wanted.len() / 4 + 1)).then_some((d, other))
        })
        .collect();
    close.sort();
    Some(match close.first() {
        Some((_, other)) => {
            // The folder as it was typed, with `/` or `\`: joined, Windows
            // would write `tests/invoice.csv` as `tests\invoices.csv`.
            let other = match text.strip_suffix(name.as_str()) {
                Some(folder) => format!("{folder}{other}"),
                None if dir == Path::new(".") => other.clone(),
                None => dir.join(other).display().to_string(),
            };
            format!("no such file: {text}; did you mean {other}?")
        }
        None => format!("no such file: {text}"),
    })
}

/// The message for a folder given as a file: the files in it that Regrex
/// can read, so the caller can pick one. `dir` is the folder on disk,
/// `path` as it was given.
pub fn folder_listing(path: &Path, dir: &Path) -> String {
    const READABLE: [&str; 21] = [
        "csv", "tsv", "txt", "tab", "dat", "xlsx", "xlsm", "xls", "xlsb", "ods", "json", "ndjson",
        "jsonl", "geojson", "parquet", "arrow", "feather", "sqlite", "sqlite3", "db", "gz",
    ];
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            name.rsplit_once('.')
                .is_some_and(|(_, ext)| READABLE.contains(&ext.to_ascii_lowercase().as_str()))
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return format!(
            "{} is a folder, with no file Regrex can read in it",
            path.display()
        );
    }
    let more = files.len().saturating_sub(30);
    files.truncate(30);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!(
        "{} is a folder; files Regrex can read in it: {}{more}",
        path.display(),
        files.join(", ")
    )
}

/// Rows in the sample of a quick scan when none is given: 5% of the rows,
/// and at least 2000.
pub fn default_sample(rows: usize) -> usize {
    (rows / 20).max(2000)
}

/// Fails when a `sheet` is given for a file that has none (CSV, JSON,
/// Parquet, Arrow), told by its extension, so that a caller who meant to
/// pick a sheet learns that the whole file is read.
pub fn check_sheet(path: &Path, sheet: Option<&str>) -> Result<(), String> {
    let Some(sheet) = sheet else {
        return Ok(());
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind = match ext.as_str() {
        "csv" | "tsv" | "txt" => "a CSV file",
        "json" | "ndjson" | "jsonl" | "geojson" => "a JSON file",
        "parquet" | "pq" => "a Parquet file",
        "arrow" | "feather" | "arrows" | "ipc" => "an Arrow file",
        _ => return Ok(()),
    };
    // A workbook saved or renamed as `.csv` is read as the workbook it is.
    let mut start = [0u8; 8];
    let read = std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read(&mut f, &mut start))
        .unwrap_or(0);
    if crate::looks_like_workbook(&start[..read]) {
        return Ok(());
    }
    Err(format!(
        "{} is {kind}, which has no sheets (sheet {sheet:?} was given); sheets apply to spreadsheets (.xlsx, .xls, .ods) and tables to SQLite databases",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn opens_two_files_matched_on_shared_columns() {
        let dir = std::env::temp_dir().join(format!("regrex-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = write(&dir, "a.csv", "id,x\n1,10\n2,20\n3,30\n");
        let b = write(&dir, "b.csv", "id,y\n1,5\n3,15\n");
        let o = open(&a, None, Some(&b), &[]).unwrap();
        let j = o.joined.unwrap();
        assert_eq!(j.keys, ["id"]);
        assert_eq!((j.matched_rows, j.rows), (2, 3));
        assert_eq!(j.summary(), "Matched 2 of 3 rows with b on id.");
        assert!(o.loaded.table.names.iter().any(|n| n == "y"));
        let o = open(&a, None, None, &["X".to_string()]).unwrap();
        assert!(o.joined.is_none());
        assert!(!o.loaded.table.names.iter().any(|n| n == "x"));
        assert!(open(&a, None, None, &["nope".to_string()]).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cover_sheet_gives_way_to_the_only_sheet_with_numbers() {
        // Sheets Resum (two lines of text), Dades (the table) and Buida.
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/cover_sheet.xlsx"
        ));
        for opened in [open(path, None, None, &[]), open_any(path, None, None, &[])] {
            let loaded = opened.unwrap().loaded;
            assert_eq!(loaded.sheet_read.as_deref(), Some("Dades"));
            assert_eq!(loaded.rows.len(), 30);
        }
        let asked = open_any(path, Some("resum"), None, &[]).unwrap().loaded;
        assert_eq!(asked.sheet_read, None);
        assert_eq!(asked.sheet.as_deref(), Some("Resum"));
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn a_table_of_ids_gives_way_to_the_next_table_with_numbers() {
        // customers has only an ID for numbers; orders has qty, price and
        // total (the database the web app's tests open).
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/tables.sqlite"
        ));
        let loaded = open(path, None, None, &[]).unwrap().loaded;
        assert_eq!(loaded.sheet_read.as_deref(), Some("orders"));
        // A database's parts are tables (#522).
        assert_eq!(crate::part_words("tables.sqlite"), ("table", "Tables"));
        assert_eq!(crate::part_words("Book.XLSX"), ("sheet", "Sheets"));
    }
}
