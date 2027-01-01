# regrex (Python)

Find the formulas behind your data. Python bindings for [Regrex](https://github.com/dabupr/regrex), a symbolic regression engine written in Rust.

```sh
pip install pyregrex
```

```python
import regrex

m = [1.0, 2.5, 4.0, 0.8, 7.2, 3.3]
v = [3.0, 1.2, 7.5, 12.0, 0.6, 4.4]
energy = [0.5 * a * b * b for a, b in zip(m, v)]

best = regrex.search({"m": m, "v": v}, energy)[0]
print(best["formula"])  # 0.5 * m * v^2

# Which columns of a table are computed from the others?
report = regrex.scan_file("invoices.csv", ignore=["invoice"])
for d in report["derived"]:
    print(d["column"], "=", d["formula"], d["exception_rows"])

# The formulas as code: "python" gives add_regrex_columns(df), also "sql" or "excel".
code = regrex.scan_file("invoices.csv", ignore=["invoice"], export="python")["export"]["code"]

# Also works with pandas DataFrames or dicts of columns:
report = regrex.scan(df, units={"time": "s", "distance": "m"})

# What does a large file hold? Roles, groups, order, text relations; nothing searched.
info = regrex.describe_file("track.parquet")
print(info["structure"]["groups"], info["structure"]["order"])
regrex.describe(df)  # the same for a DataFrame, a dict of columns or a list of records

# Search a sample first and confirm on all rows (much faster on large files),
# with the rows of a second file matched on the columns both have.
report = regrex.scan_file("track.parquet", with_="design.csv", quick=True)
print(report["joined"]["keys"], report["quick"]["sample_rows"])

# For an AI agent: one column, at most 30 seconds, the compact agent report.
report = regrex.scan_file("big.parquet", columns=["total"], time_limit=30, format="agent")
print(report["found"], report.get("partial"))
# Candidate formulas for one column of a file, simplest first.
for c in regrex.fit_file("invoices.csv", "vat", results=3)["candidates"]:
    print(c["formula"], c["r2"])
regrex.fit(df, "vat")  # the same for a DataFrame, a dict of columns or a list of records

# Check a formula you suspect; names that are not columns are fitted.
result = regrex.check(df, "vat", "rate * net")
print(result["constants"], result["exception_rows"])  # {'rate': 0.21} [42]
regrex.fit_shape(df, "period", "a * axis^b")["constants"]

# Fill the empty cells of computed columns from their formula (nothing is written).
fixed = regrex.fill_file("invoices_gaps.csv", report=report, overwrite=True)
print(fixed["changes"])  # [{'row': 3, 'column': 'total', 'status': 'filled', 'after': '8.39'}, ...]
df_fixed = pd.DataFrame(fixed["rows"], columns=fixed["header"])
df_fixed = regrex.fill(df)["data"]  # for a DataFrame (or a dict of columns, a list of records): a repaired copy of the same kind

# Only the formulas of the built-in library (fast, and each has a name).
regrex.scan(df, library_only=True, domain="finance")
regrex.library("finance")  # what it tries

# Narrow the search.
regrex.scan(df, operators=["+", "-", "*", "/"], max_inputs=4, max_params=1)

# A scikit-learn style estimator (works in pipelines and cross_val_score).
model = regrex.Regressor(max_size=7).fit(X, y)
print(model.formula_)
y_pred = model.predict(X_new)
regrex.evaluate({"m": m, "v": v}, "0.5 * m * v^2")
```

Data can be a pandas or polars DataFrame (or a polars LazyFrame), a PyArrow Table, a DuckDB relation, a list of records, or a dict of lists or NumPy arrays; numeric columns are read in one step rather than cell by cell.

Results are plain dictionaries with the same fields as the `--json` output of the `regrex` command-line tool.
