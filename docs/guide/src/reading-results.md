# Reading the results

## Rows and exceptions

`59/60 rows` means the formula gives the value in the file on 59 of the 60 rows where every column it uses has a value. A row matches when the formula is right up to the rounding of the column: `vat = 0.21 * net` matches `0.53` for `net = 2.5`, since `0.525` rounds to it.

The rows that do not match are **exceptions**. Regrex reports a formula when it holds on at least 90% of the rows, so a few exceptions are the point: they are where the data may be wrong.

## Diagnoses

For each exception Regrex tries to reproduce the value in the file from a plausible mistake. It only reports one when recomputing the row with it gives the value in the file, within rounding:

- `used 0.1 instead of 0.21`: another constant;
- another column used in place of one of the inputs;
- digits swapped, a decimal point moved, a sign lost;
- `other_cell`: the value is right, but another cell of the row is wrong.

Without a diagnosis, the report only gives the value the formula expects.

## Confidence

Each formula is `sure`, `likely` or `doubtful`, with the reasons:

- `sure`: it holds on every row, or nearly, with few constants and many rows.
- `likely`: something lowers it, said in brackets, such as `[likely: holds on 98% of 60 rows]` or `a second formula for other rows`.
- `doubtful`: few rows, many fitted constants, or an input that barely varies and may stand in for a constant.

## Badges and notes

- `known formula: Tax amount with t = 0.21`: the formula is one of the library's; the constants it takes are given.
- `also: net = total - vat`: the same relation solved for another column.
- `other rows: 0.1 * net (24 rows, where year >= 2023)`: a second formula for some of the rows, and the rule that picks them out.
- `about ... (within w)`: an approximate relation, which holds only to within that error.
