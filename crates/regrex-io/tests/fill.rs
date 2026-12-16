//! `fill` puts back emptied cells exactly as the file wrote them, for
//! several kinds of formulas (a second formula told apart by a rule,
//! integer division, truncation, a formula per category).

use regrex_core::{scan_detailed, ScanConfig};
use regrex_io::fill::{fill, FillOptions};
use std::path::Path;

#[test]
fn emptied_cells_come_back_as_written() {
    let text = std::fs::read_to_string("tests/data/kinds.csv").unwrap();
    let original: Vec<Vec<String>> = text
        .lines()
        .map(|l| l.split(',').map(str::to_string).collect())
        .collect();
    let opened = regrex_io::open(Path::new("tests/data/kinds.csv"), None, None, &[]).unwrap();
    let derived = scan_detailed(&opened.loaded.table, &ScanConfig::default(), &|_| {}).derived;
    let names = &opened.loaded.table.names;
    let targets: Vec<usize> = derived
        .iter()
        .map(|d| {
            original[0]
                .iter()
                .position(|h| *h == names[d.target])
                .unwrap()
        })
        .collect();
    assert!(targets.len() >= 3, "{:?}", original[0]);

    // Empty one cell per derived column, each in its own row.
    let mut damaged = original.clone();
    let mut emptied = Vec::new();
    for (i, &c) in targets.iter().enumerate() {
        let r = 3 + 7 * i;
        damaged[r][c].clear();
        emptied.push((r, c));
    }
    let dir = std::env::temp_dir().join(format!("regrex-fill-io-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("kinds.csv");
    let body: Vec<String> = damaged.iter().map(|r| r.join(",")).collect();
    std::fs::write(&path, body.join("\n") + "\n").unwrap();

    let opened = regrex_io::open(&path, None, None, &[]).unwrap();
    let derived = scan_detailed(&opened.loaded.table, &ScanConfig::default(), &|_| {}).derived;
    let filled = fill(&opened.loaded, &derived, FillOptions::default());
    let mut checked = 0;
    for (r, c) in emptied {
        let Some(report) = filled.columns.iter().find(|f| f.column == original[0][c]) else {
            continue;
        };
        if report.skipped.is_some() {
            continue;
        }
        assert_eq!(report.breaks, 0, "{report:?}");
        checked += 1;
        assert_eq!(
            filled.rows[r - 1][c],
            original[r][c],
            "{} in data row {r}",
            original[0][c]
        );
    }
    assert!(checked >= 4, "{:?}", filled.columns);
    let csv = filled.to_csv().unwrap();
    assert_eq!(csv.lines().next().unwrap(), original[0].join(","));
}
