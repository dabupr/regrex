# JSON output

`regrex scan --json`, `regrex fit --json`, the Python package and the MCP server all return the same JSON. Every report has a `schema_version`; it is `1` today. Within a version, fields may be added but existing fields keep their name and meaning, so programs can rely on them. Version 1 is the same in 0.1.0 and 0.2.0: 0.2.0 only adds fields (`structure`, `category_columns`, `converted_columns`, `derived[].regime`, `between_rows`, `within`, `copy_of`, `text_relations`, `near_misses`, `not_found`, `quick`, `joined`); later versions add `tolerance`, `derived[].more_formulas`, `derived[].checked_range`, `derived[].when`, `derived[].with_dates` and `rules` to scan reports (and `rules` to agent reports and descriptions), `more` to agent reports, and `ranked_by` and `within_1pct` to fit reports.

Rows are counted from 1, starting at the first row after the header, as a spreadsheet user would count data rows. Numbers that are not finite are written as `null`.

## Scan report

Returned by `regrex scan --json`, `regrex.scan()`, `regrex.scan_file()` and the `scan_dataset` tool.

```json
{
  "schema_version": 1,
  "file": "examples/data/invoices.csv",
  "rows": 60,
  "columns": ["price", "quantity", "discount_pct", "subtotal", "net", "vat", "total"],
  "skipped_columns": ["product"],
  "converted_columns": [],
  "derived": [
    {
      "column": "vat",
      "formula": "0.21 * net",
      "inputs": ["net"],
      "complexity": 3,
      "matched_rows": 59,
      "checked_rows": 60,
      "match_ratio": 0.9833333333333333,
      "confidence": "likely",
      "confidence_reasons": ["holds on 98% of 60 rows", "no fitted constant"],
      "exception_rows": [42],
      "exceptions": [
        {
          "row": 42,
          "actual": 29.97,
          "expected": 62.94,
          "diagnosis": {
            "kind": "wrong_constant",
            "description": "used 0.1 instead of 0.21",
            "formula": "0.1 * net"
          }
        }
      ],
      "known": {
        "id": "tax_amount",
        "name": "Tax amount",
        "domain": "finance",
        "description": null,
        "expression": "p * t",
        "output": { "symbol": "tax", "name": "tax amount", "unit": "currency", "column": "vat", "value": null },
        "variables": [
          { "symbol": "p", "name": "net amount", "unit": "currency", "column": "net", "value": null },
          { "symbol": "t", "name": "tax rate", "unit": "1", "column": null, "value": 0.21 }
        ],
        "changed_constant": null,
        "exact": false,
        "source_title": "Value-added tax (Wikipedia)",
        "source_url": "https://en.wikipedia.org/wiki/Value-added_tax"
      },
      "other": null,
      "copy_of": null
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `file` | The file that was read (`<data>` for in-memory tables). |
| `rows` | Number of data rows. |
| `columns` | Numeric columns that were analysed. |
| `skipped_columns` | Columns left out because they are not numeric. |
| `sheets` | The sheets of a workbook or the tables of a SQLite database, when it has more than one, so the others can be read with `--sheet` (`sheet` in MCP and Python). Absent otherwise. The agent report and `describe` have it too. |
| `rows_with_extra_cells` | Rows (counted from 1, at most 100) with more cells than the header has names, the extra ones not empty: most often a comma inside a value that is not quoted (`$8,169.69`), which moves the cells after it. The extra cells are left out. Absent when none. The agent report and `describe` have it too. |
| `sheet` | The sheet or table read, when the file has two or more (see `sheets`); absent otherwise. The agent report and `describe` have it too. |
| `sheet_read` | The sheet read when no `--sheet` was given and the first one has fewer than two numeric columns (a cover, a summary, a list of customers with an ID): the first sheet that has two or more; absent otherwise. The agent report and `describe` have it too. |
| `ignored_columns` | Columns left out on request (`--ignore`, MCP and Python `ignore`), as they were asked for; absent when none. The agent report and `describe` have it too. |
| `lines_above_header` | Lines (or sheet rows) above the header of a CSV file or a spreadsheet that were left out, such as a title, a date and a blank line (absent when there were none). Rows are counted from the first row after the header. The agent report and `describe` have it too. |
| `total_row_left_out` | `true` when the last row was left out because it sums up the rows above (a spreadsheet's `Total` or `Average` line): at least two of its numbers are the sums of their columns, or their averages when the row says `Average` or has more decimals than the column; one is enough when its first text cell says `Total`, `Sum` or `Average`. Absent otherwise. The agent report and `describe` have it too. |
| `header_rows_left_out` | Rows that repeat the header, as files joined one after another have, that were left out (absent when none). Row numbers count the rows that are left. The agent report and `describe` have it too. |
| `lines_below_data` | Notes at the end of the file that were left out: rows, past blank ones, that are a single sentence in the first column (`Source: ...`), not a value that column has above. Absent when none. The agent report and `describe` have it too. |
| `second_header_line` | `true` when the header takes two lines, a line of groups (`Sales,,Costs,`, often merged cells) above the column names (`Q1,Q2,Q1,Q2`, or years): the names join them (`Sales Q1`). Absent otherwise. The agent report and `describe` have it too. |
| `formulas_without_values` | Columns of a workbook that hold formulas but no saved values, as a file written by a script (openpyxl, a report generator) does: `[{"column": "net", "formula": "qty * price"}]`. The formula is in column names when it only uses cells of its own row, else as written in the sheet (`=SUM(E$4:E4)`). Absent when there are none. The agent report and `describe` have it too. |
| `category_columns` | Text columns read as categories (codes, names, types): they can decide which formula applies and appear in split rules, but are never computed with. |
| `structure` | How the table is laid out: `groups` (columns that split the rows into independent sequences, such as line and track), `order` (the column that orders the rows within each group, such as a chainage or a time, or `null`) and `roles[]`, one per column: `column`, `role` (`constant`, `flag`, `group key`, `order`, `regime`, `code`, `identifier` or `measurement`), `category`, `distinct` and `mean_run` (average rows a value holds along the order). |
| `converted_columns` | Columns whose cells are not plain numbers but were read as numbers: `column` (as written in the file) and `read_as`, one of `true/false as 1/0`, `times as minutes`, `dates as days since 1970-01-01`, `dates and times as minutes since 1970-01-01` or `numbers in <unit>`. |
| `derived[].column` | A column that is computed from others. |
| `derived[].formula` | Its formula, written with column names. |
| `derived[].with_dates` | When the formula uses dates (read as days or minutes since 1970-01-01), the same formula written for a reader, with a date near the data and differences in days, hours, minutes or seconds: `2024-03-01 00:00 + 2 min * km` for `2 * km + 28487520`, `(ts − 2024-03-01 00:00, in s)` for `60 * ts - 1709251200`. Absent otherwise, and when the dates cancel out (`issued + 30`). `formula` stays the one to check or export. |
| `derived[].inputs` | Columns the formula uses. |
| `derived[].complexity` | Weighted size of the formula; smaller is simpler. |
| `derived[].matched_rows` | Rows that follow the formula, within the rounding of the column. |
| `derived[].checked_rows` | Rows with no missing value in the column or its inputs. |
| `derived[].match_ratio` | `matched_rows / checked_rows`. |
| `derived[].confidence` | How sure the formula is: `sure` (exact or nearly so on at least 50 rows, with at least 30 rows per fitted constant), `likely` (a caveat: some exceptions, fewer rows, an approximate relation or a second formula for other rows) or `doubtful` (fewer than 20 rows, fewer than 10 rows per fitted constant, or more than 5% of rows broken). A fitted constant is one no one writes by hand (`0.0795775`, not `0.21` or `1 / (4 * π)`); a formula fitted again on each run of rows spends its constants on every run. |
| `derived[].confidence_reasons` | Why, in short phrases such as `holds on all 1000 rows` or `2 fitted constants on 40 rows`. The text report shows the ones that lowered the level after the formula, as `[likely: holds on 96% of 2000 rows]`. |
| `derived[].exception_rows` | Every row that breaks the formula. |
| `derived[].exceptions` | Value in the file and value the formula gives, for the first 100 exceptions. |
| `derived[].off_by` | Only when most rows that break the formula (20 or more) miss it by one of at most 6 fixed amounts, as a surcharge the formula leaves out: each `amount` (the file minus the formula) and its `rows`, most rows first. |
| `derived[].exceptions[].diagnosis` | The most likely mistake, or `null` when no simple mistake reproduces the value. |
| `….diagnosis.kind` | One of `rounding`, `typo`, `sign`, `factor`, `wrong_constant`, `wrong_variable`, `swapped_variables`, `missing_operation`, `missing_term`, `wrong_operation`, `swapped_operands`, `other_cell`, `midnight`, `zero`, `other_formula`, `fixed_amount` (one of the amounts of `off_by`). New kinds may be added. |
| `….diagnosis.description` | What went wrong, in English. |
| `….diagnosis.formula` | The formula the row follows instead, when the mistake is in the formula. |

| `derived[].other` | A second formula followed by many of the exceptions, when the column mixes two kinds of rows, or `null`: its `formula`, the `rows` that follow it and the `split` rule that tells them apart (`column`, `rule` such as `year >= 2023`, `accuracy`), or `null` when no column does. Without a split rule, both formulas are as simple as each other and each holds on at least 10% of the rows. |
| `derived[].more_formulas` | Only with `--max-formulas` above 2 (MCP and Python `max_formulas`) and when found: further formulas, after `other`, for rows that follow neither (a third tax rate), each shaped like `other`. Rows of every formula are listed in `exception_rows`; those that follow none are the mistakes. |
| `derived[].copy_of` | When the column is a copy of another one (the same values, maybe shifted, negated or scaled by a power of ten, 60 or 3600, such as `serial + 1` or `1000 * km`), that column; otherwise `null`. Copies are found before the search, are not used as inputs, and the text report lists them apart under "Copies of other columns". |
| `derived[].regime` | When the formula changes with a text column (a curve type, a country), that `column` and one entry per value in `pieces[]`: `value`, `formula` (a formula, a constant, `constant per run`, `constant along stretches`, or a shape such as `c0 + c1 * pk, constants per run` whose constants are fitted on each run of rows), `per_run`, `rows`, `matched_rows`, `runs` (for per-run pieces) and `within` (for approximate pieces). A piece can also be a slope over each stretch (`100 * slope of z over pk on each stretch`), as on the grades between vertical curves. `formula` then sums up every piece. Absent otherwise. |
| `derived[].between_rows` | `true` when the formula links each row to the previous one in the order of the table: a running total (`previous balance + amount`), a chainage that grows by the distance between consecutive points, or a slope over each stretch. Absent otherwise. |
| `derived[].within` | For an approximate relation, the largest error on the matched rows: a gradient given with 4 decimals next to heights computed with 15 holds only to within about 1% of its usual size, and the formula then starts with `about`. Absent when the formula holds exactly, up to rounding. |
| `derived[].rounding` | How the column is written when it is not plain rounding to its decimals, the same on every row: `truncated to 2 decimals`, `rounded up to whole numbers`, `rounded down to 1 decimal`, `in steps of 0.05`, a mix such as `rounded to 2 decimals on 60% of rows, truncated on 40%`, or `within 0.01` for a value measured rather than computed. The rule is also at the end of `formula`, and the rows that follow it count as matched. Absent otherwise. |
| `derived[].checked_range` | For each numeric input of the formula (not a text category), then the column itself: `column`, `min` and `max` over the rows that follow the formula. A new value outside it is an extrapolation: the formula was never seen to hold there. `regrex check` flags such rows (`outside_range`). |
| `derived[].when` | When the formula is a product with a column holding only 0 and 1 (an on/off state), the same relation said as a condition: `column`, that column, and `formula`, the formula on the rows where it is 1 (it is 0 elsewhere). `2.5 * brake_on * speed` gives `{ "column": "brake_on", "formula": "2.5 * speed" }`, and `light_on + light_on * code` gives `1 + code`. The text report adds `that is: 2.5 * speed when brake_on = 1, else 0`. A formula that is not 0 where the column is 0 gets `otherwise` too, when both cases read simpler than the formula: `-0.1 * price * (member - 10)` gives `{ "column": "member", "formula": "0.9 * price", "otherwise": "price" }` (`that is: 0.9 * price when member = 1, else price`). Absent otherwise. |
| `derived[].equivalent` | The same relation solved for its other columns, each with `column` and `formula`: `target = m * g * z` lists `m = target / (g * z)` and the others here, and those columns get no entry of their own in `derived` (nor in `not_found`). The form listed is the one for a column named like a result (`target`, `total`, `y`…), then the simplest, then the column furthest right. An input with empty cells and no formula of its own is listed too, solved from this formula when it appears once in it (`Total = (1 - Descuento) * Unidades * Precio`): the form `regrex fill` fills it with. Absent when the relation has one form. |
| `text_relations[]` | Relations between text columns, found on the cells as written: `column`, `formula` (`line + "|" + track`, `one to one with name`, or `set by code` when each value of `code` goes with one value of `column`, as each platform code with one line; pairs that follow from two others are left out), `inputs`, `matched_rows`, `checked_rows`. Absent when there are none. Numbers inside text (`SIG1234`, `1/8,5`, `POINT (x y)`, lists) are read as columns of their own named `column#num`, `column#ratio`, `column#x`/`#y`/`#z` and `column#count`, listed in `converted_columns`, and are searched like any other column. |
| `rules[]` | Flags (columns with two values, such as 0 and 1 or `yes` and `no`) and categories (text columns with up to 8 values) set by a condition on other columns, which the formula search does not look at: `column`, `rule`, `inputs`, `matched_rows`, `checked_rows`, `wrong_count` and `wrong_rows` (the first 10 rows that break it, from 1; absent when none does). The rule is one of: a map from one column (`1 when who = man, else 0`, `1 when pclass in {1, 2}, else 0`), thresholds along one column (`1 when mpg >= 4, else 0`; `low when income < 20000; mid when 20000 <= income < 50000; high when income >= 50000`), one column above another (`1 when delivered > due, else 0`), two conditions that must both hold (`1 when sibsp = 0 and parch = 0, else 0`), or one label set apart and the others by one column (`child when age < 16; otherwise man when sex = male; woman when sex = female`). A rule on one column may break on up to 1% of the rows (and a tenth of the rows of its rarest label); a rule on two columns holds on every row and is checked on at least 100. A label that comes in fewer than 5 runs of consecutive rows gives no rule, since in a log or a sorted table neighbouring rows are alike in every column. Columns that go one to one with a column that is not a flag (`pclass` and `class`) are left to the formula search and the text relations. Absent when there are none. |
| `quick` | Only for a quick scan (`--quick`): `sample_rows` (rows every column was searched on), `max_broken_share` (with 95% confidence, a formula that matched every sampled row is broken by less than this share of all rows: 3 / `sample_rows`), `not_searched` (columns without a formula on the sample, not searched on all rows, and so not in `not_found`) and `dropped` (formulas found on the sample that did not hold on all rows). Every formula in `derived` was confirmed on all rows. |
| `partial` | Only when the scan was cut short by `--time-limit` (or, in the MCP server, `time_limit_s` or a cancel): `reason` (`time_limit` or `cancelled`) and `not_searched`, the columns whose search was stopped or never started. Formulas in `derived` are complete and checked; a column in `not_searched` may still have one that was not found. Also in agent reports. |
| `export` | Only with `--export` (MCP and Python: `export`): the formulas as code. `language` (`sql`, `python` or `excel`), `code` (the whole query, function or list of formulas to paste) and `columns`, one per derived column and then one per rule of `rules`, with `column`, `code` (the expression alone) and `note` (what it leaves out, such as the rows of a second formula that no rule tells apart, or why it is `not exportable`). |
| `tolerance` | Only when a relative tolerance was given (`--tolerance`, MCP and Python `tolerance`), for measured data: a row matches when the formula is within this share of its value (`0.01` is 1%), and not only within the column's rounding. Without it only formulas that are exact up to rounding are reported. |
| `joined` | Only when a second file was given (`--with`, MCP `with`, Python `with_`): its `file` and `name` (a column of it whose name the first file also has is called `column (name)`), the `keys` matched on, `matched_rows` of `rows`, and `repeated_rows`, rows of the second file left out because their keys repeat an earlier row. When the files share no key but both give coordinates, each row of the smaller file is matched to the nearest point of the other one (among rows with the same shared text columns): `keys` then ends with the coordinates, as `(x, y) ~ (geom#x, geom#y)`, `rows` counts the rows of the smaller file and `median_distance` gives the median distance between matched points. When the other file is a line with a chainage (a track every metre with its PK), `along` names the columns added with where each point falls along it and how far to its right, such as `pk along line` and `side of line`. |
| `near_misses[]` | Formulas the scan found but did not report, most rows matched first (at most 3 per column): where to look next. Each has `column`, `formula`, `inputs`, `complexity`, `matched_rows`, `checked_rows`, `match_ratio`; `reason`, why it was not reported: `coverage` (too few rows match), `usual_value` (right mostly where the column has its most common value, often 0) `no_split_rule` (it fits the rows that break the column's first formula, but no other column tells them apart) or `other_values` (the column holds one value, often 0, on most rows, and the formula is for the other rows: `checked_rows` counts only those); `reason_text`, the same in words; `holds_when`, a rule on another column that picks out the rows where it holds (`column`, `rule`, `accuracy`) or `null`; `regime`, the regime it was searched within, or `null`; `missed_count`, the checked rows where it fails, and `missed_rows`, the first 20 of them. Only formulas that hold on at least half of the rows they were checked on (and of the rows that differ from the column's most common value) are kept. |
| `trends[]` | For measurement columns with no formula, the best simple approximate relation with one or two other measurements, when it explains at least 40% of the column on held-out rows: `column`, `formula` (a line in one or two inputs, `a * x^b` or `a + b * log(x)`, with 3 significant digits), `inputs`, `r2_holdout` (share of the variation explained by 4-fold cross-validation: each row is predicted by a fit on the other three quarters, one row of every four held out at a hashed place so the holdout can't line up with interleaved groups), `typical_error` (median absolute error there, in the column's units) and `rows`. Each pair of columns is said once. Identifiers, codes and columns with fewer than 10 values are left out, as are columns computed from the target. An order column is never a trend's target, but when its values repeat (the year of a panel of countries) it may be an input. A trend is a correlation, never a formula. Absent when there is none. |
| `not_searched[]` | When the scan was limited to some columns (`--columns`, MCP `columns`), those of them it does not search for a formula: `column`, `reason` (`category` for text read as labels, `flag` for a yes/no column, `constant`) and `note`, the same in words, saying whether a rule that sets it is in `rules`. Absent when there is none. |
| `not_found[]` | Each column that was searched without finding a formula: `column`, and `inputs_tried`, the columns tried as its inputs (the ones that predict it best, at most 5 and sometimes one more). A formula over any other column cannot have been found. Constants, flags (two values) and copies are not searched, so they are not listed. |
| `derived[].known` | The formula from the [library of known formulas](https://dabupr.github.io/regrex/library.html) that the column follows, or `null`. |
| `known.id`, `known.name`, `known.domain` | Which library formula it is; see `crates/regrex-formulas/library/`. |
| `known.expression` | The library formula, in its own symbols. |
| `known.output`, `known.variables[]` | Each symbol with its name and unit, and the `column` it was matched to, or the constant `value` the data uses for it (the tax rate above). |
| `known.changed_constant` | When the data follows the formula with a different constant, such as `g = 10` instead of `9.80665`: its `id`, `library_value` and `value`. |
| `known.exact` | Whether every variable is a column and no constant changed. |
| `known.source_title`, `known.source_url` | Where the formula comes from. |

A formula is only named when the column names agree with the library (`price`, `vat`, `velocity`…) or the formula is specific enough not to be a coincidence, so `a * b` alone is not called "line total".

A diagnosis is never a guess: Regrex recomputes the row with the mistake and only reports it when it gives the value in the file, within the rounding of the column. `other_cell` means the value is fine but another cell of the row is wrong, for example a wrong total that also breaks `net = total - vat`.

The `check_formula` MCP tool returns one `derived` entry for the formula it was given, even when few rows match.

## Agent report

Returned by `regrex scan --agent` and the `scan_dataset` tool with `"format": "agent"`. The scan report above is written for a person; this one is for an AI agent that judges the results: whether a formula makes sense for what the columns hold, whether a near miss is a real rule of part of the data, which columns to search again. It is compact JSON on one line, with its own `agent_schema_version` (`1` today), and holds everything needed to judge without searching again. Regrex computes all of it; it does not ask an AI.

| Field | Meaning |
| --- | --- |
| `structure`, `text_relations`, `rules`, `joined`, `quick`, `tolerance` | As in the scan report. With `quick`, columns without a formula on the sample have `not_searched: "not_on_sample"` and are not in `unexplained`. |
| `columns[]` | Every column of the file, in order: `name`; `kind`, `number` or `text`; `read_as` when the cells were converted (`times as minutes`); `distinct` values (counted up to 1000); `missing` cells; `min` and `max` for numbers, and `min_as_written` and `max_as_written` for dates and times read as numbers (`2019-02-28 23:29:03`); `increasing` (a row number, an ID or a distance along a line); `searched`, and `not_searched` when it was not: `text`, `constant`, `flag` (two values), `copy` or `not_requested`. |
| `found[]` | Each formula: `column`, `formula`, `inputs`, `complexity`, `matched_rows`, `checked_rows`; `exact`, whether it gives the exact values rather than values within rounding; `max_error` and `median_error`, the largest and median absolute difference on the matched rows; `copy_of`; `known`, the id of the library formula it is; `other`, a second formula with its number of `rows` and the rule (`when`) that picks them out; `more`, further formulas shaped like `other` (only with `max_formulas` above 2); `wrong_count`, the rows that follow neither, and `wrong`, the first 10 with `actual`, `expected` and the `likely` mistake; `equivalent`, the same relation solved for its other columns (as `"m = target / (g * z)"`), which are not listed apart; `checked_range`, `when` and `with_dates`, as in the scan report. |
| `near_misses[]` | As in the scan report, with `holds_when` as the rule's text and at most 10 `missed_rows`. |
| `trends[]` | As in the scan report. |
| `unexplained[]` | Columns searched without a formula, with the `inputs_tried`. |
| `notes` | A few sentences on how to read the report. |

## Table description

Returned by `regrex describe --json`, the MCP tool `describe_table` and Python's `describe_file`. Nothing is searched: it tells an agent what the table holds, so it can decide what to scan. It has its own `describe_schema_version` (`1` today).

| Field | Meaning |
| --- | --- |
| `file`, `rows` | The file and its data rows. |
| `columns[]` | As in the agent report; `searched` tells whether a scan would search the column, and `not_searched` why not. |
| `structure`, `converted_columns`, `text_relations`, `rules`, `joined` | As in the scan report. |

## Fit report

Returned by `regrex fit --json` and the `fit_formula` and `fit_values` tools; `regrex.search()` returns its `candidates` list.

```json
{
  "schema_version": 1,
  "target": "E",
  "inputs": ["m", "v"],
  "rows": 8,
  "ranked_by": "r2",
  "candidates": [
    { "formula": "0.5 * m * v^2", "complexity": 7, "mse": 0.0, "r2": 1.0, "max_abs_error": 0.0, "exact": true, "within_1pct": 1.0, "known": { "id": "kinetic_energy", "name": "Kinetic energy", "…": "…" } }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `target` | The column explained. |
| `inputs` | Columns that formulas may use. |
| `rows` | Rows used; rows with missing values are left out. |
| `ranked_by` | `r2`: the candidates are a Pareto front, best score first, where each formula is more accurate than every simpler one. `within_1pct`: the target holds positive values spanning two orders of magnitude or more (periods of planets from hours to centuries), where the largest values and a few outliers decide the squared error; the candidates are then ranked by the share of rows they reproduce within 1%, and a power law fitted robustly in log space (`c * a^p * b^q` with `p` and `q` halves or thirds, rows far from it left out of the fit) is added to them. |
| `candidates` | The formulas, best first (see `ranked_by`). |
| `candidates[].formula` | The formula, with fitted constants. |
| `candidates[].complexity` | Weighted size; smaller is simpler. |
| `candidates[].mse` | Mean squared error. |
| `candidates[].r2` | Coefficient of determination (1 is a perfect fit). |
| `candidates[].max_abs_error` | Largest absolute error over the rows. |
| `candidates[].exact` | Whether the formula reproduces the data up to floating point error. |
| `candidates[].within_1pct` | Share of rows (0 to 1) the formula reproduces within 1%. |
| `candidates[].known` | The known formula it matches, or `null`; same fields as in a scan report. |
| `rule` | When the target takes a few values set by conditions on the inputs, the rule that sets it (`"4.99 when subtotal < 50, else 0"`), with the fields of an entry of a scan report's `rules`; the smooth formulas in `candidates` then only imitate its steps. Absent otherwise. |

## Check report

Returned by `regrex check FILE --report SAVED.json --json`, the `check_report` tool and `regrex.check_report()`. Every formula of a saved scan report (`regrex scan --json` or `--agent`) is checked on a new file as it was written: nothing is searched and no constant is fitted again. Use it on next month's export to see whether the rules found before still hold. The saved report's `tolerance`, if any, is used again.

```json
{
  "schema_version": 1,
  "file": "invoices_december.csv",
  "report": "invoices.json",
  "report_file": "invoices.csv",
  "rows": 60,
  "checks": [
    { "column": "vat", "formula": "0.21 * net", "status": "worse", "match_ratio_before": 0.98, "match_ratio": 0.65, "result": { "column": "vat", "…": "…" } }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `report`, `report_file` | The saved report, and the file it was made from. |
| `checks[].status` | `holds` (on at least as many rows as before, give or take 2% of them), `worse` (on fewer), `broken` (on less than half the rows), `missing_columns` (the file lacks a column the formula uses) or `not_checkable` (a formula with constants fitted per run of rows, between consecutive rows, or approximate, which cannot be checked from its text). A formula per value of a category (`by segment: staff: 0; retail: 0.1 * amount`) is checked as the rule it is, with its check in `rule`. |
| `checks[].reason` | Why, for `missing_columns` and `not_checkable`. |
| `checks[].match_ratio_before`, `checks[].match_ratio` | Share of rows the formula matched in the saved report, and now. |
| `checks[].outside_range` | Data rows of the new file with an input outside the `checked_range` the saved report gives for the formula: whether or not the formula holds there, it was never checked on such values. Absent when there are none, or when the saved report has no `checked_range`. |
| `checks[].result` | The check on the new file, with the same fields as a derived column of a scan report: the rows that break the formula and their diagnosis (`used 0.23 instead of 0.21`). |
| `checks[].rule` | For a formula per category, or a saved rule of a flag or a category (listed after the formulas, with the rule as `formula`): its check on the new file, as an entry of `rules` (`matched_rows`, `checked_rows`, `wrong_count`, `wrong_rows`). |

## Fill summary

Returned by `regrex fill FILE --json` instead of the repaired file: one entry per formula, saying what was done to its column.

```json
[
  { "column": "total", "formula": "vat + net", "filled": 2, "breaks": 1, "breaks_rows": [31], "replaced": 0 },
  { "column": "price", "formula": "(total - vat) / qty", "filled": 0, "breaks": 0, "replaced": 0, "skipped": "the formula is only doubtful: …" }
]
```

| Field | Meaning |
| --- | --- |
| `filled` | Empty cells filled from the formula. |
| `breaks`, `breaks_rows` | Cells whose value breaks the formula, and the data rows (from 1) of the first 20. |
| `replaced` | Cells that broke the formula and were replaced (`--overwrite`). |
| `ambiguous` | Cells that broke the formula but were left as they are with `--overwrite`: their row breaks other formulas too and the wrong cell cannot be told, or replacing it would break a formula that holds there. Absent when 0. |
| `column`, `formula` | The column filled, and its formula. A column that no formula gives, but that a formula reads, gets an entry of its own when that formula solved for it filled some of its empty cells (`"formula": "(1 - discount) * units * price"`). A flag or a category filled from a rule has the rule as its `formula` (`"F when total < 60; …; A when total >= 90"`). |
| `skipped` | Why the column was left as it is: confidence below `--min-confidence`, a formula between consecutive rows, constants fitted per run, or values read from text. |

## Formula syntax

Formulas use `+ - * / ^`, parentheses, `sqrt`, `exp`, `log` (natural logarithm, also `ln`), `sin`, `cos`, the integer division `div` (also `//`, and `floor(a / b)`) and the remainder `mod` (also `%`), and the constants `pi` (`π`) and `e`. `x^2` is also written `x²`. `-x^2` means `-(x^2)`. The same syntax is accepted by `check_formula` and `check_units`.

A fitted constant that is a known number is written as one when the formula with it still matches every row it matched: `1 / (4 * π)` instead of `0.0795775`, `1 / sqrt(2 * π)` instead of `0.398942`, `2 / 3` instead of `0.666667`. The known numbers are small fractions times or divided by `π`, `π^2`, `sqrt(π)`, `sqrt(2)`, `sqrt(3)`, `sqrt(2 * π)` or `e`. Constants with up to four significant digits (`0.21`, `9.81`) are kept as written.
