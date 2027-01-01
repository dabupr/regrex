# Find the formulas in a spreadsheet

[`examples/data/invoices.csv`](https://github.com/dabupr/regrex/blob/main/examples/data/invoices.csv) is a small invoice export: a price, a quantity, a discount, a subtotal, a net amount, VAT and a total. Two rows hold a mistake. Nobody told Regrex how the columns relate.

## What the table holds

`regrex describe` tells what each column is before any search:

```console
$ regrex describe examples/data/invoices.csv
examples/data/invoices.csv: 60 rows, 9 columns
Rows in order of invoice. Codes: product.

  invoice       order        60 values, 1001 to 1060
  product       code         8 values
  price         measurement  10 values, 0.99 to 99.9
  quantity      code         12 values, 1 to 12
  discount_pct  code         3 values, 0 to 10
  subtotal      measurement  37 values, 2.5 to 799.2
  net           measurement  49 values, 2.38 to 799.2
  vat           measurement  50 values, 0.5 to 167.83
  total         measurement  50 values, 2.88 to 967.03
```

## The formulas

```console
$ regrex scan examples/data/invoices.csv
examples/data/invoices.csv: 60 rows, 8 numeric columns
Text read as categories: product
Rows in order of invoice. Codes: product.

  subtotal = price * quantity                         60/60 rows
             known formula: Line total (price × quantity)
             also: price = subtotal / quantity
  net      = 0.01 * subtotal * (100 - discount_pct)   60/60 rows
  vat      = 0.21 * net                               59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 42 is 29.97, formula gives 62.937 (used 0.1 instead of 0.21)
             known formula: Tax amount with t = 0.21
  total    = net + vat                                59/60 rows   [likely: holds on 98% of 60 rows]   exception: row 17 is 94.3, formula gives 89.3
```

Each line is a column computed from others, with the rows it holds on. Read it from the bottom:

- `total = net + vat` holds on 59 of 60 rows. Row 17 says 94.3 where the formula gives 89.3: a typing mistake, off by exactly 5.
- `vat = 0.21 * net` breaks on row 42, and Regrex reproduced the mistake: that row used a rate of 0.1. When it can recompute the wrong value from a plausible slip (another constant, another column, swapped digits), it says so; otherwise it only gives the value the formula expects.
- `net = 0.01 * subtotal * (100 - discount_pct)` is the subtotal less its discount in percent.
- `also: price = subtotal / quantity` is the same relation solved for another column. Regrex lists it once instead of twice.
- `known formula` means the formula is one of the [1,000+ formulas of the library](https://dabupr.github.io/regrex/library.html).

## When a column mixes two rules

In [`examples/data/tax_change.csv`](https://github.com/dabupr/regrex/blob/main/examples/data/tax_change.csv) the VAT rate changed during the period:

```console
$ regrex scan examples/data/tax_change.csv
examples/data/tax_change.csv: 60 rows, 4 numeric columns
Rows in order of invoice.

  year = 2020 + (invoice + 4) mod 5   60/60 rows
  vat  = 0.21 * net                   36/60 rows   [likely: a second formula for other rows]
         known formula: Tax amount with t = 0.21
         other rows: 0.1 * net (24 rows, where year >= 2023)
```

The 24 rows that break `0.21 * net` follow `0.1 * net`, and Regrex found the column that tells them apart: `year >= 2023`.

## For programs

`--json` prints the same results as JSON, with every exception, its diagnosis and the range of values each formula was checked on. `--agent` prints a compact report written for an AI agent that judges the results. Both are described in [docs/json-output.md](https://github.com/dabupr/regrex/blob/main/docs/json-output.md).
