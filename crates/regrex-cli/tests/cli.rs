//! Runs the `regrex` binary on sample files.

use std::process::Command;

fn regrex(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_regrex"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("binary runs");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn scan_json(file: &str) -> serde_json::Value {
    let (ok, stdout, stderr) = regrex(&["scan", file, "--ignore", "invoice", "--json"]);
    assert!(ok, "{stderr}");
    serde_json::from_str(&stdout).expect("valid JSON")
}

fn derived<'a>(report: &'a serde_json::Value, column: &str) -> &'a serde_json::Value {
    report["derived"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["column"] == column)
        .unwrap_or_else(|| panic!("{column} not reported"))
}

#[test]
fn scan_csv_finds_formulas_and_exceptions() {
    let report = scan_json("tests/invoices.csv");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["rows"], 60);
    assert_eq!(report["category_columns"][0], "product");
    assert_eq!(report["structure"]["roles"].as_array().unwrap().len(), 8);

    let subtotal = derived(&report, "subtotal");
    assert_eq!(subtotal["formula"], "price * quantity");
    assert_eq!(subtotal["exception_rows"].as_array().unwrap().len(), 0);

    let vat = derived(&report, "vat");
    assert_eq!(vat["formula"], "0.21 * net");
    assert_eq!(vat["exception_rows"], serde_json::json!([42]));
    assert_eq!(vat["exceptions"][0]["actual"], 29.97);
    let why = &vat["exceptions"][0]["diagnosis"];
    assert_eq!(why["kind"], "wrong_constant");
    assert_eq!(why["description"], "used 0.1 instead of 0.21");
    assert_eq!(why["formula"], "0.1 * net");
    // Row 17 has a wrong total. `net = total - vat` only restates it: net
    // has a formula of its own, from the subtotal and the discount (#464).
    let total = derived(&report, "total");
    assert_eq!(total["formula"], "net + vat");
    assert_eq!(total["exception_rows"], serde_json::json!([17]));
    let net = derived(&report, "net");
    assert_eq!(net["formula"], "0.01 * subtotal * (100 - discount_pct)");
    let listed = |c: &str| {
        report["derived"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["column"] == c)
    };
    assert!(!listed("price"));
}

#[test]
fn a_fast_scan_finds_the_simple_formulas() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--ignore",
        "invoice",
        "--depth",
        "fast",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(derived(&report, "vat")["formula"], "0.21 * net");
}

#[test]
fn scan_xlsx_gives_the_same_result() {
    let csv = scan_json("tests/invoices.csv");
    let xlsx = scan_json("tests/invoices.xlsx");
    assert_eq!(csv["derived"], xlsx["derived"]);
    // A workbook saved under a .csv name is still read as a workbook.
    let renamed = std::env::temp_dir().join(format!("regrex-xlsx-as-{}.csv", std::process::id()));
    std::fs::copy("tests/invoices.xlsx", &renamed).unwrap();
    let as_csv = scan_json(renamed.to_str().unwrap());
    assert_eq!(csv["derived"], as_csv["derived"]);
    std::fs::remove_file(&renamed).unwrap();
}

#[test]
fn scan_text_output_is_readable() {
    let (ok, stdout, _) = regrex(&["scan", "tests/invoices.csv", "--columns", "vat"]);
    assert!(ok);
    assert!(stdout.contains("vat = 0.21 * net"), "{stdout}");
    assert!(stdout.contains("59/60 rows"), "{stdout}");
    assert!(
        stdout.contains("exception: row 42 is 29.97, formula gives 62.94"),
        "{stdout}"
    );
}

#[test]
fn fit_one_column() {
    let (ok, stdout, stderr) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "--target",
        "subtotal",
        "--inputs",
        "price,quantity",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["candidates"][0]["formula"], "price * quantity");
}

#[test]
fn helpful_errors() {
    let (ok, _, stderr) = regrex(&["fit", "tests/invoices.csv", "--target", "nope"]);
    assert!(!ok);
    assert!(
        stderr.contains("no numeric column named \"nope\""),
        "{stderr}"
    );
    assert!(stderr.contains("price"), "{stderr}");
    let (ok, _, stderr) = regrex(&["fit", "tests/invoices.csv", "--target", "ttal"]);
    assert!(!ok);
    assert!(stderr.contains("did you mean \"total\"?"), "{stderr}");

    let (ok, _, stderr) = regrex(&["scan", "tests/missing.csv"]);
    assert!(!ok);
    assert!(
        stderr.contains("no such file: tests/missing.csv"),
        "{stderr}"
    );
    // A near name, a folder and a web address each say what to do.
    let (ok, _, stderr) = regrex(&["scan", "tests/invoice.csv"]);
    assert!(!ok);
    // Windows joins the folder and the name with a backslash.
    assert!(
        stderr.contains("did you mean tests/invoices.csv?")
            || stderr.contains("did you mean tests\\invoices.csv?"),
        "{stderr}"
    );
    let (ok, _, stderr) = regrex(&["scan", "tests"]);
    assert!(!ok);
    assert!(
        stderr.contains("tests is a folder; files Regrex can read in it: "),
        "{stderr}"
    );
    let (ok, _, stderr) = regrex(&["scan", "https://example.com/data.csv"]);
    assert!(!ok);
    assert!(stderr.contains("is a web address"), "{stderr}");

    let header_only = std::env::temp_dir().join("regrex-header-only.csv");
    std::fs::write(&header_only, "price,quantity\n").unwrap();
    let (ok, _, stderr) = regrex(&["scan", header_only.to_str().unwrap()]);
    assert!(!ok);
    assert!(stderr.contains("no rows of data"), "{stderr}");
}

#[test]
fn a_sheet_for_a_file_without_sheets_fails() {
    let (ok, _, stderr) = regrex(&["scan", "tests/invoices.csv", "--sheet", "Sheet1"]);
    assert!(!ok);
    assert!(
        stderr.contains("is a CSV file, which has no sheets"),
        "{stderr}"
    );
}

#[test]
fn out_of_range_options_fail_before_reading_the_file() {
    // The file does not exist: the option error must come first, so these
    // never reach the reader.
    for (args, expected) in [
        (
            vec!["scan", "tests/missing.csv", "--max-size", "0"],
            "max size must be from 1 to 9, got 0",
        ),
        (
            vec!["scan", "tests/missing.csv", "--max-size", "1000000000"],
            "max size must be from 1 to 9, got 1000000000",
        ),
        (
            vec!["scan", "tests/missing.csv", "--min-match", "nan"],
            "min match must be from 0 to 1, got NaN",
        ),
        (
            vec!["scan", "tests/missing.csv", "--min-match", "1.5"],
            "min match must be from 0 to 1, got 1.5",
        ),
        (
            vec!["scan", "tests/missing.csv", "--depth", "deepest"],
            "depth must be fast, normal or deep",
        ),
        (
            vec![
                "fit",
                "tests/missing.csv",
                "--target",
                "vat",
                "--results",
                "0",
            ],
            "results must be from 1 to 50, got 0",
        ),
        (
            vec![
                "fit",
                "tests/missing.csv",
                "--target",
                "vat",
                "--max-size",
                "10",
            ],
            "max size must be from 1 to 9, got 10",
        ),
    ] {
        let (ok, _, stderr) = regrex(&args);
        assert!(!ok, "{args:?} unexpectedly succeeded");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert!(!stderr.contains("cannot read"), "{args:?}: {stderr}");
    }
}

#[test]
fn fit_refuses_the_target_as_its_own_input() {
    let (ok, _, stderr) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "--target",
        "vat",
        "--inputs",
        "vat,net",
    ]);
    assert!(!ok);
    assert!(
        stderr.contains("cannot be one of its own inputs"),
        "{stderr}"
    );
}

#[test]
fn fit_drops_repeated_inputs() {
    let (ok, stdout, stderr) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "--target",
        "subtotal",
        "--inputs",
        "price,price,quantity",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["candidates"][0]["formula"], "price * quantity");
}

#[test]
fn fit_refuses_a_category_and_leaves_categories_out_of_the_inputs() {
    let (ok, _, stderr) = regrex(&["fit", "tests/invoices.csv", "-t", "product"]);
    assert!(!ok);
    assert!(stderr.contains("product is text read as"), "{stderr}");
    assert!(
        stderr.contains("no rule on other columns sets it"),
        "{stderr}"
    );

    let (ok, stdout, stderr) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "-t",
        "vat",
        "--ignore",
        "invoice",
        "--json",
        "--results",
        "1",
    ]);
    assert!(ok, "{stderr}");
    let r: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let inputs: Vec<&str> = r["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(!inputs.contains(&"product"), "{inputs:?}");

    let (ok, _, stderr) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "-t",
        "vat",
        "--inputs",
        "product,net",
    ]);
    assert!(!ok);
    assert!(stderr.contains("cannot be an input"), "{stderr}");
}

#[test]
fn scan_mermaid_diagram() {
    let (ok, stdout, _) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--columns",
        "subtotal",
        "--mermaid",
    ]);
    assert!(ok);
    assert!(stdout.starts_with("```mermaid\nflowchart LR\n"), "{stdout}");
    assert!(
        stdout.contains("-->|\"subtotal = price * quantity\"|"),
        "{stdout}"
    );
}

#[test]
fn scan_some_columns_by_any_case_and_says_why_one_is_not_searched() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--columns",
        "VAT,Product",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let r: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(derived(&r, "vat")["formula"], "0.21 * net");
    assert_eq!(r["not_searched"][0]["column"], "product");
    assert_eq!(r["not_searched"][0]["reason"], "category");

    let (ok, stdout, stderr) = regrex(&["scan", "tests/invoices.csv", "--columns", "product"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("Not searched: product is text read as"),
        "{stdout}"
    );
}

#[test]
fn mcp_server_over_stdio() {
    use std::io::Write;
    use std::process::Stdio;

    let mut child = Command::new(env!("CARGO_BIN_EXE_regrex"))
        .arg("mcp")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("binary runs");
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"scan_dataset","arguments":{"path":"tests/invoices.csv","ignore":["invoice"],"columns":["vat"]}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"check_formula","arguments":{"path":"tests/invoices.csv","target":"vat","formula":"0.21 * net"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"describe_table","arguments":{"path":"tests/invoices.csv"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"scan_dataset","arguments":{"path":"tests/invoices.csv","ignore":["invoice"],"quick":true,"sample":20,"max_size":3,"format":"agent"}}}"#,
    ];
    {
        let mut stdin = child.stdin.take().unwrap();
        for r in requests {
            writeln!(stdin, "{r}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let responses: Vec<serde_json::Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).expect("one JSON message per line"))
        .collect();
    assert_eq!(responses.len(), 5, "the notification gets no response");
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");

    let scan = &responses[1]["result"]["structuredContent"];
    assert_eq!(derived(scan, "vat")["formula"], "0.21 * net");

    let check = &responses[2]["result"]["structuredContent"];
    assert_eq!(check["exception_rows"], serde_json::json!([42]));
    assert_eq!(check["checked_rows"], 60);

    let described = &responses[3]["result"]["structuredContent"];
    assert_eq!(described["rows"], 60);
    assert_eq!(described["structure"]["order"], "invoice");
    assert!(described.get("derived").is_none(), "nothing is searched");

    let quick = &responses[4]["result"]["structuredContent"];
    assert_eq!(quick["quick"]["sample_rows"], 20);
    assert!(quick["structure"]["roles"].as_array().unwrap().len() >= 8);
    assert!(quick["found"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["formula"] == "price * quantity"));
}

#[test]
fn describe_tells_what_each_column_holds() {
    let (ok, stdout, stderr) = regrex(&["describe", "tests/invoices.csv"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("60 rows, 9 columns"), "{stdout}");
    assert!(stdout.contains("Rows in order of invoice."), "{stdout}");
    assert!(stdout.contains("product       code"), "{stdout}");
    let (ok, stdout, _) = regrex(&["describe", "tests/invoices.csv", "--json"]);
    assert!(ok);
    let d: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(d["describe_schema_version"], 1);
    assert_eq!(d["columns"][1]["kind"], "text");
}

#[test]
fn describe_a_constant_column_says_one_value() {
    let dir = std::env::temp_dir().join("regrex-describe-constant");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("c.csv");
    let mut text = String::from("a,b,qty\n");
    for i in 0..8 {
        text.push_str(&format!("{i},{},3\n", i * 2));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["describe", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("1 value, 3\n"), "{stdout}");
    assert!(!stdout.contains("3 to 3"), "{stdout}");
}

#[test]
fn scan_finds_two_formulas_and_the_rule() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/tax_change.csv",
        "--ignore",
        "invoice",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let vat = derived(&report, "vat");
    assert_eq!(vat["formula"], "0.21 * net");
    assert_eq!(vat["matched_rows"], 36);
    let other = &vat["other"];
    assert_eq!(other["formula"], "0.1 * net");
    assert_eq!(other["rows"].as_array().unwrap().len(), 24);
    assert_eq!(other["split"]["rule"], "year >= 2023");
    assert_eq!(vat["exceptions"][0]["diagnosis"]["kind"], "other_formula");

    let (_, text, _) = regrex(&["scan", "tests/tax_change.csv", "--ignore", "invoice"]);
    assert!(
        text.contains("other rows: 0.1 * net (24 rows, where year >= 2023)"),
        "{text}"
    );
}

#[test]
fn scan_reads_times_units_flags_and_missing_markers() {
    let (ok, stdout, stderr) = regrex(&["scan", "tests/trains.csv", "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["skipped_columns"], serde_json::json!(["train"]));
    let converted = report["converted_columns"].as_array().unwrap();
    let read_as = |column: &str| {
        converted
            .iter()
            .find(|c| c["column"] == column)
            .map(|c| c["read_as"].as_str().unwrap().to_string())
    };
    assert_eq!(read_as("departure").as_deref(), Some("times as minutes"));
    assert_eq!(read_as("distance").as_deref(), Some("numbers in km"));
    assert_eq!(read_as("late").as_deref(), Some("true/false as 1/0"));
    let delay = derived(&report, "delay_min");
    assert_eq!(delay["formula"], "actual_arrival - arrival");
    // Two cancelled trains have `-` and `NA` instead of times and delays.
    assert_eq!(delay["checked_rows"], 58);
}

#[test]
fn scan_lists_copies_of_other_columns_apart() {
    let mut csv = String::from("train,serial0,serial1,km,m,price,qty,total\n");
    for i in 1..=30 {
        let serial = 7000 + 4 * ((i * 7) % 23);
        let km = 1.5 + 0.25 * ((i * 11) % 31) as f64;
        let (price, qty) = (2 + (i * 5) % 9, 1 + (i * 3) % 7);
        csv += &format!(
            "{serial},{serial},{},{km},{},{price},{qty},{}\n",
            serial + 1,
            1000.0 * km,
            price * qty
        );
    }
    let path = std::env::temp_dir().join("regrex-copies-test.csv");
    std::fs::write(&path, csv).unwrap();
    let file = path.to_str().unwrap();

    let (ok, stdout, stderr) = regrex(&["scan", file, "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(derived(&report, "serial0")["copy_of"], "train");
    assert_eq!(derived(&report, "serial1")["formula"], "train + 1");
    assert_eq!(derived(&report, "m")["copy_of"], "km");
    assert_eq!(derived(&report, "total")["formula"], "price * qty");
    assert_eq!(
        derived(&report, "total")["copy_of"],
        serde_json::Value::Null
    );

    let (ok, stdout, stderr) = regrex(&["scan", file]);
    assert!(ok, "{stderr}");
    let copies = stdout
        .split("Copies of other columns:")
        .nth(1)
        .expect(&stdout);
    assert!(
        copies.contains("train = serial0, serial1 = train + 1"),
        "{stdout}"
    );
    assert!(copies.contains("m = 1000 * km"), "{stdout}");
}

#[test]
fn scan_json_lists_the_inputs_tried_for_columns_without_formula() {
    let (ok, stdout, stderr) = regrex(&["scan", "tests/trains.csv", "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let missing = report["not_found"].as_array().unwrap();
    let distance = missing
        .iter()
        .find(|m| m["column"] == "distance")
        .expect("distance has no formula");
    let tried = distance["inputs_tried"].as_array().unwrap();
    assert!(!tried.is_empty() && tried.len() <= 6, "{tried:?}");
    assert!(!tried.iter().any(|c| c == "distance"));
    // Derived columns are not listed.
    assert!(missing.iter().all(|m| m["column"] != "delay_min"));
}

/// `vat = 0.21 * net` on 36 rows and `net * qty / 50` on 24 that no column
/// tells apart: no formula is reported, both are near misses.
#[test]
fn scan_keeps_the_formulas_it_came_close_to() {
    let (ok, stdout, stderr) = regrex(&["scan", "tests/two_rules.csv", "--json", "--verbose"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["derived"].as_array().unwrap().len(), 0);
    let misses = report["near_misses"].as_array().unwrap();
    let vat = misses
        .iter()
        .find(|m| m["formula"] == "0.21 * net")
        .expect("0.21 * net kept");
    assert_eq!(vat["column"], "vat");
    assert_eq!(vat["reason"], "coverage");
    assert_eq!(vat["matched_rows"], 36);
    assert_eq!(vat["missed_count"], 24);
    assert_eq!(vat["missed_rows"][0], 3);
    let other = misses
        .iter()
        .find(|m| m["formula"] == "0.02 * net * qty")
        .expect("second formula kept");
    assert_eq!(other["reason"], "no_split_rule");
    // --verbose tells what each search does, on stderr.
    assert!(
        stderr.contains("vat: searching 60 rows with net, qty"),
        "{stderr}"
    );
    assert!(
        stderr.contains("vat: best so far 0.21 * net (36/60 rows)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("vat: no formula, 2 near misses"),
        "{stderr}"
    );

    let (_, text, _) = regrex(&["scan", "tests/two_rules.csv"]);
    assert!(
        text.contains("Almost (not reported, worth a look):"),
        "{text}"
    );
    assert!(
        text.contains("vat = 0.21 * net   holds on 60% of the rows, 90% needed"),
        "{text}"
    );
}

#[test]
fn scan_agent_report_is_compact_and_complete() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--ignore",
        "invoice",
        "--agent",
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout.trim().lines().count(), 1, "one line of JSON");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["agent_schema_version"], 1);
    let column = |name: &str| {
        report["columns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("{name} listed"))
            .clone()
    };
    let product = column("product");
    assert_eq!(product["kind"], "text");
    assert_eq!(product["not_searched"], "text");
    assert_eq!(column("vat")["kind"], "number");
    let vat = report["found"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "vat")
        .expect("vat found");
    assert_eq!(vat["formula"], "0.21 * net");
    assert_eq!(vat["known"], "tax_amount");
    assert_eq!(vat["wrong_count"], 1);
    assert_eq!(vat["wrong"][0]["row"], 42);
    assert_eq!(vat["wrong"][0]["likely"], "used 0.1 instead of 0.21");
    assert!(vat["max_error"].as_f64().unwrap() <= 0.005 + 1e-9);
    assert!(report["notes"].as_array().unwrap().len() >= 3);
}

#[test]
fn a_quick_scan_searches_a_sample_and_confirms_on_all_rows() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--ignore",
        "invoice",
        "--json",
        "--quick",
        "--sample",
        "20",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["quick"]["sample_rows"], 20);
    assert_eq!(report["quick"]["max_broken_share"], 0.15);
    assert_eq!(derived(&report, "subtotal")["formula"], "price * quantity");
    assert_eq!(derived(&report, "subtotal")["checked_rows"], 60);
    assert!(
        stderr.contains("provisional: subtotal = price * quantity"),
        "{stderr}"
    );
    assert!(
        stderr.contains("confirmed: subtotal = price * quantity"),
        "{stderr}"
    );
}

#[test]
fn with_a_second_file_matched_on_shared_columns() {
    let dir = std::env::temp_dir().join(format!("regrex-with-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut a, mut b) = (
        String::from("line,pk,design\n"),
        String::from("pk,line,measured\n"),
    );
    for i in 0..60 {
        let line = ["L1", "L2"][i % 2];
        let design = ((i * 37) % 23) as f64 * 1.5 + 0.25;
        a += &format!("{line},{i}.0,{design}\n");
        // The second file lists the rows in another order.
        let j = 59 - i;
        let line_j = ["L1", "L2"][j % 2];
        let design_j = ((j * 37) % 23) as f64 * 1.5 + 0.25;
        b += &format!("{j},{line_j},{}\n", 2.0 * design_j + 1.0);
    }
    let (fa, fb) = (dir.join("design.csv"), dir.join("measured.csv"));
    std::fs::write(&fa, a).unwrap();
    std::fs::write(&fb, b).unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        fa.to_str().unwrap(),
        "--with",
        fb.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("Matched 60 of 60 rows with measured on line, pk."),
        "{stderr}"
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["joined"]["keys"], serde_json::json!(["line", "pk"]));
    assert_eq!(report["joined"]["matched_rows"], 60);
    let formulas: Vec<String> = report["derived"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| format!("{} = {}", d["column"], d["formula"]))
        .collect();
    assert!(
        formulas
            .iter()
            .any(|f| f.contains("measured") && f.contains("design")),
        "{formulas:?}"
    );
}

#[test]
fn check_a_saved_report_on_a_new_file() {
    let (ok, saved, stderr) = regrex(&["scan", "tests/invoices.csv", "--json"]);
    assert!(ok, "{stderr}");
    let path = std::env::temp_dir().join(format!("regrex-saved-{}.json", std::process::id()));
    std::fs::write(&path, saved).unwrap();
    let report = path.to_str().unwrap();

    let (ok, stdout, stderr) =
        regrex(&["check", "tests/invoices.csv", "--report", report, "--json"]);
    assert!(ok, "{stderr}");
    let r: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let checks = r["checks"].as_array().unwrap();
    assert!(!checks.is_empty());
    assert!(checks.iter().all(|c| c["status"] == "holds"), "{stdout}");
    assert!(checks.iter().all(|c| c.get("outside_range").is_none()));

    // The same rules on a file where VAT changed: vat no longer holds.
    let (ok, stdout, stderr) = regrex(&["check", "tests/tax_change.csv", "--report", report]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("vat = 0.21 * net"), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|l| l.contains("vat = 0.21 * net") && !l.trim_start().starts_with("holds")),
        "{stdout}"
    );

    // A renamed column: the columns new in the file are named.
    let renamed = std::env::temp_dir().join(format!("regrex-renamed-{}.csv", std::process::id()));
    let text = std::fs::read_to_string("tests/invoices.csv").unwrap();
    let (head, rest) = text.split_once('\n').unwrap();
    std::fs::write(&renamed, format!("{}\n{rest}", head.replace("vat", "tax"))).unwrap();
    let (ok, stdout, stderr) = regrex(&["check", renamed.to_str().unwrap(), "--report", report]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("no numeric column \"vat\"; columns new in this file: tax"),
        "{stdout}"
    );
    std::fs::remove_file(&renamed).unwrap();

    let (ok, _, stderr) = regrex(&[
        "check",
        "tests/invoices.csv",
        "--report",
        "tests/invoices.csv",
    ]);
    assert!(!ok);
    assert!(stderr.contains("not JSON"), "{stderr}");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn scan_tolerance_is_checked() {
    let (ok, _, stderr) = regrex(&["scan", "tests/invoices.csv", "--tolerance", "2"]);
    assert!(!ok);
    assert!(stderr.contains("tolerance"), "{stderr}");
}

#[test]
fn formulas_report_the_range_they_were_checked_on() {
    let report = scan_json("tests/invoices.csv");
    // Row 42 breaks `vat = 0.21 * net`, so its values do not count.
    assert_eq!(
        derived(&report, "vat")["checked_range"],
        serde_json::json!([
            { "column": "net", "min": 2.38, "max": 799.2 },
            { "column": "vat", "min": 0.5, "max": 167.83 },
        ])
    );

    // A new invoice far above the others is flagged when the saved formulas
    // are checked on it, even though it follows them.
    let saved = serde_json::to_string(&report).unwrap();
    let dir = std::env::temp_dir();
    let id = std::process::id();
    let report_path = dir.join(format!("regrex-range-{id}.json"));
    std::fs::write(&report_path, saved).unwrap();
    let mut csv = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/invoices.csv"),
    )
    .unwrap();
    csv.push_str("9999,Big,500,4,0,2000,2000,420,2420\n");
    let csv_path = dir.join(format!("regrex-range-{id}.csv"));
    std::fs::write(&csv_path, csv).unwrap();

    let (ok, stdout, stderr) = regrex(&[
        "check",
        csv_path.to_str().unwrap(),
        "--report",
        report_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let r: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let vat = r["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["column"] == "vat")
        .unwrap();
    assert_eq!(vat["status"], "holds");
    assert_eq!(vat["outside_range"], serde_json::json!([61]));
    std::fs::remove_file(&report_path).unwrap();
    std::fs::remove_file(&csv_path).unwrap();
}

#[test]
fn products_with_an_on_off_column_are_said_as_conditions() {
    let (ok, stdout, stderr) = regrex(&["scan", "tests/flags.csv", "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let heat = derived(&report, "heat");
    assert_eq!(heat["formula"], "2.5 * brake_on * speed");
    assert_eq!(
        heat["when"],
        serde_json::json!({ "column": "brake_on", "formula": "2.5 * speed" })
    );
    // Not a cutting speed with pi = 2.5.
    assert!(heat["known"].is_null());
    assert_eq!(
        derived(&report, "lamp")["when"],
        serde_json::json!({ "column": "light_on", "formula": "1 + track_code" })
    );

    let (ok, stdout, stderr) = regrex(&["scan", "tests/flags.csv"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("that is: 1 + track_code when light_on = 1, else 0"),
        "{stdout}"
    );
    // Formulas without such a column have no `when`.
    let invoices = scan_json("tests/invoices.csv");
    assert!(derived(&invoices, "vat").get("when").is_none());
}

#[test]
fn time_limit_reports_the_columns_not_searched_to_the_end() {
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/trains.csv",
        "--json",
        "--time-limit",
        "0.001",
    ]);
    assert!(ok, "a partial scan still succeeds: {stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["partial"]["reason"], "time_limit");
    assert!(!report["partial"]["not_searched"]
        .as_array()
        .unwrap()
        .is_empty());

    let (ok, stdout, _) = regrex(&[
        "scan",
        "tests/trains.csv",
        "--agent",
        "--time-limit",
        "0.001",
    ]);
    assert!(ok);
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(report["partial"]["reason"], "time_limit");

    let (ok, stdout, _) = regrex(&["scan", "tests/trains.csv", "--time-limit", "0.001"]);
    assert!(ok);
    assert!(stdout.contains("Time limit reached"), "{stdout}");

    let (ok, stdout, _) = regrex(&[
        "fit",
        "tests/invoices.csv",
        "-t",
        "total",
        "--time-limit",
        "0.001",
    ]);
    assert!(ok);
    assert!(stdout.contains("Time limit reached"), "{stdout}");
}

#[test]
fn a_finished_scan_has_no_partial_note_and_no_progress_when_piped() {
    let (ok, stdout, stderr) = regrex(&["scan", "tests/invoices.csv", "--ignore", "invoice"]);
    assert!(ok, "{stderr}");
    assert!(!stdout.contains("Time limit"), "{stdout}");
    assert!(!stderr.contains("columns done"), "{stderr}");
    assert!(scan_json("tests/invoices.csv").get("partial").is_none());

    for bad in ["0", "-1", "soon"] {
        let (ok, _, stderr) = regrex(&["scan", "tests/invoices.csv", "--time-limit", bad]);
        assert!(!ok, "--time-limit {bad} must fail: {stderr}");
    }
}

/// `invoices.csv` with the `total` of two rows emptied and one `vat` made
/// wrong, in a fresh temporary folder.
fn damaged_invoices(name: &str) -> (std::path::PathBuf, Vec<Vec<String>>) {
    let dir = std::env::temp_dir().join(format!("regrex-fill-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/invoices.csv"),
    )
    .unwrap();
    let original: Vec<Vec<String>> = text
        .lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect();
    let mut damaged = original.clone();
    damaged[3][8].clear();
    damaged[20][8].clear();
    damaged[10][7] = "99.99".into();
    let body: Vec<String> = damaged.iter().map(|r| r.join(",")).collect();
    let path = dir.join("invoices.csv");
    std::fs::write(&path, body.join("\n") + "\n").unwrap();
    (path, original)
}

#[test]
fn fill_repairs_missing_cells_and_flags_wrong_ones() {
    let (path, original) = damaged_invoices("plain");
    let out = path.with_file_name("filled.csv");
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--ignore",
        "invoice",
        "--flag",
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("total = "), "{stdout}");
    assert!(stdout.contains("2 filled"), "{stdout}");
    let filled = std::fs::read_to_string(&out).unwrap();
    let rows: Vec<Vec<&str>> = filled.lines().map(|l| l.split(',').collect()).collect();
    let flag = rows[0].iter().position(|h| *h == "total_regrex").unwrap();
    let vat_flag = rows[0].iter().position(|h| *h == "vat_regrex").unwrap();
    for r in [3, 20] {
        assert_eq!(rows[r][8], original[r][8], "row {r}: {filled}");
        assert_eq!(rows[r][flag], "filled");
    }
    assert_eq!(rows[10][7], "99.99", "kept without --overwrite");
    assert_eq!(rows[10][vat_flag], "breaks");

    // Scanning the damaged file finds `vat = total - net` and `total = net +
    // vat`, which both break on the wrong row: --overwrite cannot tell the
    // wrong cell and leaves it. To stdout, summary on stderr.
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--ignore",
        "invoice",
        "--overwrite",
    ]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("not replaced"), "{stderr}");
    let rows: Vec<Vec<&str>> = stdout.lines().map(|l| l.split(',').collect()).collect();
    assert_eq!(rows[0].len(), original[0].len(), "no flag columns");
    assert_eq!(rows[10][7], "99.99");
    assert_eq!(rows[3][8], original[3][8]);
}

#[test]
fn fill_solves_a_formula_for_an_input_with_empty_cells() {
    // The scan gives `total = units * price * (1 - discount)` (the
    // discount of 3 values is an input, #436), which fills the empty
    // totals.
    let dir = std::env::temp_dir().join("regrex-fill-solve");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sales.csv");
    let mut text = String::from("units,price,discount,total\n");
    let mut expected = Vec::new();
    for i in 0..40u32 {
        let units = 1 + (i * 7) % 19;
        let price = 5.0 + f64::from((i * 37) % 97) * 0.55;
        let discount = [0.0, 0.05, 0.1][(i % 3) as usize];
        let total = (f64::from(units) * price * (1.0 - discount) * 100.0).round() / 100.0;
        if i % 9 == 4 {
            text.push_str(&format!("{units},{price:.2},{discount},\n"));
            expected.push(format!("{total:.2}"));
        } else {
            text.push_str(&format!("{units},{price:.2},{discount},{total:.2}\n"));
        }
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap(), "--flag"]);
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("total = units * price * (1 - discount): 4 filled"),
        "{stderr}"
    );
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains("total = units * price * (1 - discount)")
            && scan.contains("also: discount = 1 - total / (units * price)"),
        "{scan}"
    );
    let rows: Vec<Vec<&str>> = stdout.lines().map(|l| l.split(',').collect()).collect();
    let flag = rows[0].iter().position(|h| *h == "total_regrex").unwrap();
    let filled: Vec<f64> = rows[1..]
        .iter()
        .filter(|r| r[flag] == "filled")
        .map(|r| r[3].parse().unwrap())
        .collect();
    assert_eq!(filled.len(), expected.len());
    // A total at half a cent may round either way and still give the
    // discount back.
    for (got, want) in filled.iter().zip(&expected) {
        let want: f64 = want.parse().unwrap();
        assert!((got - want).abs() < 0.011, "{got} vs {want}");
    }
}

#[test]
fn fit_writes_a_sixtieth_as_a_division() {
    let dir = std::env::temp_dir().join("regrex-fit-sixtieth");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trips.csv");
    let mut text = String::from("speed,time,distance\n");
    for i in 0..50u32 {
        let (v, t) = (20 + (i * 37) % 100, 5 + (i * 53) % 170);
        let d = f64::from(v * t) / 60.0;
        text.push_str(&format!("{v},{t},{d:.2}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fit", path.to_str().unwrap(), "--target", "distance"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("distance = speed * time / 60"), "{stdout}");
}

#[test]
fn fit_writes_round_constants_and_divisions() {
    // bmi rounded to 0.1 fits 10003 * weight * height^(-2); the report
    // writes 10000 * weight / height^2, and leaves out the label counter.
    let dir = std::env::temp_dir().join("regrex-fit-bmi");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bmi.csv");
    let mut text = String::from("name,weight,height,bmi\n");
    for i in 0..50u32 {
        let (w, h) = (45.0 + f64::from((i * 37) % 65), 150 + (i * 53) % 50);
        let b = w / (f64::from(h) / 100.0).powi(2);
        text.push_str(&format!("p{i},{w},{h},{b:.1}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fit", path.to_str().unwrap(), "--target", "bmi"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("bmi = 10000 * weight / height^2"),
        "{stdout}"
    );
    assert!(stdout.contains("bmi from weight, height "), "{stdout}");
}

#[test]
fn fill_says_how_to_fill_a_doubtful_formula() {
    let dir = std::env::temp_dir().join("regrex-fill-doubtful");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("small.csv");
    std::fs::write(&path, "a,b,c\n1.5,2,3\n2.5,3,\n4,1.5,6\n3,3,9\n2,2.5,5\n").unwrap();
    let (ok, _, stderr) = regrex(&["fill", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("(a minimum confidence of doubtful fills it)"),
        "{stderr}"
    );
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--min-confidence",
        "doubtful",
    ]);
    assert!(ok, "{stderr}");
    // Nothing in c is rounded: 2.5 * 3 is 7.5, not 8 (#556).
    assert!(stdout.contains("2.5,3,7.5"), "{stdout}");
}

#[test]
fn a_copy_in_other_units_is_named() {
    // kelvin = celsius + 273.15 is a copy of celsius, named as a
    // conversion (#583).
    let dir = std::env::temp_dir().join("regrex-copy-units");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("temps.csv");
    let mut text = String::from("city,celsius,kelvin\n");
    for i in 0..40 {
        let c = -20.0 + f64::from(i * 37 % 60) + 0.1 * f64::from(i % 10);
        text.push_str(&format!("c{i},{c:.1},{:.2}\n", c + 273.15));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("kelvin = celsius + 273.15"), "{stdout}");
    assert!(
        stdout.contains("kelvin: known formula: Celsius to kelvin"),
        "{stdout}"
    );
}

#[test]
fn overtime_pay_has_no_library_name() {
    // max(hours * rate, ...) is not "Gross pay (hours × rate)" (#605).
    let dir = std::env::temp_dir().join("regrex-overtime");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hours.csv");
    let mut text = String::from("hours,rate,pay\n");
    for i in 0..60u32 {
        let h = f64::from([20, 30, 35, 38, 40, 42, 45, 48, 50][(i % 9) as usize]);
        let r = [12.5, 15.0, 18.0, 22.0][(i * 7 % 4) as usize];
        let p = r * h.min(40.0) + 1.5 * r * (h - 40.0).max(0.0);
        text.push_str(&format!("{h},{r},{p:.2}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("pay = max("), "{stdout}");
    assert!(!stdout.contains("Gross pay"), "{stdout}");
}

#[test]
fn a_rule_from_a_scan_is_found_and_checked() {
    // late = yes when delivered > due, with whole days (#607), and the
    // rule checked as the scan writes it (#610).
    let dir = std::env::temp_dir().join("regrex-late");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("late.csv");
    let mut text = String::from("due,delivered,late\n");
    for i in 0..120u32 {
        let due = 1 + i * 7 % 29;
        let done = due + i * 3 % 11 - 5;
        let late = if done > due { "yes" } else { "no" };
        text.push_str(&format!("{due},{done},{late}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", file]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("late = yes when delivered > due, else no"),
        "{stdout}"
    );
    let rule = "late = yes when delivered > due, else no";
    let (ok, stdout, stderr) = regrex(&["check", file, "--formula", rule]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains(&format!("{rule}   120/120 rows")),
        "{stdout}"
    );
    let (ok, stdout, stderr) = regrex(&["check", file, "--formula", &rule.replace('>', ">=")]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("breaks on row"), "{stdout}");
    // and says what the rows that break it hold (#639).
    assert!(
        stdout.contains(", the rule says yes (delivered = "),
        "{stdout}"
    );
    // fit on the category gives its rule (#623).
    let (ok, _, stderr) = regrex(&["fit", file, "-t", "late"]);
    assert!(!ok);
    assert!(stderr.contains(&format!("{rule} (check it")), "{stderr}");
}

#[test]
fn fill_gives_a_grade_from_its_rule() {
    // grade from total, after total is filled from its formula (#612).
    let dir = std::env::temp_dir().join("regrex-grades");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("grades.csv");
    let mut text = String::from("hw,exam,total,grade\n");
    for i in 0..150u32 {
        let hw = 40 + i * 7 % 61;
        let exam = 35 + i * 13 % 66;
        let total = (f64::from(hw) + f64::from(exam)) / 2.0;
        let grade = match total {
            t if t >= 80.0 => "A",
            t if t >= 65.0 => "B",
            t if t >= 50.0 => "C",
            _ => "F",
        };
        match i {
            10 => text.push_str(&format!("{hw},{exam},,\n")),
            20 => text.push_str(&format!("{hw},{exam},{total:.1},\n")),
            _ => text.push_str(&format!("{hw},{exam},{total:.1},{grade}\n")),
        }
    }
    std::fs::write(&path, text).unwrap();
    let out = dir.join("filled.csv");
    let (ok, stdout, stderr) =
        regrex(&["fill", path.to_str().unwrap(), "-o", out.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("grade = "), "{stdout}");
    assert!(stdout.contains(": 2 filled"), "{stdout}");
    let filled = std::fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = filled.lines().collect();
    // Row 11 has neither total nor grade: both are filled.
    assert!(!lines[11].ends_with(','), "{}", lines[11]);
    assert!(!lines[21].ends_with(','), "{}", lines[21]);
}

#[test]
fn fill_uses_a_rule_then_the_formulas_it_feeds() {
    // shipping from its rule, then total = subtotal + shipping (#612).
    let dir = std::env::temp_dir().join("regrex-shipping");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ship.csv");
    let mut text = String::from("subtotal,shipping,total\n");
    for i in 0..120u32 {
        let sub = f64::from(500 + i * 937 % 11_000) / 100.0;
        let ship = if sub >= 50.0 { 0.0 } else { 4.99 };
        if i == 7 {
            text.push_str(&format!("{sub:.2},,\n"));
        } else {
            text.push_str(&format!("{sub:.2},{ship},{:.2}\n", sub + ship));
        }
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    let row = stdout.lines().nth(8).unwrap();
    assert!(!row.ends_with(','), "{row}\n{stderr}");
    assert!(
        stderr.contains("total = subtotal + shipping: 1 filled"),
        "{stderr}"
    );
    // fit gives the rule, not only a smooth step (#630).
    let (ok, stdout, stderr) = regrex(&[
        "fit",
        path.to_str().unwrap(),
        "-t",
        "shipping",
        "--inputs",
        "subtotal",
        "--time-limit",
        "5",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("Set by a rule: shipping = 4.99 when subtotal < 50, else 0   119/119 rows"),
        "{stdout}"
    );
}

#[test]
fn fill_gives_a_text_column_set_by_another() {
    // region = set by country: an empty region from the other rows of its
    // country (#634).
    let dir = std::env::temp_dir().join("regrex-region");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orders.csv");
    let countries = [
        ("ES", "EU"),
        ("FR", "EU"),
        ("DE", "EU"),
        ("IT", "EU"),
        ("US", "NA"),
        ("CA", "NA"),
        ("MX", "NA"),
        ("JP", "AS"),
        ("CN", "AS"),
        ("IN", "AS"),
        ("BR", "SA"),
        ("AR", "SA"),
        ("CL", "SA"),
    ];
    let mut text = String::from("order,country,amount,region\n");
    for i in 0..200usize {
        let (c, r) = countries[i * 7 % 13];
        let r = if i == 3 { "" } else { r };
        text.push_str(&format!("{i},{c},{},{r}\n", 10 + i * 13 % 90));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains("region = set by country: 1 filled"),
        "{stderr}"
    );
    let (_, want) = countries[3 * 7 % 13];
    assert!(stdout.lines().nth(4).unwrap().ends_with(want), "{stdout}");
}

#[test]
fn fitted_constants_are_rounded_together() {
    // 0.9 * 42.95 = 38.655 rounds to 38.66: only -0.1 and 10 together
    // match that row, where the fit gave -0.10003 and 9.997 (#552).
    let (ok, stdout, stderr) = regrex(&["scan", "tests/member_discount.csv"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("paid = -0.1 * price * (member - 10)   60/60 rows"),
        "{stdout}"
    );
    assert!(
        stdout.contains("that is: 0.9 * price when member = 1, else price"),
        "{stdout}"
    );
}

#[test]
fn a_relation_is_shown_in_its_well_known_form() {
    // `w = bmi * h^2` is simpler to write, but `bmi = w / h^2` is the body
    // mass index (#549).
    let dir = std::env::temp_dir().join("regrex-shown-bmi");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bmi.csv");
    let mut text = String::from("w,h,bmi\n");
    for (w, h) in [
        (50.0, 1.6),
        (62.0, 1.72),
        (71.0, 1.75),
        (83.0, 1.81),
        (95.0, 1.9),
        (58.0, 1.66),
        (77.0, 1.7),
    ] {
        text.push_str(&format!("{w},{h},{}\n", w / (h * h)));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("bmi = w / h^2"), "{stdout}");
    assert!(
        stdout.contains("known formula: Body mass index"),
        "{stdout}"
    );
    assert!(stdout.contains("also: w = bmi * h^2"), "{stdout}");
}

#[test]
fn fill_leaves_a_row_with_extra_cells_as_it_is() {
    // Row 3 has an unquoted thousands comma: its cells moved, so fill
    // leaves it as read, and the flag column still lines up (#510).
    let dir = std::env::temp_dir().join("regrex-fill-extra");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("lines.csv");
    let mut text = String::from("qty,price,total\n");
    for i in 0..50u32 {
        let (q, p) = (1 + (i * 7) % 30, 2 + (i * 13) % 40);
        match i {
            2 => text.push_str(&format!("{q},{p},1,{}\n", q * p)),
            5 => text.push_str(&format!("{q},{p}\n")),
            _ => text.push_str(&format!("{q},{p},{}\n", q * p)),
        }
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap(), "--flag"]);
    assert!(ok, "{stderr}");
    assert!(stderr.contains("more cells than column names"), "{stderr}");
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(lines[0].ends_with(",total_regrex"), "{stdout}");
    assert_eq!(lines[3], "15,28,1,,,,420", "{stdout}");
    assert_eq!(lines[6], "6,27,162,,,filled", "{stdout}");
}

#[test]
fn names_after_a_comma_and_a_space_are_read() {
    // `--ignore "invoice, vat"` kept vat (read as " vat") (#525).
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--ignore",
        "invoice, vat",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["ignored_columns"],
        serde_json::json!(["invoice", "vat"])
    );
    assert!(
        !report["columns"]
            .as_array()
            .unwrap()
            .contains(&"vat".into()),
        "{report}"
    );
}

#[test]
fn no_near_miss_restates_a_formula_found() {
    // `m2 = m3 * ratio23` holds (ratio23 rounded to 4 decimals); `m3 = (m2 +
    // 0.001) / ratio23`, the same relation worse, is no near miss.
    let (ok, stdout, stderr) = regrex(&["scan", "tests/ratio_near_miss.csv", "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let found: Vec<&str> = report["derived"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["formula"].as_str().unwrap())
        .collect();
    assert!(found.contains(&"m3 * ratio23"), "{found:?}");
    let misses = report["near_misses"].as_array().map_or(0, Vec::len);
    assert_eq!(misses, 0, "{}", report["near_misses"]);
}

#[test]
fn a_formula_with_a_yes_no_column_is_said_per_case() {
    let dir = std::env::temp_dir().join("regrex-when-otherwise");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("members.csv");
    let mut text = String::from("id,member,price,final\n");
    for i in 0..60u32 {
        let member = i % 3 == 0;
        let price = f64::from(10 + (i * 37) % 97);
        let final_price = if member { price * 0.9 } else { price };
        let flag = if member { "TRUE" } else { "FALSE" };
        text.push_str(&format!("{i},{flag},{price:.2},{final_price:.2}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap(), "--json"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let when = report["derived"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|d| d.get("when"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert_eq!(when["column"], "member");
    assert_eq!(when["formula"], "0.9 * price");
    assert_eq!(when["otherwise"], "price");
}

#[test]
fn fill_writes_a_csv_like_the_file() {
    let dir = std::env::temp_dir().join("regrex-fill-style");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("es.csv");
    let mut text = String::from("Unidades;Precio;Importe\n");
    for i in 1..=30u32 {
        let units = 100 + i * 37;
        let price = f64::from(i) * 1.25 + 0.5;
        let total = f64::from(units) * price;
        let total = format!("{total:.2}").replace('.', ",");
        let total = if total.len() > 6 {
            format!(
                "{}.{}",
                &total[..total.len() - 6],
                &total[total.len() - 6..]
            )
        } else {
            total
        };
        let total = if i == 12 { String::new() } else { total };
        text.push_str(&format!(
            "{units};{};{total}\n",
            format!("{price:.2}").replace('.', ",")
        ));
    }
    std::fs::write(&path, text).unwrap();
    let out = dir.join("es.xlsx");
    let (ok, _, stderr) = regrex(&["fill", path.to_str().unwrap(), "-o", out.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        stderr.contains("writes a CSV file, not .xlsx: name the output"),
        "{stderr}"
    );
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    // Row 12: 544 units at 15,50.
    assert!(stdout.contains("544;15,50;8.432,00\n"), "{stdout}");
}

#[test]
fn fill_and_export_with_units_in_the_header_and_marked_gaps() {
    // `net (EUR)` is the column `net`; `?` and `NA` stand for missing cells.
    let path = std::env::temp_dir().join(format!("regrex-units-fill-{}.csv", std::process::id()));
    let mut csv = String::from("net (EUR),vat (EUR)\n");
    for i in 1..=40 {
        let net = 7 * i;
        let vat = match i {
            5 => "?".to_string(),
            9 => "NA".to_string(),
            _ => format!("{:.2}", 0.21 * net as f64),
        };
        csv.push_str(&format!("{net},{vat}\n"));
    }
    std::fs::write(&path, csv).unwrap();
    let out = path.with_file_name(format!("regrex-units-filled-{}.csv", std::process::id()));
    let (ok, stdout, stderr) =
        regrex(&["fill", path.to_str().unwrap(), "-o", out.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("vat = 0.21 * net: 2 filled"), "{stdout}");
    let filled = std::fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = filled.lines().collect();
    assert_eq!(lines[0], "net (EUR),vat (EUR)");
    assert_eq!(lines[5], "35,7.35", "{filled}");
    assert_eq!(lines[9], "63,13.23", "{filled}");
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap(), "--export", "python"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("df[\"net (EUR)\"]"), "{stdout}");
    // A column named as its header writes it, unit included.
    let (ok, stdout, stderr) = regrex(&[
        "check",
        path.to_str().unwrap(),
        "--formula",
        "vat (EUR) = rate * net",
    ]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("Fitted constants: rate = 0.21"), "{stdout}");
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&out).unwrap();
}

#[test]
fn fill_from_formulas_and_rules_given() {
    // A column with a gap, filled from the formula and the rule given
    // instead of a scan (#643).
    let dir = std::env::temp_dir().join(format!("regrex-fill-given-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orders.csv");
    let mut csv = String::from("net,vat,due,delivered,late\n");
    for i in 0..60 {
        let net = 10 + i * 7;
        let (due, done) = (i % 17 + 1, i % 17 + 1 + (i % 5) - 2);
        let vat = if i == 4 {
            String::new()
        } else {
            format!("{:.2}", 0.21 * f64::from(net))
        };
        let late = match i {
            6 => "",
            _ if done > due => "yes",
            _ => "no",
        };
        csv.push_str(&format!("{net},{vat},{due},{done},{late}\n"));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        file,
        "--formula",
        "vat = 0.21 * net",
        "--formula",
        "late = yes when delivered > due, else no",
    ]);
    assert!(ok, "{stderr}");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[5], "38,7.98,5,7,yes", "{stdout}");
    let done = 7 + (6 % 5) - 2;
    assert_eq!(lines[7], format!("52,10.92,7,{done},no"), "{stdout}");
    assert!(stderr.contains("vat = 0.21 * net: 1 filled"), "{stderr}");
    // As the scan prints it, rounding and all (#660).
    let given = "vat = 0.21 * net, rounded to 2 decimals";
    let (ok, _, stderr) = regrex(&["fill", file, "--formula", given]);
    assert!(ok && stderr.contains(": 1 filled"), "{stderr}");
    // check --export writes the formula checked, with its fitted
    // constant, and the rule, as code (#645).
    let (ok, stdout, stderr) = regrex(&[
        "check",
        file,
        "--formula",
        "vat = rate * net",
        "--export",
        "sql",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains(r#"ROUND(0.21 * "net", 2) AS "vat_regrex""#),
        "{stdout}"
    );
    let rule = "late = yes when delivered > due, else no";
    let (ok, stdout, stderr) = regrex(&["check", file, "--formula", rule, "--export", "excel"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains(r#"late: =IF(D2 > C2, "yes", "no")"#),
        "{stdout}"
    );
    // A formula that does not hold, or with a constant to fit, is refused.
    let (ok, _, stderr) = regrex(&["fill", file, "--formula", "vat = 0.3 * net"]);
    assert!(!ok && stderr.contains("too few to fill from"), "{stderr}");
    let (ok, _, stderr) = regrex(&["fill", file, "--formula", "vat = rate * net"]);
    assert!(!ok && stderr.contains("rate is no column"), "{stderr}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fill_a_rule_from_a_label_another_rule_gave() {
    // #647: `adult = 1 when who = man, else 0` sees the `who` that its own
    // rule just filled, and `class` is looked up by `pclass`, the number
    // set by it.
    let dir = std::env::temp_dir().join(format!("regrex-fill-chain-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("people.csv");
    let mut csv = String::from("age,sex,who,adult,class,pclass\n");
    let classes = ["First", "Second", "Third"];
    for i in 0..240 {
        let age = (i * 7) % 70 + 1;
        let sex = if (i / 3) % 2 == 0 { "male" } else { "female" };
        let who = match (age < 16, sex) {
            (true, _) => "child",
            (false, "male") => "man",
            _ => "woman",
        };
        let adult = u8::from(who == "man");
        let p = (i * 5) % 3;
        let (who, adult, class) = match i {
            48 => ("", String::new(), classes[p]),
            11 => (who, adult.to_string(), ""),
            _ => (who, adult.to_string(), classes[p]),
        };
        csv.push_str(&format!("{age},{sex},{who},{adult},{class},{}\n", p + 1));
    }
    std::fs::write(&path, &csv).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    let rows: Vec<&str> = stdout.lines().collect();
    // Row 48: a man of 57, so adult is 1.
    assert_eq!(rows[49], "57,male,man,1,First,1", "{stdout}\n{stderr}");
    assert_eq!(rows[12], "8,female,child,0,Second,2", "{stdout}\n{stderr}");
    assert!(
        stderr.contains("class = one to one with pclass: 1 filled"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fill_uses_a_saved_report_and_refuses_two_files() {
    let (path, original) = damaged_invoices("report");
    let report = path.with_file_name("report.json");
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        "tests/invoices.csv",
        "--ignore",
        "invoice",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    std::fs::write(&report, stdout).unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--report",
        report.to_str().unwrap(),
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let columns: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let column = |name: &str| {
        columns
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["column"] == name)
            .unwrap_or_else(|| panic!("{name}: {stdout}"))
            .clone()
    };
    assert_eq!(column("total")["filled"], 2, "{stdout}");
    assert!(column("vat")["breaks_rows"]
        .as_array()
        .unwrap()
        .contains(&10.into()));

    // The saved `vat = 0.21 * net` tells the wrong cell: --overwrite puts
    // it back, and leaves the total that agrees with it.
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--report",
        report.to_str().unwrap(),
        "--overwrite",
    ]);
    assert!(ok, "{stderr}");
    let rows: Vec<Vec<&str>> = stdout.lines().map(|l| l.split(',').collect()).collect();
    assert_eq!(rows[10][7], original[10][7]);
    assert_eq!(rows[10][8], original[10][8]);
    assert_eq!(rows[3][8], original[3][8]);

    let (ok, _, stderr) = regrex(&[
        "fill",
        path.to_str().unwrap(),
        "--with",
        "tests/invoices.csv",
    ]);
    assert!(!ok);
    assert!(stderr.contains("--with"), "{stderr}");
}

#[test]
fn check_a_formula_you_suspect() {
    // A constant to fit, and the column written in another case.
    let (ok, stdout, stderr) = regrex(&[
        "check",
        "tests/invoices.csv",
        "--formula",
        "vat = rate * Net",
        "--json",
    ]);
    assert!(ok, "{stderr}");
    let r: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(r["column"], "vat");
    assert_eq!(r["formula"], "0.21 * net");
    assert_eq!(r["exception_rows"], serde_json::json!([42]));
    assert_eq!(r["constants"]["rate"], 0.21);
    assert!(r["warnings"][0]
        .as_str()
        .unwrap()
        .contains("Net was read as the column net"));

    // A misspelled column becomes a constant, with a warning first.
    let (ok, stdout, stderr) = regrex(&[
        "check",
        "tests/invoices.csv",
        "-t",
        "vat",
        "--formula",
        "0.21 * nett",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.starts_with("Warning: nett is not a column of the file, so it was fitted as a constant; did you mean net?"),
        "{stdout}"
    );

    // Either a formula or a report.
    let (ok, _, stderr) = regrex(&["check", "tests/invoices.csv"]);
    assert!(!ok);
    assert!(stderr.contains("--formula"), "{stderr}");
}

/// Runs `regrex` with `input` on standard input.
fn regrex_with_input(args: &[&str], input: &[u8]) -> (bool, String, String) {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_regrex"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("binary runs");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_dash_reads_the_file_or_the_report_from_standard_input() {
    let csv = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/invoices.csv")).unwrap();
    let (ok, stdout, stderr) =
        regrex_with_input(&["scan", "-", "--ignore", "invoice", "--json"], &csv);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(derived(&report, "vat")["formula"], "0.21 * net");
    let (ok, stdout, stderr) = regrex_with_input(
        &["check", "tests/invoices.csv", "--report", "-"],
        stdout.as_bytes(),
    );
    assert!(ok, "{stderr}");
    assert!(stdout.contains("0.21 * net"), "{stdout}");
}

#[test]
fn a_text_column_read_as_numbers_is_ignored_by_its_name() {
    let mut csv = String::from("id,x,y\n");
    for i in 0..30 {
        csv.push_str(&format!("A{i:04},{i},{}\n", 2 * i + 1));
    }
    let (ok, stdout, stderr) =
        regrex_with_input(&["scan", "-", "--ignore", "id", "--json"], csv.as_bytes());
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["columns"], serde_json::json!(["x", "y"]), "{stdout}");
    assert_eq!(derived(&report, "y")["formula"], "2 * x + 1");
}

#[test]
fn fit_names_a_known_formula_among_other_inputs() {
    let mut csv = String::from("id,price,qty,total\n");
    for i in 0..40 {
        let (p, q) = (1.5 + (i * 7 % 13) as f64, 1 + i % 9);
        csv.push_str(&format!("{i},{p},{q},{}\n", p * q as f64));
    }
    let (ok, stdout, stderr) =
        regrex_with_input(&["fit", "-", "--target", "total", "--json"], csv.as_bytes());
    assert!(ok, "{stderr}");
    let fit: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let best = &fit["candidates"][0];
    assert_eq!(best["formula"], "price * qty", "{stdout}");
    assert_eq!(best["known"]["id"], "line_total", "{stdout}");
}

#[test]
fn describe_a_table_with_no_numbers() {
    let csv = "name,city\nAnna,Girona\nJoan,Vic\n";
    let (ok, stdout, stderr) = regrex_with_input(&["describe", "-"], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(
        stdout.starts_with("standard input: 2 rows, 2 columns"),
        "{stdout}"
    );
    // A scan still says there is nothing to search.
    let (ok, _, stderr) = regrex_with_input(&["scan", "-"], csv.as_bytes());
    assert!(!ok);
    assert!(stderr.contains("no numeric columns"), "{stderr}");
}

#[test]
fn exported_formulas_of_two_files_say_how_they_were_matched() {
    let dir = std::env::temp_dir().join(format!("regrex-export-join-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut a, mut b) = (String::from("id,qty,total\n"), String::from("id,price\n"));
    for i in 0..40 {
        let (p, q) = (1.5 + (i * 7 % 13) as f64, 1 + i % 9);
        a.push_str(&format!("{i},{q},{}\n", p * q as f64));
        b.push_str(&format!("{i},{p}\n"));
    }
    std::fs::write(dir.join("orders.csv"), a).unwrap();
    std::fs::write(dir.join("prices.csv"), b).unwrap();
    let path = |f: &str| dir.join(f).display().to_string();
    let (ok, stdout, stderr) = regrex(&[
        "scan",
        &path("orders.csv"),
        "--with",
        &path("prices.csv"),
        "--export",
        "sql",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.starts_with("-- Found on orders with the columns of"),
        "{stdout}"
    );
    assert!(stdout.contains("matched on id"), "{stdout}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fill_with_the_report_of_another_file_says_so() {
    let (ok, report, stderr) = regrex(&["scan", "tests/invoices.csv", "--json"]);
    assert!(ok, "{stderr}");
    let mut other = String::from("x,y\n");
    for i in 0..30 {
        other.push_str(&format!("{i},{}\n", 3 * i));
    }
    let dir = std::env::temp_dir().join(format!("regrex-fill-other-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("invoices.json");
    std::fs::write(&saved, report).unwrap();
    let (ok, _, stderr) = regrex_with_input(
        &["fill", "-", "--report", saved.to_str().unwrap()],
        other.as_bytes(),
    );
    assert!(!ok);
    assert!(
        stderr.contains("none of the formulas of the report holds"),
        "{stderr}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_formula_on_dates_is_also_written_with_dates() {
    // Every hour of one day, from 06:00.
    let mut csv = String::from("start,h\n");
    for i in 0..18 {
        csv.push_str(&format!("2025-05-04 {:02}:00,{i}\n", 6 + i));
    }
    let (ok, stdout, stderr) = regrex_with_input(&["scan", "-", "--json"], csv.as_bytes());
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let h = derived(&report, "h");
    assert_eq!(
        h["with_dates"], "(start − 2025-05-04 06:00, in h)",
        "{stdout}"
    );
    // The formula itself is the one to check.
    let formula = format!("h = {}", h["formula"].as_str().unwrap());
    let (ok, stdout, stderr) =
        regrex_with_input(&["check", "-", "--formula", &formula], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("18/18 rows") || stdout.contains("18 of 18"),
        "{stdout}"
    );
}

#[test]
fn fill_says_which_lines_of_the_file_it_does_not_write() {
    let mut csv = String::from("Shop export\n\nitem,price,qty,total\n");
    let (mut qty, mut total) = (0, 0.0);
    for k in 0..25 {
        let (p, q) = (1.0 + f64::from(k % 5) * 0.5, 2 + k % 4);
        let t = p * f64::from(q);
        let cell = if k == 3 { String::new() } else { t.to_string() };
        csv.push_str(&format!("i{k},{p},{q},{cell}\n"));
        qty += q;
        if k != 3 {
            total += t;
        }
    }
    csv.push_str(&format!(
        "Total,,{qty},{total}\n\nSource: the shop's till\n"
    ));
    let (ok, stdout, stderr) = regrex_with_input(&["fill", "-"], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(
        stderr.contains(
            "Not written, as they are no rows of the table: 2 lines above the header, \
             the totals row, 1 note below the data"
        ),
        "{stderr}"
    );
    assert!(stdout.starts_with("item,price,qty,total\n"), "{stdout}");
    assert_eq!(stdout.lines().count(), 26, "{stdout}");
}

#[test]
fn two_files_get_a_hint_to_read_one_at_a_time() {
    let dir = std::env::temp_dir().join(format!("regrex-two-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("a.csv"), dir.join("b.csv"));
    for p in [&a, &b] {
        std::fs::write(p, "x,y\n1,2\n2,4\n3,6\n").unwrap();
    }
    let (ok, _, stderr) = regrex(&["describe", a.to_str().unwrap(), b.to_str().unwrap()]);
    assert!(!ok);
    assert!(stderr.contains("reads one file at a time"), "{stderr}");
    assert!(stderr.contains("regrex describe"), "{stderr}");
    assert!(stderr.contains("--with"), "{stderr}");
}

#[test]
fn ignored_columns_are_said_to_be_ignored_and_nothing_else() {
    let mut csv = String::from("order_id,qty,price,total,paid\n");
    for i in 0..30 {
        let (q, p) = (1 + i % 7, 2.5 + f64::from(i));
        let paid = if i % 3 == 0 { "no" } else { "yes" };
        csv.push_str(&format!("A-{i:03},{q},{p},{},{paid}\n", f64::from(q) * p));
    }
    let (ok, stdout, stderr) =
        regrex_with_input(&["scan", "-", "--ignore", "order_id,paid"], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(stdout.contains("3 numeric columns"), "{stdout}");
    assert!(stdout.contains("Ignored: order_id, paid"), "{stdout}");
    for other in ["categories", "Skipped", "Read as numbers"] {
        assert!(!stdout.contains(other), "{other}: {stdout}");
    }
    let (ok, stdout, _) = regrex_with_input(
        &["scan", "-", "--ignore", "order_id,paid", "--json"],
        csv.as_bytes(),
    );
    assert!(ok);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["ignored_columns"],
        serde_json::json!(["order_id", "paid"])
    );
}

#[test]
fn likely_wrong_commands_get_the_right_one() {
    let dir = std::env::temp_dir().join(format!("regrex-hint-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.csv");
    std::fs::write(&file, "price,qty,total\n1,2,2\n2,3,6\n3,4,12\n").unwrap();
    let f = file.to_str().unwrap();
    for (args, expected) in [
        (
            vec!["check", f, "total = price * qty"],
            format!("regrex check {f} --formula \"total = price * qty\""),
        ),
        (
            vec!["fit", f, "total = price * qty"],
            format!("regrex check {f} --formula \"total = price * qty\""),
        ),
        (
            vec!["fit", f, "total"],
            format!("regrex fit {f} --target total"),
        ),
        (
            vec!["export", f, "--to", "sql"],
            format!("regrex scan {f} --export sql"),
        ),
    ] {
        let (ok, _, stderr) = regrex(&args);
        assert!(!ok);
        assert!(stderr.contains(&expected), "{args:?}: {stderr}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_text_column_can_be_ignored_and_a_typo_is_told() {
    let csv = "name,price,qty,total\nA,1.5,2,3\nB,2,4,8\nC,3,3,9\nD,4,5,20\n";
    let (ok, stdout, stderr) =
        regrex_with_input(&["describe", "-", "--ignore", "Name"], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(stdout.contains("Ignored: Name"), "{stdout}");
    let (ok, _, stderr) = regrex_with_input(&["describe", "-", "--ignore", "nme"], csv.as_bytes());
    assert!(!ok);
    assert!(stderr.contains("did you mean \"name\"?"), "{stderr}");
    assert!(
        stderr.contains("(columns: name, price, qty, total)"),
        "{stderr}"
    );
}

#[test]
fn too_few_rows_are_said_to_be_too_few() {
    let csv = "a,b,c\n1,2,3\n2,3,5\n3,5,8\n";
    let (ok, stdout, stderr) = regrex_with_input(&["scan", "-"], csv.as_bytes());
    assert!(ok, "{stderr}");
    assert!(stdout.contains("3 rows"), "{stdout}");
    assert!(stdout.contains("at least 4 rows"), "{stdout}");
    let (ok, stdout, _) = regrex_with_input(&["scan", "-"], "a,b\n1,2\n".as_bytes());
    assert!(ok);
    assert!(stdout.contains(": 1 row, 2 numeric columns"), "{stdout}");
    let (ok, stdout, _) = regrex_with_input(&["scan", "-", "--agent"], csv.as_bytes());
    assert!(ok);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(report["notes"][0]
        .as_str()
        .unwrap()
        .contains("fewer than 4 rows"));
}

#[test]
fn an_order_table_gives_the_discounted_total_and_no_fitted_quantity() {
    // #563: Qty of 1 to 9 is checked within ±0.5, where a fitted
    // `Qty = 1.04 * (Discount + Total / Unit price)` also holds; the total
    // solved for Qty is shown instead.
    let dir = std::env::temp_dir().join("regrex-orders-563");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orders.csv");
    let mut text = String::from("Item,Qty,Unit price,Discount,Total\n");
    for i in 0..30u32 {
        let qty = 1 + (i * 5) % 9;
        let price = 2.5 + f64::from((i * 41) % 113) * 0.49;
        let discount = [0.0, 0.05, 0.1][((i * 7) % 3) as usize];
        let total = (f64::from(qty) * price * (1.0 - discount) * 100.0).round() / 100.0;
        text.push_str(&format!("i{i},{qty},{price:.2},{discount},{total:.2}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains("Total = Qty * Unit price * (1 - Discount)"),
        "{scan}"
    );
    assert!(!scan.contains("1.04"), "{scan}");
}

#[test]
fn a_grade_sheet_gives_its_weighted_final_mark() {
    // #566: marks of 40 to 100, final written with one decimal.
    let dir = std::env::temp_dir().join("regrex-grades-566");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("grades.csv");
    let mut text = String::from("Exam,Homework,Project,Final\n");
    for i in 0..40u32 {
        let (e, h, p) = (
            40 + (i * 37) % 61,
            40 + (i * 53) % 61,
            40 + (i * 29 + 11) % 61,
        );
        let f = (0.5 * f64::from(e) + 0.2 * f64::from(h) + 0.3 * f64::from(p)) * 10.0;
        text.push_str(&format!("{e},{h},{p},{:.1}\n", f.round() / 10.0));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains("Final = 0.5 * Exam + 0.2 * Homework + 0.3 * Project   40/40 rows"),
        "{scan}"
    );
    // The sheet of the issue, where the search alone finds nothing: the
    // weights come from a fit on the three marks at once.
    let (ok, scan, stderr) = regrex(&["scan", "tests/grades_566.csv"]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains("Final = 0.5 * Exam + 0.2 * Homework + 0.3 * Project   40/40 rows"),
        "{scan}"
    );
}

#[test]
fn a_row_total_of_many_columns_is_their_sum() {
    // #582: twelve months next to an average, and the 31 days of a month,
    // on 25 rows.
    let dir = std::env::temp_dir().join("regrex-pivot-582");
    std::fs::create_dir_all(&dir).unwrap();
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut seed = 582u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % 501
    };
    let mut text = format!("Product,{},Total,Average\n", months.join(","));
    for i in 0..25 {
        let v: Vec<u64> = months.iter().map(|_| next()).collect();
        let total: u64 = v.iter().sum();
        let cells: Vec<String> = v.iter().map(u64::to_string).collect();
        text.push_str(&format!(
            "P{i},{},{total},{:.2}\n",
            cells.join(","),
            total as f64 / 12.0
        ));
    }
    let path = dir.join("months.csv");
    std::fs::write(&path, text).unwrap();
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains(&format!("Total   = {}   25/25 rows", months.join(" + "))),
        "{scan}"
    );
    assert!(scan.contains("Average = Total / 12"), "{scan}");
    let days: Vec<String> = (1..=31).map(|d| format!("d{d}")).collect();
    let mut text = format!("id,{},total\n", days.join(","));
    for i in 0..25 {
        let v: Vec<u64> = days.iter().map(|_| next()).collect();
        let cells: Vec<String> = v.iter().map(u64::to_string).collect();
        text.push_str(&format!(
            "{i},{},{}\n",
            cells.join(","),
            v.iter().sum::<u64>()
        ));
    }
    let path = dir.join("days.csv");
    std::fs::write(&path, text).unwrap();
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains(&format!("total = {}", days.join(" + "))),
        "{scan}"
    );
}

#[test]
fn a_rent_split_by_room_size_is_found() {
    // #585: pay_a = rent * room_a / (room_a + room_b).
    let dir = std::env::temp_dir().join("regrex-rent-585");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rent.csv");
    let mut text = String::from("room_a,room_b,rent,pay_a\n");
    for i in 0..40u32 {
        let (a, b) = (8 + (i * 7) % 18, 8 + (i * 11 + 5) % 18);
        let rent = 700 + (i * 137) % 800;
        let pay = f64::from(rent) * f64::from(a) / f64::from(a + b);
        text.push_str(&format!(
            "{a},{b},{rent},{:.2}\n",
            (pay * 100.0).round() / 100.0
        ));
    }
    std::fs::write(&path, text).unwrap();
    let (ok, scan, stderr) = regrex(&["scan", path.to_str().unwrap()]);
    assert!(ok, "{stderr}");
    assert!(
        scan.contains("pay_a = rent * room_a / (room_a + room_b)"),
        "{scan}"
    );
}

#[test]
fn agent_report_measures_a_formula_per_category_by_its_pieces() {
    // fee = by segment: staff: 0; wholesale: 0.05 * amount; retail: 0.1 *
    // amount, to cents: each row is off by the rounding at most (#653).
    let dir = std::env::temp_dir().join(format!("regrex-agent-regime-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fees.csv");
    let mut csv = String::from("id,segment,amount,fee\n");
    let segments = [("retail", 0.1), ("wholesale", 0.05), ("staff", 0.0)];
    for i in 0..300u32 {
        let (segment, rate) = segments[((i * 7 + i / 5) % 3) as usize];
        let amount = f64::from((i * 7919) % 79_000 + 500) / 100.0;
        csv.push_str(&format!("{i},{segment},{amount:.2},{:.2}\n", rate * amount));
    }
    std::fs::write(&path, &csv).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap(), "--agent"]);
    assert!(ok, "{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let fee = report["found"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["column"] == "fee")
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(
        fee["formula"].as_str().unwrap().starts_with("by segment"),
        "{fee}"
    );
    assert!(fee["max_error"].as_f64().unwrap() <= 0.0051, "{fee}");
    // No range of codes 0, 1, 2 for the text category (#672).
    let ranged: Vec<&str> = fee["checked_range"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["column"].as_str().unwrap())
        .collect();
    assert!(!ranged.contains(&"segment"), "{fee}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn excel_export_leaves_out_a_rule_that_would_loop_with_a_formula() {
    // fee = by segment (0.1 * amount for retail, 0 for staff), and
    // segment = retail when fee >= 1: in a sheet the two would loop (#659).
    let dir = std::env::temp_dir().join(format!("regrex-export-loop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fees.csv");
    let mut csv = String::from("segment,amount,fee\n");
    for i in 0..300u32 {
        let retail = (i * 7 + i / 5) % 2 == 0;
        let amount = f64::from((i * 7919) % 79_000 + 500) / 100.0;
        let fee = if retail { 0.1 * amount } else { 0.0 };
        let segment = if retail { "retail" } else { "staff" };
        csv.push_str(&format!("{segment},{amount:.2},{fee:.2}\n"));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", file, "--export", "excel"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("fee: =ROUND(IF(A2 = \"retail\""),
        "{stdout}"
    );
    assert!(!stdout.contains("segment: ="), "{stdout}");
    assert!(
        stdout.contains("would make a circular reference"),
        "{stdout}"
    );
    // SQL adds columns that read the file's: no loop, the rule stays.
    let (ok, stdout, _) = regrex(&["scan", file, "--export", "sql"]);
    assert!(ok && stdout.contains("AS \"segment_regrex\""), "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fill_flags_no_break_where_the_formula_gives_nothing() {
    // pclass = by class, with a class left empty: the formula says nothing
    // on that row, which is no break (#664).
    let dir = std::env::temp_dir().join(format!("regrex-fill-nobreak-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("people.csv");
    let mut csv = String::from("age,class,pclass\n");
    let classes = ["First", "Second", "Third"];
    for i in 0..240 {
        let p = (i * 5) % 3;
        let class = if i == 11 { "" } else { classes[p] };
        csv.push_str(&format!("{},{class},{}\n", (i * 7) % 70 + 1, p + 1));
    }
    std::fs::write(&path, &csv).unwrap();
    let (ok, stdout, stderr) = regrex(&["fill", path.to_str().unwrap(), "--flag"]);
    assert!(ok, "{stderr}");
    let header: Vec<&str> = stdout.lines().next().unwrap().split(',').collect();
    let Some(at) = header.iter().position(|h| *h == "pclass_regrex") else {
        panic!("{stdout}\n{stderr}");
    };
    let row: Vec<&str> = stdout.lines().nth(12).unwrap().split(',').collect();
    assert_ne!(row[at], "breaks", "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn check_says_when_breaking_rows_are_off_by_fixed_amounts() {
    // total = fare + tip + a surcharge of 0.5 or 1: checking fare + tip
    // names the surcharges, not a typo per row (#665).
    let dir = std::env::temp_dir().join(format!("regrex-off-by-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rides.csv");
    let mut csv = String::from("fare,tip,total\n");
    for i in 0..120 {
        let fare = 5 + (i * 7) % 40;
        let tip = (i * 3) % 9;
        let extra = [0.0, 0.5, 1.0][i % 3];
        csv.push_str(&format!(
            "{fare},{tip},{}\n",
            fare as f64 + tip as f64 + extra
        ));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&["check", file, "--formula", "total = fare + tip"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("off by a fixed amount: +0.5 on 40 rows, +1 on 40 rows"),
        "{stdout}"
    );
    assert!(stdout.contains("(off by +0.5, as 40 rows are)"), "{stdout}");
    let (ok, stdout, _) = regrex(&["check", file, "--formula", "total = fare + tip", "--json"]);
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["off_by"][0]["amount"], 0.5, "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn describe_writes_the_range_of_dates_as_dates() {
    // Not minutes since 1970 (#668).
    let dir = std::env::temp_dir().join(format!("regrex-describe-dates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trips.csv");
    let mut csv = String::from("pickup,fare\n");
    for i in 0..20 {
        csv.push_str(&format!("2019-03-{:02} 10:{:02}:09,{}\n", i + 1, i, 5 + i));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&["describe", file]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("2019-03-01 10:00:09 to 2019-03-20 10:19:09"),
        "{stdout}"
    );
    let (_, stdout, _) = regrex(&["describe", file, "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        v["columns"][0]["max_as_written"], "2019-03-20 10:19:09",
        "{v}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn export_does_not_round_a_column_of_full_floats() {
    // 0.3333333333333333 is a float as a program prints it, not a column
    // rounded to 16 decimals (#670).
    let dir = std::env::temp_dir().join(format!("regrex-export-floats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ratios.csv");
    let mut csv = String::from("a,b,ratio\n");
    for i in 1..=30 {
        let (a, b) = (f64::from(i), f64::from(i % 7 + 3));
        csv.push_str(&format!("{a},{b},{}\n", a / b));
    }
    std::fs::write(&path, &csv).unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", path.to_str().unwrap(), "--export", "sql"]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("  \"a\" * 1.0 / \"b\" AS \"ratio_regrex\""),
        "{stdout}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_rule_on_a_true_false_column_says_true_and_false() {
    // Not 1 and 0, and the rule fills and exports as written (#671).
    let dir = std::env::temp_dir().join(format!("regrex-true-false-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orders.csv");
    let gaps = dir.join("gaps.csv");
    let (mut csv, mut with_gaps) = (
        String::from("due,delivered,late\n"),
        String::from("due,delivered,late\n"),
    );
    for i in 0..60 {
        let (due, delivered) = (i * 3 % 50, (i * 3 % 50) + (i % 5) - 2);
        let late = if delivered > due { "TRUE" } else { "FALSE" };
        csv.push_str(&format!("{due},{delivered},{late}\n"));
        let cell = if i == 7 { "" } else { late };
        with_gaps.push_str(&format!("{due},{delivered},{cell}\n"));
    }
    std::fs::write(&path, &csv).unwrap();
    std::fs::write(&gaps, &with_gaps).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&["scan", file]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("late = TRUE when delivered > due, else FALSE"),
        "{stdout}"
    );
    let report = dir.join("report.json");
    let (_, json, _) = regrex(&["scan", file, "--json"]);
    std::fs::write(&report, json).unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        gaps.to_str().unwrap(),
        "--report",
        report.to_str().unwrap(),
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout.lines().nth(8), csv.lines().nth(8), "{stdout}");
    let rule = "late = TRUE when delivered > due, else FALSE";
    let (ok, stdout, _) = regrex(&["check", file, "--formula", rule, "--export", "sql"]);
    assert!(ok);
    assert!(stdout.contains("THEN TRUE ELSE FALSE END"), "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn exported_sql_and_python_check_back() {
    // What `--export` writes is a formula `check` reads (#683).
    let dir = std::env::temp_dir().join(format!("regrex-round-trip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("orders.csv");
    let mut csv = String::from("net,vat,channel,shipping\n");
    for i in 0..60 {
        let net = f64::from(i * 7 % 50 + 10) + 0.25;
        let (channel, shipping) = if i % 3 == 0 {
            ("store", 0.0)
        } else {
            ("web", 4.95)
        };
        csv.push_str(&format!(
            "{net:.2},{:.2},{channel},{shipping}\n",
            net * 0.21
        ));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    for (formula, lang) in [
        ("vat = 0.21 * net", "sql"),
        ("vat = 0.21 * net", "python"),
        ("shipping = 0 when channel = store, else 4.95", "sql"),
        ("shipping = 0 when channel = store, else 4.95", "python"),
    ] {
        let (ok, code, stderr) = regrex(&["check", file, "--formula", formula, "--export", lang]);
        assert!(ok, "{stderr}");
        let line = code
            .lines()
            .find(|l| l.contains("_regrex\""))
            .unwrap_or_else(|| panic!("{code}"))
            .trim();
        let (ok, stdout, stderr) = regrex(&["check", file, "--formula", line]);
        assert!(ok, "{line}: {stderr}");
        assert!(stdout.contains("60/60 rows"), "{line}: {stdout}");
    }
    // And fills from it.
    let gaps = dir.join("gaps.csv");
    // Row 5 with no vat.
    let with_gap: String = csv
        .lines()
        .enumerate()
        .map(|(i, l)| {
            let mut cells: Vec<&str> = l.split(',').collect();
            if i == 5 {
                cells[1] = "";
            }
            cells.join(",") + "\n"
        })
        .collect();
    std::fs::write(&gaps, &with_gap).unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "fill",
        gaps.to_str().unwrap(),
        "--formula",
        "df['vat'] = round(df['net'] * 0.21, 2)",
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(stdout.lines().nth(5), csv.lines().nth(5), "{stderr}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn check_warns_about_dividing_a_percent_column_by_100() {
    // `10%` is read as 0.1 already (#688).
    let dir = std::env::temp_dir().join(format!("regrex-percent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sales.csv");
    let mut csv = String::from("price,discount,net\n");
    for i in 0..30 {
        let (p, d) = (f64::from(10 + i * 3), [0.0, 5.0, 10.0][i as usize % 3]);
        csv.push_str(&format!("{p},{d}%,{:.2}\n", p * (1.0 - d / 100.0)));
    }
    std::fs::write(&path, &csv).unwrap();
    let file = path.to_str().unwrap();
    let (ok, stdout, stderr) = regrex(&[
        "check",
        file,
        "--formula",
        "net = price * (1 - discount / 100)",
    ]);
    assert!(ok, "{stderr}");
    assert!(
        stdout.contains("discount is written with % and read as a share"),
        "{stdout}"
    );
    let (_, stdout, _) = regrex(&["check", file, "--formula", "net = price * (1 - discount)"]);
    assert!(!stdout.contains("Warning"), "{stdout}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn scan_takes_target_for_columns() {
    // As `fit --target` names the column (#692).
    let (ok, stdout, stderr) = regrex(&["scan", "tests/invoices.csv", "--target", "vat"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("vat = 0.21 * net"), "{stdout}");
}
