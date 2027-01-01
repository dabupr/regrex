# Check formulas on new data

A scan finds the rules of a table once. When next month's export arrives, the question is whether its rows still follow them. Save the report of the first scan:

```console
$ regrex scan examples/data/invoices.csv --json > invoices-report.json
```

and check it on the new file, without searching again:

```console
$ regrex check examples/data/tax_change.csv --report invoices-report.json
examples/data/tax_change.csv: 60 rows, formulas of invoices-report.json

  missing_columns subtotal = price * quantity   (no numeric column "subtotal")
  missing_columns net = 0.01 * subtotal * (100 - discount_pct)   (no numeric column "subtotal", "discount_pct")
  worse           vat = 0.21 * net   60% of rows (was 98%)
      row 4: 3.09 instead of 6.49 (used 0.1 instead of 0.21)
      row 5: 6.72 instead of 14.11 (used 0.1 instead of 0.21)
      row 9: 11.44 instead of 24.02 (used 0.1 instead of 0.21)
      and 21 more rows
  missing_columns total = net + vat   (no numeric column "total")
```

Each formula `holds`, got `worse` (it lost more than 2% of its rows), is `broken` (it holds on less than half), or cannot be checked because the new file lacks a column. Here the VAT rate changed to 0.1 on 24 rows.

Rows whose inputs fall outside the values a formula was found on are listed too (`rows outside the range it was found on`): there the formula was never seen to hold.

## A formula you already know

To test a formula of your own, give it to `regrex check` with `--formula`, written with column names. Any other name is a constant that Regrex fits for you:

```console
$ regrex check examples/data/invoices.csv --formula "vat = rate * net"
examples/data/invoices.csv: 60 rows, 8 numeric columns
Text read as categories: product
Rows in order of invoice. Codes: product.

  vat = 0.21 * net   59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 42 is 29.97, formula gives 62.94 (used 0.1 instead of 0.21)
        known formula: Tax amount with t = 0.21

Fitted constants: rate = 0.21
```

A column whose name has spaces is written as it is (`tip = 0.15 * total bill`), or in quotes or backticks (`"total bill"`, `` `Sales Q1` ``). A name written in another case (`Net`) is read as the column, and a constant that looks like a misspelled column is warned about first (`nett is not a column of the file, so it was fitted as a constant; did you mean net?`), so a typo does not pass for a constant. In the browser, open **Test your own formula**, pick the column and type the formula. Assistants do the same with the MCP tool `check_formula`, and Python with `regrex.check`.

## Fill the gaps and fix the wrong cells

The same formulas can repair a file. `examples/data/invoices_gaps.csv` is the invoices file with two totals left empty and one VAT typed wrong. `regrex fill` fills the empty cells from their formula, written the way the column writes its values, and lists the cells that break a formula:

```console
$ regrex fill examples/data/invoices_gaps.csv --report invoices-report.json --overwrite --json
[
  {
    "column": "subtotal",
    "formula": "price * quantity",
    "filled": 0,
    "breaks": 0,
    "replaced": 0
  },
  {
    "column": "net",
    "formula": "0.01 * subtotal * (100 - discount_pct)",
    "filled": 0,
    "breaks": 0,
    "replaced": 0
  },
  {
    "column": "vat",
    "formula": "0.21 * net",
    "filled": 0,
    "breaks": 2,
    "breaks_rows": [
      10,
      42
    ],
    "replaced": 1,
    "ambiguous": 1
  },
  {
    "column": "total",
    "formula": "net + vat",
    "filled": 2,
    "breaks": 2,
    "breaks_rows": [
      10,
      17
    ],
    "replaced": 1
  }
]
```

Both empty totals are filled. With `--overwrite`, the wrong cells are replaced too, when the row tells which cell is wrong: on row 10 the VAT breaks `vat = 0.21 * net` and also `total = net + vat`, so the VAT is the wrong cell and is replaced; on row 17 only the total breaks its formula. Row 42 is left as it is (`ambiguous`): its VAT was charged at 10%, and the total adds up with it, so replacing it would break the total. Without `--json`, the repaired file goes to `--output` (or to the screen) and this summary is written in words; `--flag` adds a `<column>_regrex` column saying `filled`, `breaks`, `replaced` or `ok` on each row, to review the changes in a spreadsheet.

The repaired file follows the formulas again:

```console
$ regrex fill examples/data/invoices_gaps.csv --report invoices-report.json --overwrite > repaired.csv
$ regrex check repaired.csv --report invoices-report.json
repaired.csv: 60 rows, formulas of invoices-report.json

  holds           subtotal = price * quantity   100% of rows (was 100%)
  holds           net = 0.01 * subtotal * (100 - discount_pct)   100% of rows (was 100%)
  holds           vat = 0.21 * net   98% of rows (was 98%)
      row 42: 29.97 instead of 62.94 (used 0.1 instead of 0.21)
  holds           total = net + vat   100% of rows (was 98%)
```

Without `--report`, `regrex fill` scans the file first. Only formulas at least `likely` change cells (`--min-confidence sure` for the surest only), and formulas that link a row to the previous one or whose constants change from run to run are left as they are, with the reason. A column with empty cells that no formula gives, but that a formula reads, is filled by solving that formula for it: with `discount = 1 - total / (units * price)`, an empty total becomes `(1 - discount) * units * price`, kept only where it gives the discount back and, when the discount is rounded, where no other total would.
