# Check formulas on new data

A scan finds the rules of a table once. When next month's export arrives, the question is whether its rows still follow them. Save the report of the first scan:

```console
$ regrex scan examples/data/invoices.csv --json > invoices-report.json
```

and check it on the new file, without searching again:

```console
$ regrex check examples/data/tax_change.csv --report invoices-report.json
examples/data/tax_change.csv: 60 rows, formulas of invoices-report.json

  missing_columns discount_pct = 100 - 100 * net / subtotal   (no numeric column "discount_pct")
  missing_columns subtotal = price * quantity   (no numeric column "subtotal")
  worse           vat = 0.21 * net   60% of rows (was 98%)
      row 4: 3.09 instead of 6.489 (used 0.1 instead of 0.21)
      row 5: 6.72 instead of 14.112 (used 0.1 instead of 0.21)
      row 9: 11.44 instead of 24.024 (used 0.1 instead of 0.21)
      and 21 more rows
  missing_columns total = net + vat   (no numeric column "total")
```

Each formula `holds`, got `worse` (it lost more than 2% of its rows), is `broken` (it holds on less than half), or cannot be checked because the new file lacks a column. Here the VAT rate changed to 0.1 on 24 rows.

Rows whose inputs fall outside the values a formula was found on are listed too (`rows outside the range it was found on`): there the formula was never seen to hold.

## A formula you already know

To test a formula of your own, open **Test your own formula** in the browser, pick the column and type the formula with column names, such as `rate * net`: any other name is a constant that Regrex fits for you. Assistants do the same with the MCP tool `check_formula`.
