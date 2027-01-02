//! The exported formulas compute the same values as Regrex: the SQL runs in
//! SQLite, the Python (when pandas is installed) in a subprocess, on a file
//! with several kinds of formulas (a second formula told apart by a rule,
//! integer division, truncation, a formula per category).

use regrex_core::{scan_detailed, DerivedColumn, ScanConfig};
use regrex_io::export::{export, render, Target};
use std::path::Path;

const FILE: &str = "tests/data/kinds.csv";

fn scanned() -> (regrex_io::Loaded, Vec<DerivedColumn>) {
    let opened = regrex_io::open(Path::new(FILE), None, None, &[]).expect("file opens");
    let derived = scan_detailed(&opened.loaded.table, &ScanConfig::default(), &|_| {}).derived;
    (opened.loaded, derived)
}

/// Rows each formula must reproduce: those of the main formula, and those
/// of a second formula picked out by its rule.
fn rows_to_check(d: &DerivedColumn, n_rows: usize) -> Vec<usize> {
    (0..n_rows)
        .filter(|r| {
            !d.exceptions.contains(r)
                || d.other_formulas()
                    .any(|o| o.split.is_some() && o.rows.contains(r))
        })
        .collect()
}

/// Compares computed columns with the file's, formula by formula. `computed`
/// gives the value of `<column>_regrex` in each row.
fn compare(
    loaded: &regrex_io::Loaded,
    derived: &[DerivedColumn],
    computed: &dyn Fn(&str, usize) -> Option<f64>,
    what: &str,
) {
    let table = &loaded.table;
    let exported = export(loaded, derived, Target::Sql);
    let mut checked = 0;
    for (d, e) in derived.iter().zip(&exported) {
        if e.code.is_none() {
            continue;
        }
        let name = &table.names[d.target];
        let rows = rows_to_check(d, table.n_rows());
        let wrong: Vec<usize> = rows
            .iter()
            .copied()
            .filter(|&r| {
                let actual = table.columns[d.target][r];
                match computed(name, r) {
                    Some(v) => (v - actual).abs() > 1e-6 * actual.abs().max(1.0),
                    None => true,
                }
            })
            .collect();
        // A rule may misclassify a row or two of the second formula.
        assert!(
            wrong.len() * 50 <= rows.len(),
            "{what}: {name} = {} differs on rows {wrong:?}",
            e.code.as_deref().unwrap()
        );
        checked += 1;
    }
    assert!(checked >= 4, "{what}: only {checked} formulas exported");
}

#[test]
fn sql_export_computes_the_same_values_in_sqlite() {
    let (loaded, derived) = scanned();
    let exported = export(&loaded, &derived, Target::Sql);
    let sql = render(&exported, Target::Sql, "kinds");
    let db = rusqlite::Connection::open_in_memory().unwrap();
    add_math_functions(&db);
    let columns: Vec<String> = loaded.header.iter().map(|h| format!("\"{h}\"")).collect();
    db.execute(&format!("CREATE TABLE kinds ({})", columns.join(", ")), [])
        .unwrap();
    let marks = vec!["?"; columns.len()].join(", ");
    for row in &loaded.rows {
        let values: Vec<rusqlite::types::Value> = row
            .iter()
            .map(|cell| match cell.parse::<f64>() {
                Ok(v) => rusqlite::types::Value::Real(v),
                Err(_) => rusqlite::types::Value::Text(cell.to_string()),
            })
            .collect();
        db.execute(
            &format!("INSERT INTO kinds VALUES ({marks})"),
            rusqlite::params_from_iter(values),
        )
        .unwrap();
    }
    let mut statement = db.prepare(&sql).unwrap_or_else(|e| panic!("{e}\n{sql}"));
    let names: Vec<String> = statement.column_names().map(|s| s.to_string()).collect();
    let rows: Vec<Vec<Option<f64>>> = statement
        .query_map([], |row| {
            (0..names.len())
                .map(|i| row.get::<_, Option<f64>>(i).or(Ok(None)))
                .collect()
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let computed = |column: &str, r: usize| {
        let i = names
            .iter()
            .position(|n| *n == format!("{column}_regrex"))?;
        rows[r][i]
    };
    compare(&loaded, &derived, &computed, "SQL");
}

/// The math functions of the sqlite3 shell (and of PostgreSQL and DuckDB),
/// which the SQLite bundled with rusqlite is built without.
fn add_math_functions(db: &rusqlite::Connection) {
    use rusqlite::functions::FunctionFlags;
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    type Unary = fn(f64) -> f64;
    let one: [(&str, Unary); 8] = [
        ("FLOOR", f64::floor),
        ("CEIL", f64::ceil),
        ("TRUNC", f64::trunc),
        ("SQRT", f64::sqrt),
        ("EXP", f64::exp),
        ("LN", f64::ln),
        ("SIN", f64::sin),
        ("COS", f64::cos),
    ];
    for (name, f) in one {
        db.create_scalar_function(name, 1, flags, move |ctx| Ok(f(ctx.get::<f64>(0)?)))
            .unwrap();
    }
    db.create_scalar_function("POWER", 2, flags, |ctx| {
        Ok(ctx.get::<f64>(0)?.powf(ctx.get::<f64>(1)?))
    })
    .unwrap();
}

#[test]
fn python_export_computes_the_same_values_with_pandas() {
    let has_pandas = std::process::Command::new("python3")
        .args(["-c", "import pandas, numpy"])
        .status()
        .is_ok_and(|s| s.success());
    if !has_pandas {
        eprintln!("skipped: python3 with pandas and numpy is not installed");
        return;
    }
    let (loaded, derived) = scanned();
    let code = render(
        &export(&loaded, &derived, Target::Python),
        Target::Python,
        "kinds",
    );
    let script = format!(
        "{code}\nimport pandas as pd, json, sys\ndf = add_regrex_columns(pd.read_csv({FILE:?}))\n\
         out = {{c: [None if pd.isna(v) else float(v) for v in df[c]] for c in df.columns if c.endswith('_regrex')}}\n\
         json.dump(out, sys.stdout)\n"
    );
    let output = std::process::Command::new("python3")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{script}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let computed = |column: &str, r: usize| values[format!("{column}_regrex")][r].as_f64();
    compare(&loaded, &derived, &computed, "Python");
}

#[test]
fn excel_export_names_the_file_columns() {
    let (loaded, derived) = scanned();
    let exported = export(&loaded, &derived, Target::Excel);
    let text = render(&exported, Target::Excel, "kinds");
    // a is column A, b is B, region is C, year is D.
    assert!(text.contains("a_div_3: =ROUND(INT(A2 / 3), 0)"), "{text}");
    assert!(
        text.contains("trunc_b: =TRUNC(ROUND(0.37 * B2, 8), 2)"),
        "{text}"
    );
    assert!(text.contains("C2 = \"north\""), "{text}");
}

#[test]
fn excel_formulas_are_for_the_first_row_below_title_lines() {
    // Two title lines, the header on row 3: the data starts on row 4.
    let mut text = String::from("Sales 2025\n\nqty,price,total\n");
    for i in 0..30u32 {
        let q = 1 + (i * 7) % 11;
        let p = 2.5 + f64::from((i * 13) % 17);
        text.push_str(&format!("{q},{p},{}\n", f64::from(q) * p));
    }
    let loaded = regrex_io::load_bytes("sales.csv", text.as_bytes(), None).unwrap();
    assert_eq!(loaded.lines_above_header, 2);
    let derived = regrex_core::scan(&loaded.table, &regrex_core::ScanConfig::default());
    let code = render(
        &export(&loaded, &derived, Target::Excel),
        Target::Excel,
        "sales",
    );
    assert!(code.starts_with("Formulas for row 4;"), "{code}");
    assert!(
        code.contains("A4 * B4") || code.contains("B4 * A4"),
        "{code}"
    );
}

#[test]
fn a_date_computed_as_a_number_is_written_back_as_a_date() {
    let mut text = String::from("n,day\n");
    for i in 1..=30 {
        text.push_str(&format!("{i},2025-01-{i:02}\n"));
    }
    let loaded = regrex_io::load_bytes("days.csv", text.as_bytes(), None).unwrap();
    let derived = regrex_core::scan(&loaded.table, &regrex_core::ScanConfig::default());
    let day = |target| {
        export(&loaded, &derived, target)
            .into_iter()
            .find(|e| e.column == "day")
            .unwrap()
    };
    let excel = day(Target::Excel);
    assert!(
        excel
            .code
            .as_deref()
            .unwrap()
            .starts_with("DATE(1970, 1, 1) + "),
        "{excel:?}"
    );
    assert!(
        excel.note.as_deref().unwrap().contains("as dates"),
        "{excel:?}"
    );
    assert!(day(Target::Sql).code.is_none());
}

#[test]
fn excel_formulas_name_the_cells_of_a_table_that_starts_at_b2() {
    // A title in B2, a blank row, the header in B4:D4, data from row 5.
    let loaded =
        regrex_io::load_bytes("offset.xlsx", include_bytes!("data/offset.xlsx"), None).unwrap();
    let derived = regrex_core::scan(&loaded.table, &regrex_core::ScanConfig::default());
    let code = render(
        &export(&loaded, &derived, Target::Excel),
        Target::Excel,
        "orders",
    );
    assert!(code.starts_with("Formulas for row 5;"), "{code}");
    assert!(code.contains("B5 * C5"), "{code}");
}

#[test]
fn excel_formulas_skip_an_empty_column_of_the_file() {
    // Column B is empty and left out of the table, but not of the sheet.
    let mut text = String::from("qty,,price,total\n");
    for i in 0..20u32 {
        let (q, p) = (1 + (i * 7) % 11, 2.5 + f64::from((i * 13) % 17));
        text.push_str(&format!("{q},,{p},{}\n", f64::from(q) * p));
    }
    let loaded = regrex_io::load_bytes("gap.csv", text.as_bytes(), None).unwrap();
    let derived = regrex_core::scan(&loaded.table, &regrex_core::ScanConfig::default());
    let code = render(
        &export(&loaded, &derived, Target::Excel),
        Target::Excel,
        "gap",
    );
    assert!(code.contains("A2 * C2"), "{code}");
}

#[test]
fn a_rearranged_formula_is_not_exported_as_a_circular_reference() {
    let mut text = String::from("net,vat,gross\n");
    for i in 0..40u32 {
        let net = 10.0 + f64::from((i * 37) % 97) * 1.37;
        let vat = (net * 0.21 * 100.0).round() / 100.0;
        text.push_str(&format!("{net:.2},{vat:.2},{:.2}\n", net + vat));
    }
    let loaded = regrex_io::load_bytes("sales.csv", text.as_bytes(), None).unwrap();
    let derived = scan_detailed(&loaded.table, &ScanConfig::default(), &|_| {}).derived;
    let exported = export(&loaded, &derived, Target::Excel);
    let columns: Vec<&str> = exported.iter().map(|e| e.column.as_str()).collect();
    // `gross = net + vat` and `vat = 0.21 * net`; not `net = gross - vat`
    // as well, which would point the sheet back at itself.
    assert!(!columns.contains(&"net"), "{columns:?}");
    assert!(columns.contains(&"gross"), "{columns:?}");
}

#[test]
fn excel_durations_are_read_as_minutes() {
    // A column formatted [h]:mm holds days; 26:30 is read as 1590 minutes.
    let loaded = regrex_io::load_bytes(
        "durations.xlsx",
        include_bytes!("data/durations.xlsx"),
        None,
    )
    .unwrap();
    let c = loaded
        .table
        .names
        .iter()
        .position(|n| n == "hours_worked")
        .unwrap();
    assert_eq!(loaded.table.columns[c][0], 150.0);
    assert_eq!(loaded.table.columns[c][2], 1590.0);
}
