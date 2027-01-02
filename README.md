# Regrex

[![CI](https://github.com/dabupr/regrex/actions/workflows/ci.yml/badge.svg)](https://github.com/dabupr/regrex/actions/workflows/ci.yml)
[![PyPI](https://img.shields.io/pypi/v/pyregrex.svg)](https://pypi.org/project/pyregrex/)
[![crates.io](https://img.shields.io/crates/v/regrex-cli.svg)](https://crates.io/crates/regrex-cli)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

**Find the formulas hidden in a table, and the rows that break them.**

Give Regrex a spreadsheet, an export or a database table. It tells you which columns are computed from other columns and with which formula (`vat = 0.21 * net`), which rows do not follow it, and what most likely went wrong in each of them (`used 0.1 instead of 0.21`). No AI inside: the engine searches and checks formulas exactly, so the same file always gives the same answer.

**[Try it in your browser →](https://dabupr.github.io/regrex/)** Nothing to install, and your file never leaves your computer.

![Regrex finding the formulas of an invoices spreadsheet](docs/images/web-results.png)

## What it is for

- **Audit a spreadsheet or an export.** Find the rules a table follows (totals, taxes, discounts, unit conversions) and the rows that break them, each with its likely mistake: a wrong rate, a mistyped digit, a unit off by 100, a wrong cell elsewhere in the row.
- **Understand a dataset you did not build.** Learn which columns are inputs and which are derived, which are IDs, codes, groups or the order of the rows, and how codes are built (`line = service div 100`, `key = line + "|" + track`).
- **Keep checking new data.** Save the formulas found once, then check next month's export against them: each rule still `holds`, got `worse` or is `broken`, with the rows to look at.
- **Find laws in measured data.** With a tolerance for measurement error, Regrex finds Kepler's third law in 2,519 exoplanets from the Open Exoplanet Catalogue.
- **Give AI agents a calculator for tables.** An MCP server and a stable JSON report let Claude, Cursor and other assistants check formulas on real data instead of guessing. The AI proposes, the engine verifies.

## Quick start

| Where | How |
|---|---|
| Browser | Open [dabupr.github.io/regrex](https://dabupr.github.io/regrex/), drop a file or open one of the examples, press **Find derived columns**. |
| Command line | `cargo install regrex-cli`, or a binary from the [releases](https://github.com/dabupr/regrex/releases), then `regrex scan data.csv` |
| Python | `pip install pyregrex`, then `regrex.scan_file("data.csv")` |
| AI assistants | `claude mcp add regrex -- regrex mcp` (see [docs/mcp.md](docs/mcp.md) for other clients) |

New to Regrex? The [user guide](https://dabupr.github.io/regrex/guide/) ([source](docs/guide/src)) walks through real cases with the example files.

```console
$ regrex scan examples/data/invoices.csv --ignore invoice
examples/data/invoices.csv: 60 rows, 7 numeric columns
Text read as categories: product
Ignored: invoice
Regimes: product, quantity, discount_pct.

  subtotal = price * quantity                         60/60 rows
             known formula: Line total (price × quantity)
             also: price = subtotal / quantity, quantity = subtotal / price
  net      = 0.01 * subtotal * (100 - discount_pct)   60/60 rows
  vat      = 0.21 * net                               59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 42 is 29.97, formula gives 62.94 (used 0.1 instead of 0.21)
             known formula: Tax amount with t = 0.21
  total    = net + vat                                59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 17 is 94.3, formula gives 89.3
```

> Regrex is before 1.0: new versions may still change the API. See the [roadmap](docs/ROADMAP.md) and the [changelog](CHANGELOG.md).

## What it finds

| Kind of rule | Example |
|---|---|
| A formula between columns | `subtotal = price * quantity`, `energy = 0.5 * m * v^2` |
| Constants written as people write them | `1 / (4 * π)`, `0.21`, not `0.0795775` |
| Sums of a few terms, too long to enumerate | `G * m1 * m2 / r2 - G * m1 * m2 / r1` |
| How a column is rounded | `vat = 0.21 * net, truncated to 2 decimals`, `in steps of 0.05`, `within 0.01` |
| Several formulas in one column | two or more VAT rates, with the column that tells them apart (`year >= 2023`) when there is one |
| A formula per category | one VAT rate per country; `cant` is 0 on straights, constant on each curve, a ramp on transitions |
| A formula between consecutive rows | a running total, a chainage that grows by the distance between points |
| Codes built from numbers | `line = service div 100`, `car = 1 + train mod 4` |
| Copies of other columns | `id = serial + 1`, `m = 1000 * km` |
| Relations between text columns | `key = line + "|" + track`, one name per code |
| Numbers hidden in text | `SIG1234`, `24.1 km`, `POINT (x y)`, dates and times |
| Relations between two files | rows matched on shared columns, or on the nearest point: a switch gets the track and chainage it sits on |
| Known formulas | a badge when a formula is one of [1,000+ well-known formulas](https://dabupr.github.io/regrex/library.html) (Ohm's law, compound interest, VAT) |

Each formula comes with how sure it is (`sure`, `likely` or `doubtful`, and why), the rows that break it, and for each of those rows the simple mistake that reproduces it exactly, when one does. Formulas that hold on many rows but not enough to report are listed apart as near misses: they often show that a column follows different rules in different groups of rows.

Units in the headers (`time (s)`, `distance [m]`) rule out formulas that mix incompatible units. When every column involved has a unit, Regrex also searches the dimensionless groups of the columns (Buckingham π): a pendulum's period from its length, `g`, the starting angle and the mass is a function of the angle alone once written as `T * sqrt(g / L)`. That finds formulas too long to build from the columns, such as `T = 2π * sqrt(L / g) * (1 + θ² / 16)`, and leaves out the mass.

## Files it reads

CSV (comma, semicolon, tab or `|`, or columns lined up with spaces as `numpy.savetxt` writes them; decimal point or comma; with no header, the columns are `column1`, `column2`...), Excel and OpenDocument (`.xlsx`, `.xls`, `.ods`), JSON (`.json`, `.ndjson`, `.jsonl`, and GeoJSON `.geojson`: a row per feature), Parquet, Arrow (`.arrow`, `.feather`) and SQLite (`.sqlite`, `.db`), each also gzipped (`data.csv.gz`). Cells that are not plain numbers are read too: `true`/`false`, times, dates, numbers with a unit; `-`, `NA` and `null` count as empty. What a report puts around its table is left out and said: title and `#` comment lines above the header, a totals row and notes below the data, and header lines repeated by joined files. A workbook whose formulas have no saved values shows them in column names. In the browser you can also paste cells copied from a spreadsheet.

## Web app

[dabupr.github.io/regrex](https://dabupr.github.io/regrex/) runs the same Rust engine as the command line, compiled to WebAssembly, in background threads of your browser. Files are never uploaded.

- Each formula appears as soon as it is found, and every column shows whether it is found, being searched or still to do. Large files get a quick look at a sample first.
- Rows that break a formula are listed with the cell to fix highlighted, and can be exported as CSV. A chart plots the file against each formula.
- A second file can be added to find relations between the two.
- **Check the formulas of a saved report** checks a report saved with **Download JSON** on the file that is open, such as next month's export.
- Search settings (speed, operations, rows that must follow the formula, tolerance, formulas per column, columns tried as inputs, time limit) are explained where they are set.
- 17 examples, from invoices and train timetables to physics laws and exoplanets, open in one click.

## Command line

| Command | What it does |
|---|---|
| `regrex scan FILE` | Finds the derived columns, their formulas and the rows that break them. |
| `regrex describe FILE` | Tells what the table holds without searching: each column's role, values and range, groups, order, text relations, and the conditions that set yes/no columns and categories (`alone = True when sibsp = 0 and parch = 0`). Takes about as long as reading the file. |
| `regrex fit FILE --target y` | Lists candidate formulas for one column, ranked by error and complexity. |
| `regrex check NEW_FILE --report SAVED.json` | Checks the formulas of a saved scan on new data, without searching again. |
| `regrex check FILE --formula "vat = rate * net"` | Checks a formula you suspect: the rows that follow it and those that break it. Names that are not columns are constants to fit (here the rate); one that looks like a misspelled column is warned about. A rule as the scan writes it (`late = yes when delivered > due, else no`) is checked too. Formulas and rules may also be written as Python, NumPy, a spreadsheet or SQL write them (`df["net"] * 0.21`, `x**2`, `IF(…)`, `np.where(…)`, `CASE WHEN … END`), so the code `--export` gives checks back. `--export sql` (or `python`, `excel`) prints the formula or rule checked as code instead. |
| `regrex fill FILE -o repaired.csv` | Fills the empty cells of computed columns from their formula, written the way the column writes its values, and lists the cells that break it; flags and categories set by a rule (`grade = A when total >= 90; …`) are filled from it too, and a text column set by another (`region = set by country`) from the rows with the same value. `--flag` adds a `<column>_regrex` column (`filled`, `breaks`, `replaced`, `ok`), `--overwrite` also replaces the cells that break the formula, `--report SAVED.json` uses saved formulas instead of scanning, `--formula "vat = 0.21 * net"` (repeatable) fills from the formulas and rules you give, `--min-confidence sure` uses only the surest ones (default `likely`). |
| `regrex mcp` | Runs the MCP server for AI assistants. It reads files only in the folders given with `--allow` (default: the current folder) and up to `--max-file-size` (default 2GB). |

Options of `regrex scan`:

| Option | Use |
|---|---|
| `--ignore id,invoice` | Leave out columns such as IDs. |
| `--columns vat,total` | Only explain these columns. |
| `--with other.csv` | Match the rows of a second file and find relations between the two. |
| `--quick` | Search a sample of rows first, then confirm on all rows: several times faster on large files. |
| `--min-match 0.8` | Report a formula that holds on at least this share of rows (default 0.9). |
| `--tolerance 0.05` | For measured data: a row matches when the formula is within 5% of its value, not only within rounding. |
| `--max-formulas 3` | Let a column follow up to this many formulas for different kinds of rows, such as three VAT rates (1 to 5, default 2). |
| `--depth fast` | How far to look: `fast` answers in seconds (short formulas, none of the long searches), `normal` is the default, `deep` searches again with longer formulas the columns normal leaves unexplained. |
| `--progressive` | Print each formula on stderr as soon as a fast search finds it, then improve it at each depth up to `--depth`; with `--time-limit`, the report keeps the best formula found for every column. |
| `--max-size 7` | Look for longer formulas (fast 4, normal 5); slower. |
| `--sheet NAME` | The sheet of a spreadsheet or the table of a database. |
| `--json` | A stable, versioned JSON report ([format](docs/json-output.md)). |
| `--agent` | A compact JSON report for AI agents to judge the results ([format](docs/json-output.md#agent-report)). |
| `--mermaid` | The dependencies between columns as a diagram. |
| `--export sql` | The formulas as code to use them elsewhere: `sql` (a `SELECT` adding one `<column>_regrex` column per formula), `python` (a pandas function) or `excel` (formulas for row 2), rules for flags and categories included (`CASE WHEN`, `np.select`, `IF`). With `--json`, in the report's `export`. |
| `--time-limit 30` | Stop starting new searches after 30 seconds and report what was found; the columns not searched to the end are listed (`partial` in JSON). Also for `fit`. |
| `--verbose` | Tell on stderr what the search does for each column. Without it, a one-line progress display is shown when stderr is a terminal. |

For example, on the exoplanets, `regrex scan web/public/examples/exoplanets.csv --tolerance 0.05 --min-match 0.8` finds `period = 366.5 * semimajoraxis^1.5 / sqrt(hoststar_mass)` on 90% of the rows despite catalogue errors.

## Python

```python
import regrex

report = regrex.scan_file("examples/data/invoices.csv", ignore=["invoice"])
for d in report["derived"]:
    print(d["column"], "=", d["formula"], d["exception_rows"])

regrex.describe_file("track.parquet")                               # no search; regrex.describe(df) for a DataFrame
regrex.scan_file("track.parquet", with_="design.csv", quick=True)
regrex.check_report("next_month.csv", report)                       # saved formulas on new data

best = regrex.search({"m": m, "v": v}, energy)[0]   # also takes pandas and polars DataFrames
print(best["formula"])                                # 0.5 * m * v^2

regrex.check(df, "vat", "rate * net")                 # a formula you suspect; fits rate
model = regrex.Regressor().fit(X, y)                  # scikit-learn style: predict, score, formula_
```

`scan` and `scan_file` take the same options as the command line (`depth`, `min_match`, `tolerance`, `max_formulas`, `max_size`, `max_inputs`, `max_params`, `operators`), and `library_only=True` with an optional `domain` to try only the formulas of the built-in library. Wheels for Linux, macOS and Windows, Python 3.9 and later. See the [Python README](crates/regrex-py/README.md).

## AI assistants (MCP)

`regrex mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server with these tools: `scan_dataset`, `describe_table`, `fit_formula`, `fit_values`, `check_formula`, `check_report`, `fill_table` and `check_units`. With Claude Code:

```sh
claude mcp add regrex -- regrex mcp
```

The server reads files only in the folder it is started in, or in those given with `--allow <folder>` (see [what the server can read](docs/mcp.md#what-the-server-can-read)). See [docs/mcp.md](docs/mcp.md) for other clients and [docs/json-output.md](docs/json-output.md) for the output format. [llms.txt](llms.txt) sums up Regrex for language models.

## Rust library

The engine is a Rust library: `regrex-core` searches and checks formulas, `regrex-io` reads files and writes reports.

```rust
use regrex_core::{search, SearchConfig};

let mass = vec![1.0, 2.5, 4.0, 0.8, 7.2, 3.3];
let speed = vec![3.0, 1.2, 7.5, 12.0, 0.6, 4.4];
let energy: Vec<f64> = mass.iter().zip(&speed).map(|(m, v)| 0.5 * m * v * v).collect();

let results = search(&[mass, speed], &energy, &SearchConfig::default()).unwrap();
let names = ["m".to_string(), "v".to_string()];
println!("{}", results[0].expr.display_with(&names)); // 0.5 * m * v^2
```

## How it works, and its limits

Regrex enumerates small formulas over the columns most related to each one, fits their constants, and keeps a formula only when it reproduces the values within the precision written in the file (or within the tolerance you give). The search is robust to wrong rows: it fits on subsets and samples, so a few mistakes do not hide the rule. A formula must hold on enough rows, beat chance (the same formula on the rows shifted against each other) and not be a constant in disguise.

- It is built for exact or nearly exact rules, the kind people and programs write into tables. It is not a statistical model: on noisy data with no exact rule (house prices, iris flowers) it rightly finds nothing.
- Long formulas with many variables (more than about 7 parts) are out of reach of the enumeration unless they are a sum of a few small terms, a quotient of two such sums (with cosines and sines of an input, a product or a difference among the terms), or the square root or exponential of one.
- Each column is searched on its own, so a very wide table takes longer; `--quick` and `--columns` help.

## Benchmarks

`cargo run --release -p regrex-cli --example bench` runs a set of files with known relations and reports how many are found and how many false ones; CI fails if it gets worse. On 24 equations from the Feynman Lectures, Regrex recovers 22 without noise and 20 with 1% noise. On the 119 Feynman equations of SRBench it recovers 76 exactly (64%; PySR 68 with 60 s per equation, gplearn 13, with the same rows) and 57 with 1% noise (48%; PySR 49), splitting long formulas into smaller searches; nested formulas such as Planck's law are where it falls short. See [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

## Development

```sh
cargo test --workspace

# Python bindings
pip install maturin pytest
cd crates/regrex-py && maturin develop && pytest

# Web app
cd web && npm ci && npm run build && npm test
```

## Contributing

Issues and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) to get started and the [Code of Conduct](CODE_OF_CONDUCT.md) before taking part. Report security issues privately as described in [SECURITY.md](SECURITY.md).

## Citing

If you use Regrex in research, please cite it using [CITATION.cff](CITATION.cff) (GitHub shows a "Cite this repository" button).

## License

MIT
