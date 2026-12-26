# Getting started

There are three ways to use Regrex. They run the same engine and give the same results.

## In the browser

Open [dabupr.github.io/regrex](https://dabupr.github.io/regrex/), drop a CSV file or a spreadsheet, or open one of the examples, and press **Find derived columns**. Nothing is installed and your file never leaves your computer: the engine runs in the page.

## On the command line

```sh
cargo install regrex-cli
```

Then point it at a file:

```console
$ regrex scan examples/data/invoices.csv
examples/data/invoices.csv: 60 rows, 8 numeric columns
Text read as categories: product
Rows in order of invoice. Codes: product.

  discount_pct = 100 - 100 * net / subtotal   60/60 rows
                 known formula: Discount in percent
  subtotal     = price * quantity             60/60 rows
                 known formula: Line total (price × quantity)
                 also: price = subtotal / quantity
  vat          = 0.21 * net                   59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 42 is 29.97, formula gives 62.937 (used 0.1 instead of 0.21)
                 known formula: Tax amount with t = 0.21
  total        = net + vat                    59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 17 is 94.3, formula gives 89.3
                 also: net = total - vat
```

`regrex scan` reads CSV, Excel and LibreOffice spreadsheets, JSON, Parquet, Arrow and SQLite. `regrex --help` lists the other commands: `fit` for the formulas of one column, `check` to check a formula you suspect or a saved report on new data, `fill` to fill the empty cells of computed columns, `describe` to see what a table holds, and `mcp` for AI assistants.

## In Python

```sh
pip install pyregrex
```

```python
import regrex

report = regrex.scan_file("examples/data/invoices.csv")
for d in report["derived"]:
    print(d["column"], "=", d["formula"], d["exception_rows"])
```

`regrex.scan(df)` takes a pandas DataFrame or a dict of columns instead of a file. The report is the same JSON as `regrex scan --json`.
