"""Find the formulas behind your data.

Regrex is a symbolic regression engine written in Rust. This package exposes:

* :func:`search` finds formulas for one target from input columns;
* :func:`scan` finds which columns of a table are computed from the others;
* :func:`scan_file` does the same for a file: CSV, spreadsheet, JSON,
  Parquet, Arrow or SQLite, optionally matched with a second file;
* :func:`check` checks a formula you suspect, such as ``0.21 * net``, on
  every row, and :func:`fit_shape` fits the constants of a shape such as
  ``a * x^b``;
* :func:`evaluate` computes a formula on new data;
* :func:`library` lists the built-in formulas that ``scan(...,
  library_only=True)`` looks among;
* :class:`Regressor` is a scikit-learn style estimator
  (``Regressor().fit(X, y).predict(X)``);
* :func:`describe_file` tells what a file holds (column roles, groups, the
  order of the rows, relations between text columns) without searching.

Data can be a pandas or polars DataFrame, a mapping of column name to values
(lists or NumPy arrays), or for :class:`Regressor` a 2-D NumPy array.

Results are plain dictionaries with the same fields as the JSON output of the
``regrex`` command-line tool (``schema_version`` 1). The :class:`ScanReport`
and :class:`Description` types describe their main fields for type checkers.
"""

from __future__ import annotations

import json
import math
import os
import warnings
from typing import Any, Dict, List, Mapping, Optional, Sequence, TypedDict, Union

from . import _native

__all__ = [
    "fit",
    "search",
    "scan",
    "scan_file",
    "fit_file",
    "check_report",
    "check",
    "fit_shape",
    "evaluate",
    "library",
    "Regressor",
    "Check",
    "LibraryFormula",
    "describe",
    "describe_file",
    "fill",
    "fill_file",
    "ScanReport",
    "Description",
    "SheetFormula",
    "Structure",
    "Role",
    "TextRelation",
    "Rule",
    "Joined",
    "Quick",
    "__version__",
]
__version__: str = _native.__version__


class Role(TypedDict, total=False):
    """What one column is for."""

    column: str
    #: ``measurement``, ``regime``, ``group key``, ``order``, ``code``,
    #: ``identifier``, ``flag`` or ``constant``.
    role: str
    category: bool
    distinct: int
    #: Average rows a value holds along the order, when there is one.
    mean_run: float


class Structure(TypedDict):
    """How a table is laid out."""

    #: Columns that split the rows into independent sequences (a line, a track).
    groups: List[str]
    #: The column that orders the rows within each group (a chainage, a time).
    order: Optional[str]
    roles: List[Role]


class TextRelation(TypedDict):
    """A relation between text columns, such as ``key = line + "|" + track``."""

    column: str
    formula: str
    inputs: List[str]
    matched_rows: int
    checked_rows: int


class Rule(TypedDict, total=False):
    """A flag or a category set by a condition on other columns, such as
    ``adult_male = True when who = man, else False``."""

    column: str
    rule: str
    inputs: List[str]
    matched_rows: int
    checked_rows: int
    wrong_count: int
    #: The first rows that break it, from 1; absent when none does.
    wrong_rows: List[int]


class Joined(TypedDict):
    """How the rows of a second file were matched with those of the first."""

    file: str
    name: str
    keys: List[str]
    matched_rows: int
    rows: int
    repeated_rows: int


class Quick(TypedDict):
    """What a quick scan searched on a sample of rows only."""

    sample_rows: int
    max_broken_share: float
    not_searched: List[str]
    dropped: List[str]


class SheetFormula(TypedDict):
    """A workbook column with a formula but no saved value: ``column`` and
    its ``formula``, in column names when it only uses its own row."""

    column: str
    formula: str


class _ScanReport(TypedDict):

    schema_version: int
    file: str
    rows: int
    columns: List[str]
    skipped_columns: List[str]
    category_columns: List[str]
    structure: Structure
    converted_columns: List[dict]
    derived: List[dict]
    not_found: List[dict]
    near_misses: List[dict]


class ScanReport(_ScanReport, total=False):
    """The result of :func:`scan` and :func:`scan_file`; see
    ``docs/json-output.md`` for every field. ``text_relations``, ``rules``,
    ``quick``, ``joined`` and ``tolerance`` are there only when they apply."""

    text_relations: List[TextRelation]
    rules: List[Rule]
    quick: Quick
    joined: Joined
    #: The relative tolerance rows were matched with, when one was given.
    tolerance: float
    #: When ``time_limit`` stopped the scan: ``reason`` and the columns
    #: ``not_searched``.
    partial: Dict[str, Any]
    #: The formulas as code, when ``export`` was given.
    export: Dict[str, Any]
    #: The sheets of a workbook or tables of a database, when it has more
    #: than one.
    sheets: List[str]
    #: Lines (or sheet rows) above the header that were left out.
    lines_above_header: int
    total_row_left_out: bool
    header_rows_left_out: int
    lines_below_data: int
    second_header_line: bool
    ignored_columns: "list[str]"
    sheet_read: str
    sheet: str
    formulas_without_values: "list[SheetFormula]"


class _Description(TypedDict):

    describe_schema_version: int
    file: str
    rows: int
    #: Every column: ``name``, ``kind`` (``number`` or ``text``), ``distinct``,
    #: ``missing``, ``min``, ``max``, ``read_as``, ``increasing``, and whether
    #: a scan would search it (``searched``, ``not_searched``).
    columns: List[dict]
    structure: Structure
    converted_columns: List[dict]
    text_relations: List[TextRelation]


class Description(_Description, total=False):
    """The result of :func:`describe_file`; ``rules`` is there only when a
    flag or a category is set by a condition, and ``joined`` only when a
    second file was given."""

    rules: List[Rule]
    joined: Joined
    #: The sheets of a workbook or tables of a database, when it has more
    #: than one.
    sheets: List[str]
    #: Lines (or sheet rows) above the header that were left out: a title,
    #: a date, blank lines.
    lines_above_header: int
    total_row_left_out: bool
    header_rows_left_out: int
    lines_below_data: int
    second_header_line: bool
    ignored_columns: "list[str]"
    sheet_read: str
    sheet: str
    formulas_without_values: "list[SheetFormula]"


def _table(data: Any, index: bool = True) -> Any:
    """``data`` as a table this module reads: a polars LazyFrame is
    collected, a PyArrow Table or RecordBatch and a DuckDB relation become
    a pandas frame (or columns of values without pandas), and a Series
    (pandas or polars) becomes a one-column frame.

    A pandas index that holds data, one with a name or of dates (``day``
    after ``set_index("day")`` or ``resample``), comes first as columns,
    as ``to_csv`` writes it; not with ``index=False``, for the inputs of a
    model (``X``), whose index only labels the rows."""
    kind = type(data).__name__
    module = type(data).__module__
    if kind == "LazyFrame" and hasattr(data, "collect"):
        return data.collect()
    if module.startswith("pyarrow") and kind in ("Table", "RecordBatch"):
        try:
            return _table(data.to_pandas())
        except ImportError:
            return data.to_pydict()
    if module.startswith("duckdb") and hasattr(data, "df"):
        return _table(data.df())
    if kind == "Series" and hasattr(data, "to_frame"):
        data = data.to_frame()
        kind = "DataFrame"
    if kind == "DataFrame" and type(data).__module__.startswith("pandas"):
        if index and _index_holds_data(data):
            data = data.reset_index()
        labels = list(data.columns)
        names = _column_names(labels)
        if names != labels:
            data = data.copy(deep=False)
            data.columns = names
    return data


def _index_holds_data(frame: Any) -> bool:
    """Whether a pandas frame's index is data (named, or dates) rather than
    row numbers, and none of its names is already a column."""
    idx = frame.index
    names = [n for n in getattr(idx, "names", [idx.name]) if n is not None]
    dates = getattr(idx.dtype, "kind", "") == "M"
    if not names and not dates:
        return False
    return not any(n in frame.columns for n in names) and "index" not in frame.columns


def _column_names(labels: "list[Any]") -> "list[str]":
    """Names for a pandas frame's column labels: a MultiIndex label joined
    with spaces (``("sales", "q1")`` is ``sales q1``), a number as ``x0``
    (as a NumPy array's columns), and a repeated name numbered
    (``a``, ``a_2``), as in a file."""
    def name(label: Any) -> str:
        if isinstance(label, tuple):
            parts = [str(p) for p in label if str(p) and not str(p).startswith("Unnamed:")]
            return " ".join(parts)
        if isinstance(label, (int, float)) and not isinstance(label, bool):
            return f"x{label}"
        return str(label)
    out: "list[str]" = []
    seen: "set[str]" = set()
    for label in labels:
        base = name(label)
        new, k = base, 2
        while new in seen:
            new, k = f"{base}_{k}", k + 1
        seen.add(new)
        out.append(new)
    return out


def _float(value: Any) -> float:
    """Converts a cell to float; missing or non-numeric values become NaN."""
    try:
        f = float(value)
    except (TypeError, ValueError):
        return math.nan
    return f


def _values(column: Any) -> "list[float]":
    """The values of one column as floats, with NaN for missing or text
    cells. NumPy arrays, pandas Series and polars Series of numbers are
    converted in one step instead of cell by cell."""
    if getattr(getattr(column, "dtype", None), "tz", None) is not None:
        # pandas dates with a time zone, as UTC like a file's `+01:00`.
        column = column.dt.tz_convert("UTC").dt.tz_localize(None)
    to_numpy = getattr(column, "to_numpy", None)
    if to_numpy is not None:
        try:
            column = to_numpy()
        except Exception:  # pragma: no cover - exotic column types
            column = list(column)
    dtype = getattr(column, "dtype", None)
    if dtype is not None and getattr(dtype, "kind", "O") in "biuf":
        return column.astype("float64").tolist()
    if dtype is not None and getattr(dtype, "kind", "O") == "m":
        # Durations (pandas Timedelta, numpy timedelta64) in minutes, as
        # scan reads `0:15:00` or `1h 25m` in a file.
        missing = column != column
        minutes = column.astype("timedelta64[ns]").astype("int64").astype("float64") / 6e10
        minutes[missing] = float("nan")
        filled = minutes[~missing]
        if filled.size and (filled % 1440 == 0).all():
            # Whole days are days, as `7 days` in a file (#591).
            minutes = minutes / 1440
        return minutes.tolist()
    if dtype is not None and getattr(dtype, "kind", "O") == "M":
        # Dates as scan reads them: days since 1970-01-01, or minutes since
        # then when any of them has a time.
        missing = column != column
        # Seconds are a fraction of a minute, as scan reads `20:21:09` in a
        # file: whole minutes made `dropoff - pickup` miss (#667).
        minutes = column.astype("datetime64[ms]").astype("int64").astype("float64") / 60000
        minutes[missing] = float("nan")
        filled = minutes[~missing]
        if filled.size and (filled % 1440 == 0).all():
            minutes = minutes / 1440
        return minutes.tolist()
    return [_float(v) for v in column]


def _is_missing(v: Any) -> bool:
    """Whether a cell is empty: None, NaN, pandas' NA or NaT."""
    if v is None:
        return True
    try:
        return bool(v != v)
    except Exception:  # pd.NA compares to nothing
        return True


def _columns(data: Any) -> "dict[str, list[float]]":
    """The numeric columns of ``data``, named as a file would name them:
    ``vat (EUR)`` is the column ``vat`` (see :func:`_header_units`)."""
    cols = _raw_columns(data)
    bare = {n: _native.split_header(n)[0] for n in cols}
    if len(set(bare.values())) < len(bare):
        return cols
    return {bare[n]: v for n, v in cols.items()}


def _header_units(data: Any) -> "dict[str, str]":
    """The units written in the column names of ``data``, by bare name."""
    if hasattr(data, "columns") and not isinstance(data, Mapping):
        names = [str(n) for n in data.columns]
    elif isinstance(data, Mapping):
        names = [str(k) for k in data]
    else:
        return {}
    out = {}
    for n in names:
        bare, unit = _native.split_header(n)
        if unit is not None:
            out[bare] = unit
    return out


def _raw_columns(data: Any) -> "dict[str, list[float]]":
    """Accepts a pandas/polars DataFrame, a mapping of name -> values, a list
    of records or a 2-D NumPy array."""
    if hasattr(data, "columns") and not isinstance(data, Mapping):
        # pandas and polars DataFrames
        out = {}
        for name in data.columns:
            column = data[name]
            values = _values(column)
            if not values:
                continue
            # A column of numbers is kept with its empty cells (NaN); a column
            # of objects only when most of its filled cells are numbers, so
            # text columns are left out.
            kind = getattr(getattr(column, "dtype", None), "kind", "O")
            if kind not in "biufmM":
                filled = sum(1 for v in column if not _is_missing(v))
                numeric = sum(1 for v in values if not math.isnan(v))
                if filled and numeric < 0.9 * filled:
                    # Text as a file writes it, as scan reads it: `10%`,
                    # `$1,234`, dates (#689).
                    read = _native.column_values(_column_texts(list(column)))
                    if read is not None:
                        values = read
                        numeric = sum(1 for v in values if not math.isnan(v))
                if not filled or numeric < 0.9 * filled:
                    continue
            out[str(name)] = values
        return out
    if isinstance(data, Mapping):
        return {str(k): _values(vs) for k, vs in data.items()}
    if getattr(data, "ndim", None) == 2 and hasattr(data, "shape"):
        # A 2-D NumPy array, as scikit-learn takes it: one column per input,
        # named x0, x1, ... as Regressor names them.
        return {f"x{c}": _values(data[:, c]) for c in range(data.shape[1])}
    if isinstance(data, Sequence) and data and all(isinstance(r, Mapping) for r in data):
        # Records, as JSON gives them: [{"net": 10, "vat": 2.1}, ...]. A key
        # missing from a row is an empty cell.
        names = list(dict.fromkeys(str(k) for r in data for k in r))
        return {n: _values([r.get(n) for r in data]) for n in names}
    raise TypeError(
        "expected a DataFrame, a mapping of column name to values, "
        "a list of records (dicts) or a 2-D NumPy array"
    )


def _names(names: Any) -> "list[str]":
    """Column names given as a list, or as one name: ``ignore="id"`` is
    ``["id"]``, not the letters ``i`` and ``d``."""
    if names is None:
        return []
    if isinstance(names, str):
        return [names]
    return [str(n) for n in names]


def _path(path: Any) -> str:
    """A path given as text or a ``Path``, with a leading ``~`` read as the
    home folder."""
    return os.path.expanduser(os.fspath(path))


def _is_duration(v: Any) -> bool:
    return getattr(v, "total_seconds", None) is not None and not hasattr(v, "year")


def _column_texts(cells: "list[Any]") -> "list[str]":
    """A column's cells as a file would hold them. Dates stored as midnight
    timestamps are dates, and durations of whole days are days (`7 days`,
    not `168:00:00`, which reads as minutes) (#591)."""
    filled = [v for v in cells if not _is_missing(v)]
    if filled and all(_is_duration(v) for v in filled):
        if all(v.total_seconds() % 86400 == 0 for v in filled):
            return [
                "" if _is_missing(v) else f"{int(v.total_seconds() // 86400)} days"
                for v in cells
            ]
    texts = [_cell_text(v) for v in cells]
    if texts and any(texts) and all(t == "" or t.endswith(" 00:00:00") for t in texts):
        texts = [t[:-9] for t in texts]
    return texts


def _cell_text(v: Any) -> str:
    """A cell as a CSV file would hold it: empty when missing."""
    if v is None or type(v).__name__ in ("NAType", "NaTType"):
        return ""
    if isinstance(v, float):
        return "" if math.isnan(v) else repr(v)
    total_seconds = getattr(v, "total_seconds", None)
    if total_seconds is not None and not hasattr(v, "year"):
        # A duration (pandas Timedelta, datetime.timedelta) as `h:mm:ss`,
        # hours past 24 included, to the second, which scan reads as
        # minutes.
        seconds = total_seconds()
        sign = "-" if seconds < 0 else ""
        whole = int(round(abs(seconds)))
        return f"{sign}{whole // 3600}:{whole // 60 % 60:02d}:{whole % 60:02d}"
    isoformat = getattr(v, "isoformat", None)
    if isoformat is not None:
        return isoformat(sep=" ") if hasattr(v, "hour") else isoformat()
    return str(v)


def _text_rows(data: Any, ignore: Sequence[str], units: Optional[Mapping[str, str]]):
    """The header and text rows of a DataFrame that has columns other than
    numbers (dates, text, categories), so that they are read as in a file;
    None when every column is a number, which the faster numeric path
    reads the same."""
    if not hasattr(data, "columns") or isinstance(data, Mapping):
        return None
    names = [str(n) for n in data.columns if str(n) not in set(ignore)]
    def numeric(name: Any) -> bool:
        kind = getattr(getattr(data[name], "dtype", None), "kind", "O")
        return kind in "biuf"
    if all(numeric(n) for n in data.columns if str(n) in names):
        return None
    cols = [n for n in data.columns if str(n) in names]
    values = []
    for n in cols:
        column = data[n]
        to_list = getattr(column, "to_list", None)
        cells = to_list() if to_list is not None else list(column)
        values.append(_column_texts(cells))
    units = units or {}
    header = [f"{n} ({units[n]})" if n in units else n for n in names]
    rows = [list(r) for r in zip(*values)]
    return header, rows


def _all_text(data: Any):
    """The header and text rows of any table :func:`scan` takes."""
    if hasattr(data, "columns") and not isinstance(data, Mapping):
        names = [str(n) for n in data.columns]
        columns = [data[n] for n in data.columns]
    elif isinstance(data, Mapping):
        names = [str(k) for k in data]
        columns = list(data.values())
    elif getattr(data, "ndim", None) == 2 and hasattr(data, "shape"):
        names = [f"x{c}" for c in range(data.shape[1])]
        columns = [data[:, c] for c in range(data.shape[1])]
    elif isinstance(data, Sequence) and data and all(isinstance(r, Mapping) for r in data):
        names = list(dict.fromkeys(str(k) for r in data for k in r))
        columns = [[r.get(n) for r in data] for n in names]
    else:
        raise TypeError(
            "expected a DataFrame, a mapping of column name to values, "
            "a list of records (dicts) or a 2-D NumPy array"
        )
    values = []
    for column in columns:
        to_list = getattr(column, "to_list", None) or getattr(column, "tolist", None)
        cells = to_list() if to_list is not None else list(column)
        values.append(_column_texts(cells))
    lengths = {len(v) for v in values}
    if len(lengths) > 1:
        raise ValueError(
            "every column must have as many values: "
            + ", ".join(f"{n!r} has {len(v)}" for n, v in zip(names, values))
        )
    return names, [list(r) for r in zip(*values)]


def _options(
    *,
    depth: str = "normal",
    min_match: float = 0.9,
    max_size: Optional[int] = None,
    tolerance: Optional[float] = None,
    max_formulas: Optional[int] = None,
    max_inputs: Optional[int] = None,
    max_params: Optional[int] = None,
    operators: Optional[Sequence[str]] = None,
    library_only: bool = False,
    domain: Optional[str] = None,
    export: Optional[str] = None,
    columns: Optional[Sequence[str]] = None,
    time_limit: Optional[float] = None,
    format: str = "report",
) -> Dict[str, Any]:
    if isinstance(columns, str):
        columns = [columns]
    return {
        "columns": None if columns is None else list(columns),
        "time_limit": None if time_limit is None else float(time_limit),
        "format": format,
        "export": export,
        "depth": depth,
        "min_match": min_match,
        "max_size": max_size,
        "tolerance": tolerance,
        "max_formulas": max_formulas,
        "max_inputs": max_inputs,
        "max_params": max_params,
        "operators": None if operators is None else _names(operators),
        "library_only": library_only,
        "domain": domain,
    }


_SCAN_OPTIONS_DOC = """
    ``max_inputs`` (1 to 12) is how many other columns are tried as inputs
    of each column, ``max_params`` (0 to 3) how many fitted constants a
    formula may have, and ``operators`` limits the search to some of
    ``+ - * / ^ sqrt exp log sin cos div mod``.

    ``library_only=True`` does not search: it tries only the formulas of the
    built-in library (see :func:`library`), optionally of one ``domain``
    such as ``"finance"``, which is fast and only finds formulas with a
    name.

    ``export`` (``"sql"``, ``"python"`` or ``"excel"``) also writes the
    formulas found as code, in the report's ``export``: ``language``,
    ``code`` (an SQL ``SELECT`` adding one ``<column>_regrex`` column per
    formula, a function ``add_regrex_columns(df)`` for pandas, or Excel
    formulas for row 2) and ``columns`` (each column's code, or a note on
    why it cannot be exported).

    ``columns`` scans only those columns (names in any case), as
    ``regrex scan --columns``. ``time_limit`` (seconds) starts no new search
    once it has passed: the report then has ``partial`` with
    ``reason: "time_limit"`` and the columns ``not_searched``.
    ``format="agent"`` returns the compact report for AI agents (as
    ``regrex scan --agent``): every column with what it holds, each formula
    with its errors, the near misses and the inputs tried for the columns
    left unexplained.
"""


def search(
    inputs: Any,
    target: Sequence[float],
    *,
    target_name: str = "y",
    max_size: int = 7,
    max_params: int = 1,
    max_results: int = 10,
    units: Optional[Mapping[str, str]] = None,
    target_unit: Optional[str] = None,
) -> "list[dict[str, Any]]":
    """Finds formulas ``target ≈ f(inputs)``, best first.

    ``inputs`` is a DataFrame or a mapping of column name to values. Each
    result has ``formula``, ``complexity``, ``mse``, ``r2``,
    ``max_abs_error``, ``exact`` and ``within_1pct`` (share of rows within
    1 %). When the target is positive and spans two orders of magnitude or
    more, results are ranked by ``within_1pct`` instead of by squared error. Give ``units`` (for example
    ``{"t": "s", "v": "m/s"}``) and ``target_unit`` to rule out formulas that
    mix incompatible units.
    """
    inputs = _table(inputs, index=False)
    cols = _columns(inputs)
    y = [_float(v) for v in target]
    if any(math.isnan(v) for v in y):
        raise ValueError("the target has missing or non-numeric values")
    names = list(cols)
    unit_list = [units.get(n) for n in names] if units else None
    report = _native.search_json(
        names,
        [cols[n] for n in names],
        y,
        target_name,
        max_size,
        max_params,
        max_results,
        unit_list,
        target_unit,
    )
    return json.loads(report)["candidates"]


def scan(
    data: Any,
    *,
    ignore: Sequence[str] = (),
    units: Optional[Mapping[str, str]] = None,
    depth: str = "normal",
    min_match: float = 0.9,
    max_size: Optional[int] = None,
    decimals: Optional[Mapping[str, int]] = None,
    tolerance: Optional[float] = None,
    max_formulas: Optional[int] = None,
    max_inputs: Optional[int] = None,
    max_params: Optional[int] = None,
    operators: Optional[Sequence[str]] = None,
    library_only: bool = False,
    domain: Optional[str] = None,
    export: Optional[str] = None,
    columns: Optional[Sequence[str]] = None,
    time_limit: Optional[float] = None,
    format: str = "report",
) -> ScanReport:
    """Finds the columns of ``data`` that are computed from other columns.

    ``data`` is a DataFrame, a mapping of column name to values, a list of
    records or a 2-D NumPy array (columns ``x0``, ``x1``, ... as in
    :class:`Regressor`). Returns a
    report whose ``derived`` list holds, for each derived column, its
    ``formula``, ``matched_rows``, ``checked_rows`` and the ``exception_rows``
    that break it (counted from 1).

    Values rounded to a few decimals (``vat = round(0.21 * net, 2)``) match
    within half a unit of the last decimal. The decimals of each column are
    inferred from its values; ``decimals`` (for example ``{"vat": 2}``) sets
    them by hand.

    For measured data (physics, astronomy, sensors), ``tolerance`` lets a
    row match when the formula is within that share of its value
    (``0.01`` = 1 %), not only within rounding: ``tolerance=0.05`` finds
    Kepler's third law in a catalogue of exoplanets.

    A column may follow several formulas, one for each kind of row (two
    VAT rates): ``max_formulas`` (1 to 5) is how many are looked
    for, the main one included. The others are in ``other`` and
    ``more_formulas``.

    ``depth`` is how far to look: ``"fast"`` (seconds rather than minutes:
    formulas of up to 4 nodes, one per column, none of the long searches),
    ``"normal"`` (formulas of up to 5 nodes, two per column) or ``"deep"``
    (up to 6 nodes, two fitted constants, six inputs and three formulas per
    column; several times slower). ``max_size`` (1 to 9) and
    ``max_formulas`` change it further.
    """
    data = _table(data)
    ignore = _names(ignore)
    options = dict(
        depth=depth,
        min_match=min_match,
        max_size=max_size,
        tolerance=tolerance,
        max_formulas=max_formulas,
        max_inputs=max_inputs,
        max_params=max_params,
        operators=operators,
        library_only=library_only,
        domain=domain,
        export=export,
        columns=columns,
        time_limit=time_limit,
        format=format,
    )
    # Dates, text and categories are read as in a file: dates as numbers,
    # text as the categories that tell formulas apart.
    text = None if decimals else _text_rows(data, ignore, units)
    if text is not None:
        header, rows = text
        return json.loads(_native.scan_rows_json(header, rows, "<data>", _options(**options)))
    cols = _columns(data)
    ignored = {_native.split_header(n)[0] for n in ignore} | set(ignore)
    names = [n for n in cols if n not in ignored]
    units = {**_header_units(data), **(units or {})}
    unit_list = [units.get(n) for n in names] if units else None
    decimal_list = [decimals.get(n) for n in names] if decimals else None
    report = _native.scan_json(
        names,
        [cols[n] for n in names],
        unit_list,
        "<data>",
        decimal_list,
        _options(
            depth=depth,
            min_match=min_match,
            max_size=max_size,
            tolerance=tolerance,
            max_formulas=max_formulas,
            max_inputs=max_inputs,
            max_params=max_params,
            operators=operators,
            library_only=library_only,
            domain=domain,
            export=export,
            columns=columns,
            time_limit=time_limit,
            format=format,
        ),
    )
    return json.loads(report)


scan.__doc__ = (scan.__doc__ or "") + _SCAN_OPTIONS_DOC


def scan_file(
    path: str,
    *,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = (),
    depth: str = "normal",
    min_match: float = 0.9,
    max_size: Optional[int] = None,
    with_: Optional[str] = None,
    quick: bool = False,
    sample: Optional[int] = None,
    tolerance: Optional[float] = None,
    max_formulas: Optional[int] = None,
    max_inputs: Optional[int] = None,
    max_params: Optional[int] = None,
    operators: Optional[Sequence[str]] = None,
    library_only: bool = False,
    domain: Optional[str] = None,
    export: Optional[str] = None,
    columns: Optional[Sequence[str]] = None,
    time_limit: Optional[float] = None,
    format: str = "report",
) -> ScanReport:
    """Like :func:`scan`, for a file: CSV, a spreadsheet (.xlsx, .xls, .ods),
    JSON (.json, .ndjson, .jsonl), Parquet (.parquet), Arrow (.arrow,
    .feather) or a SQLite database (.sqlite, .db), gzipped or not
    (``data.csv.gz``).

    ``sheet`` picks the sheet of a spreadsheet or the table of a database
    (default: the first one). Units can be given in the headers, as in
    ``time (s)``.

    ``with_`` is a second file whose rows are matched with those of the
    first on the columns both have (text or whole numbers, such as a line,
    a track and a chainage), so relations between the two files are found;
    without such columns, files that both give coordinates (``x`` and
    ``y``, or a WKT point) are matched on the nearest point. The report's
    ``joined`` tells how the rows were matched.

    ``quick=True`` searches every column on a sample of ``sample`` rows
    (default: 5% of the rows, at least 2000) and confirms on all rows only
    the formulas found there: several times faster on large files. The
    report's ``quick`` lists what was searched on the sample only.

    ``depth``, ``tolerance``, ``max_formulas``, ``max_inputs``, ``max_params``,
    ``operators``, ``library_only``, ``domain``, ``export``, ``columns``,
    ``time_limit`` and ``format`` are as in :func:`scan` (``columns`` cannot
    be combined with ``quick``). A missing file raises
    :class:`FileNotFoundError`.
    """
    report = _native.scan_file_json(
        _path(path),
        sheet,
        _names(ignore),
        None if with_ is None else _path(with_),
        quick,
        sample,
        _options(
            depth=depth,
            min_match=min_match,
            max_size=max_size,
            tolerance=tolerance,
            max_formulas=max_formulas,
            max_inputs=max_inputs,
            max_params=max_params,
            operators=operators,
            library_only=library_only,
            domain=domain,
            export=export,
            columns=columns,
            time_limit=time_limit,
            format=format,
        ),
    )
    return json.loads(report)


def fit_file(
    path: str,
    target: str,
    *,
    inputs: Optional[Sequence[str]] = None,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = (),
    with_: Optional[str] = None,
    max_size: int = 7,
    results: int = 10,
    time_limit: Optional[float] = None,
) -> Dict[str, Any]:
    """Candidate formulas for the column ``target`` of the file at ``path``,
    from the other columns (or ``inputs``), simplest to most accurate, as
    ``regrex fit --json`` and the MCP ``fit_formula`` tool.

    The file is read as by :func:`scan_file` (units in headers, times,
    percentages, spreadsheets, Parquet...). Rows with a missing cell are
    left out; the target is never one of its inputs, and category columns
    are neither the target nor inputs. ``time_limit`` (seconds) returns the
    best formulas found by then.

    Returns ``target``, ``inputs``, ``rows``, ``ranked_by`` and
    ``candidates``, each with ``formula``, ``complexity``, ``mse``, ``r2``,
    ``max_abs_error``, ``exact``, ``within_1pct`` and ``known``.
    """
    out = _native.fit_file_json(
        _path(path),
        target,
        _names(inputs),
        sheet,
        _names(ignore),
        None if with_ is None else _path(with_),
        max_size,
        results,
        time_limit,
    )
    return json.loads(out)


def fit(
    data: Any,
    target: str,
    *,
    inputs: Optional[Sequence[str]] = None,
    ignore: Sequence[str] = (),
    max_size: int = 7,
    results: int = 10,
    time_limit: Optional[float] = None,
) -> Dict[str, Any]:
    """Candidate formulas for the column ``target`` of ``data``, from the
    other columns (or ``inputs``), simplest to most accurate: what
    :func:`fit_file` does for a file, for a DataFrame (pandas or polars), a
    mapping of column name to values or a list of records.

    Columns are read as by :func:`scan` (text numbers, units in headers,
    dates). Returns ``target``, ``inputs``, ``rows``, ``ranked_by`` and
    ``candidates``, each with ``formula``, ``complexity``, ``mse``, ``r2``,
    ``max_abs_error``, ``exact``, ``within_1pct`` and ``known``. For bare
    arrays of inputs and a target, see :func:`search`.
    """
    data = _table(data)
    header, rows = _all_text(data)
    out = _native.fit_rows_json(
        header,
        rows,
        target,
        _names(inputs),
        _names(ignore),
        max_size,
        results,
        time_limit,
    )
    return json.loads(out)


def check_report(
    path: Any,
    report: Any,
    *,
    sheet: Optional[str] = None,
    with_: Optional[str] = None,
) -> Dict[str, Any]:
    """Checks the formulas of a saved scan report on the file at ``path``,
    such as next month's export, without searching and without fitting
    constants again.

    ``report`` is what :func:`scan` or :func:`scan_file` returned (or the
    JSON of ``regrex scan --json`` / ``--agent``), or the path of such a
    file. Each entry of the result's ``checks`` has the ``column``, the
    ``formula``, a ``status`` (``holds``, ``worse`` when it lost more than 2 %
    of its rows, ``broken`` under half the rows, ``missing_columns`` or
    ``not_checkable``), ``match_ratio_before`` and ``match_ratio``, and the
    ``result`` with the rows that break it and their diagnosis.

    ``path`` may also be the data itself: a DataFrame, a mapping of column
    name to values or a list of records, as for :func:`fill`.
    """
    if isinstance(report, (str, os.PathLike)):
        name = str(report)
        with open(_path(report), encoding="utf-8") as f:
            text = f.read()
    else:
        name = "report"
        text = json.dumps(report)
    if not isinstance(path, (str, os.PathLike)):
        if sheet is not None or with_ is not None:
            raise ValueError("sheet and with_ are for a file, not for data")
        header, rows = _all_text(_table(path))
        return json.loads(_native.check_report_rows_json(header, rows, text, name))
    out = _native.check_report_json(
        _path(path), text, name, sheet, None if with_ is None else _path(with_)
    )
    return json.loads(out)


def fill_file(
    path: str,
    *,
    report: Any = None,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = (),
    overwrite: bool = False,
    min_confidence: str = "likely",
    formulas: Union[str, Sequence[str]] = (),
) -> Dict[str, Any]:
    """Fills the empty cells of the columns of the file at ``path`` that are
    computed from others, from their formula, written the way the column
    writes its values (its decimals, or a rounding rule such as truncated
    to cents), and finds the cells that break it, as ``regrex fill``.

    The formulas come from a scan of the file, from ``report``: what
    :func:`scan` or :func:`scan_file` returned (or the JSON of
    ``regrex scan --json`` / ``--agent``), or the path of such a file, or
    from ``formulas``: those you give, each with its column, such as
    ``["vat = 0.21 * net", "late = yes when delivered > due, else no"]``.
    A formula that holds on fewer than half the rows, or that has
    constants to fit, raises ``ValueError``.
    ``overwrite=True`` also replaces the cells that break a formula when the
    row tells which cell is wrong. Only formulas at least
    ``min_confidence`` (``"sure"``, ``"likely"`` or ``"doubtful"``) change
    cells.

    Returns ``columns`` (for each formula: ``filled``, ``breaks`` with
    ``breaks_rows``, ``replaced``, ``ambiguous``, or ``skipped`` with the
    reason), ``changes`` (``row`` from 1, ``column``, ``status`` ``filled``
    or ``replaced``, ``before``, ``after``), ``changes_total``, and the
    repaired table as ``header`` and ``rows`` of text:
    ``pandas.DataFrame(result["rows"], columns=result["header"])``. Nothing
    is written to disk.
    """
    text = None
    if isinstance(report, (str, os.PathLike)):
        with open(_path(report), encoding="utf-8") as f:
            text = f.read()
    elif report is not None:
        text = json.dumps(report)
    out = _native.fill_file_json(
        _path(path), text, sheet, _names(ignore), overwrite, min_confidence,
        _formulas(formulas),
    )
    return json.loads(out)


def fill(
    data: Any,
    *,
    report: Any = None,
    overwrite: bool = False,
    min_confidence: str = "likely",
    formulas: Union[str, Sequence[str]] = (),
) -> Dict[str, Any]:
    """Like :func:`fill_file`, for a DataFrame, a mapping of column name to
    values or a list of records: the same ``columns``, ``changes`` and
    repaired ``header`` and ``rows`` (as text, written the way each column
    writes its values), and ``data``: a repaired copy of ``data`` of the
    same kind (a pandas or polars DataFrame, a mapping or a list of
    records), with numbers where the column holds numbers. Nothing is
    changed in ``data`` itself.

    >>> out = regrex.fill(df)          # doctest: +SKIP
    >>> repaired = out["data"]         # doctest: +SKIP
    >>> out = regrex.fill(df, formulas="vat = 0.21 * net")  # doctest: +SKIP
    """
    original = data
    data = _table(data)
    text = None
    if isinstance(report, (str, os.PathLike)):
        with open(_path(report), encoding="utf-8") as f:
            text = f.read()
    elif report is not None:
        text = json.dumps(report)
    header, rows = _all_text(data)
    result = json.loads(
        _native.fill_rows_json(
            header, rows, text, overwrite, min_confidence, _formulas(formulas)
        )
    )
    repaired = _repaired(original, data, result)
    if repaired is not None:
        result["data"] = repaired
    return result


def _formulas(formulas: Union[str, Sequence[str]]) -> List[str]:
    """One formula, or a list of them (a formula's commas are its own)."""
    if isinstance(formulas, str):
        return [formulas]
    return [str(f) for f in formulas]


def _cell(text: str, like: Any) -> Any:
    """A filled cell's text as a value like ``like``, another value of its
    column: a number for a column of numbers, ``True`` or ``False`` for a
    column of booleans (#612), else the text."""
    if isinstance(like, bool) or getattr(getattr(like, "dtype", None), "kind", "") == "b":
        truth = {"true": True, "yes": True, "1": True, "1.0": True,
                 "false": False, "no": False, "0": False, "0.0": False}
        return truth.get(text.strip().lower(), text)
    if not isinstance(like, (int, float)) and not (
        hasattr(like, "dtype") and getattr(like.dtype, "kind", "") in "iuf"
    ):
        return text
    try:
        value = float(text)
    except ValueError:
        return text
    if isinstance(like, int) and value.is_integer():
        return int(value)
    return value


def _repaired(original: Any, data: Any, result: Dict[str, Any]) -> Any:
    """A copy of ``original`` with the cells ``result`` changed, or ``None``
    for a kind of table it cannot copy."""
    changes = result.get("changes", [])
    header = result.get("header", [])
    if len(changes) < result.get("changes_total", 0):
        return None
    kind = type(data).__name__
    module = type(data).__module__
    if kind == "DataFrame" and module.startswith("pandas"):
        out = original.to_frame() if type(original).__name__ == "Series" else original
        out = out.copy()
        # Columns the index became (see _table) come first.
        moved = len(data.columns) - len(out.columns)
        # One column at a time: cell by cell took seconds on 200,000 rows.
        for j, group in _by_column(changes, header, moved).items():
            column = out.iloc[:, j]
            like = next((v for v in column if v == v and v is not None), None)
            values = [_cell(c["after"], like) if like is not None else c["after"] for c in group]
            if column.dtype.kind in "iu" and any(isinstance(v, float) for v in values):
                out[out.columns[j]] = column.astype(float)
            elif column.dtype.kind in "iuf" and any(isinstance(v, str) for v in values):
                out[out.columns[j]] = column.astype(object)
            rows = [c["row"] - 1 for c in group]
            if len(set(type(v) for v in values)) == 1:
                out.iloc[rows, j] = values
            else:
                for r, v in zip(rows, values):
                    out.iloc[r, j] = v
        return out
    if kind == "DataFrame" and module.startswith("polars"):
        columns = {name: data[name].to_list() for name in data.columns}
        for j, group in _by_column(changes, header, 0).items():
            values = columns[data.columns[j]]
            like = next((v for v in values if v is not None and v == v), None)
            for c in group:
                values[c["row"] - 1] = _cell(c["after"], like) if like is not None else c["after"]
        return type(data)(columns, schema=data.schema, strict=False)
    if isinstance(original, Mapping):
        out = {k: list(v) for k, v in original.items()}
        keys = list(out)
        for j, group in _by_column(changes, header, 0).items():
            values = out[keys[j]]
            like = next((v for v in values if v is not None and v == v), None)
            for c in group:
                values[c["row"] - 1] = _cell(c["after"], like) if like is not None else c["after"]
        return out
    if isinstance(original, list) and all(isinstance(r, Mapping) for r in original):
        out = [dict(r) for r in original]
        for j, group in _by_column(changes, header, 0).items():
            name = header[j]
            like = next((r.get(name) for r in original if r.get(name) is not None), None)
            for c in group:
                out[c["row"] - 1][name] = _cell(c["after"], like) if like is not None else c["after"]
        return out
    return None


def _by_column(
    changes: Sequence[Dict[str, Any]], header: Sequence[str], moved: int
) -> Dict[int, List[Dict[str, Any]]]:
    """The changes by the position of their column (less ``moved``
    columns the index became), leaving out those columns."""
    where = {name: i - moved for i, name in enumerate(header)}
    out: Dict[int, List[Dict[str, Any]]] = {}
    for c in changes:
        j = where.get(c["column"], -1)
        if j >= 0:
            out.setdefault(j, []).append(c)
    return out


def describe_file(
    path: str,
    *,
    sheet: Optional[str] = None,
    with_: Optional[str] = None,
) -> Description:
    """Tells what a file holds without searching for formulas, in about the
    time it takes to read it: every column with its values and range, how
    the table is laid out (``structure``: groups, the order of the rows and
    the role of each column) and the relations between text columns.

    Use it on a large or unknown file to decide which columns to scan.
    ``sheet`` and ``with_`` are as in :func:`scan_file`.
    """
    report = _native.describe_file_json(
        _path(path), sheet, None if with_ is None else _path(with_)
    )
    return json.loads(report)


def describe(data: Any) -> Description:
    """Like :func:`describe_file`, for a DataFrame, a mapping of column name
    to values or a list of records: every column with its role, values and
    range, the layout of the table and the relations between text columns,
    without searching for formulas."""
    data = _table(data)
    header, rows = _all_text(data)
    return json.loads(_native.describe_rows_json(header, rows, "<data>"))


class _Check(TypedDict):

    column: str
    formula: str
    inputs: List[str]
    complexity: int
    matched_rows: int
    checked_rows: int
    #: Rows that break the formula, counted from 1.
    exception_rows: List[int]
    #: Each broken row with its values and a ``diagnosis`` when one is found
    #: (``used 0.1 instead of 0.21``).
    exceptions: List[dict]


class Check(_Check, total=False):
    """The result of :func:`check` and :func:`fit_shape`: the same fields as
    one entry of a scan report's ``derived`` list, plus ``constants``."""

    #: The fitted value of each constant of the shape, by name (``None``
    #: where the formula was simplified and it cannot be told apart).
    constants: Dict[str, Optional[float]]
    #: Names read as a column written in another case, and constants that
    #: look like a misspelled column (``nett ... did you mean net?``).
    warnings: List[str]


class LibraryFormula(TypedDict):
    """One formula of the built-in library."""

    id: str
    name: str
    domain: str
    formula: str
    variables: List[str]


def check(
    data: Any,
    column: str,
    formula: Optional[str] = None,
    *,
    decimals: Optional[Mapping[str, int]] = None,
    tolerance: Optional[float] = None,
) -> Check:
    """Checks on every row whether ``column`` follows ``formula``, written
    over the other columns, such as ``"0.21 * net"``.

    Names in the formula that are not columns are constants to fit (at
    most 4): ``"rate * net"`` finds the rate, and ``constants`` gives it.
    Rows match within the rounding of the column (its decimals are inferred
    from the values, or given in ``decimals``), or within ``tolerance``
    (``0.01`` = 1 %) for measured data.

    The formula may start with the column, as in ``"vat = 0.21 * net"``,
    and then the column can be left out: ``check(df, "vat = 0.21 * net")``.
    Names written in another case than their column (``Net``) are that
    column. A name fitted as a constant that looks like a misspelled column
    (``nett``) is listed in ``warnings`` and raised as a
    :class:`UserWarning`, so a typo does not pass for a constant.

    Returns the ``formula`` with its constants, ``matched_rows``,
    ``checked_rows`` and the ``exception_rows`` (counted from 1) with a
    diagnosis of each in ``exceptions``.

    A rule as :func:`scan` gives it for a flag or a category, such as
    ``check(df, "late = yes when delivered > due, else no")``, is checked
    too: the result has the ``rule``, ``matched_rows``, ``checked_rows``
    and the ``wrong_rows`` (from 1) that break it.

    Both may be written as pandas code writes them:
    ``check(df, "df['vat'] = round(df['net'] * 0.21, 2)")``,
    ``"fee = np.where(df.segment == 'retail', 0.1 * df.amount, 0)"``, or as
    a spreadsheet (``IF(…)``) or SQL (``CASE WHEN … END``) writes them.
    When most rows that break a formula miss it by a few fixed amounts,
    ``off_by`` lists them.
    """
    text = column if formula is None else formula
    if _native.is_rule(text):
        # A rule as a scan writes it (#610).
        header, rows = _all_text(data)
        target = None if formula is None else column
        return json.loads(_native.check_rule_rows_json(header, rows, target, text))
    data = _table(data)
    target: Optional[str] = column
    if formula is None:
        if "=" not in column:
            raise ValueError(
                f"{column.strip()!r} names no column: write the formula as "
                '"vat = 0.21 * net", or give the column and the formula apart'
            )
        # The formula names its column, as `df['vat'] = …` may (#683).
        target, formula = None, column
    cols = _columns(data)
    names = list(cols)
    decimal_list = [decimals.get(n) for n in names] if decimals else None
    out = json.loads(
        _native.check_json(
            names, [cols[n] for n in names], target, formula, decimal_list, tolerance
        )
    )
    for message in out.get("warnings", []):
        if "did you mean" in message:
            warnings.warn(message, UserWarning, stacklevel=2)
    return out


def fit_shape(
    data: Any,
    column: str,
    shape: str,
    *,
    decimals: Optional[Mapping[str, int]] = None,
    tolerance: Optional[float] = None,
) -> Check:
    """Fits the constants of ``shape``, such as ``"a * x^b"``, so that it
    computes ``column`` on as many rows as possible, and returns them in
    ``constants`` (``{"a": 2.0, "b": 1.5}``) with the fitted ``formula``.

    The same as :func:`check`, which also accepts formulas without
    constants. The fit is robust: rows that break the formula do not pull
    the constants away.
    """
    data = _table(data)
    return check(data, column, shape, decimals=decimals, tolerance=tolerance)


def evaluate(data: Any, formula: str) -> "list[float]":
    """The values of ``formula`` (as written by :func:`search` or a scan,
    such as ``"0.5 * m * v^2"``) on every row of ``data``, with NaN where it
    is not defined. ``evaluate(formula, data)`` works too."""
    if isinstance(data, str) and not isinstance(formula, str):
        data, formula = formula, data
    if not isinstance(formula, str):
        raise TypeError(f"formula must be text such as \"a * b\", not {type(formula).__name__}")
    data = _table(data)
    cols = _columns(data)
    names = list(cols)
    try:
        return _native.evaluate(names, [cols[n] for n in names], formula)
    except ValueError as e:
        if "unknown variable" not in str(e):
            raise
        shown = ", ".join(names[:20]) + (", ..." if len(names) > 20 else "")
        raise ValueError(f"{e}; the columns are {shown}") from None


def library(domain: Optional[str] = None) -> "list[LibraryFormula]":
    """The formulas of the built-in library, optionally of one ``domain``
    (such as ``"finance"`` or ``"mechanics"``): the ones ``scan(...,
    library_only=True)`` tries."""
    return json.loads(_native.library_json(domain))


def _not_fitted() -> type:
    """scikit-learn's NotFittedError when it is installed, else a
    ValueError and AttributeError of the same name."""
    try:
        from sklearn.exceptions import NotFittedError

        return NotFittedError
    except ImportError:
        return _NotFittedError


class _NotFittedError(ValueError, AttributeError):
    pass


def _sparse(X: Any) -> bool:
    return type(X).__module__.startswith("scipy.sparse") or (
        hasattr(X, "toarray") and hasattr(X, "nnz")
    )


def _array_2d(X: Any) -> Any:
    """``X``, an array or a list of rows, as a 2-D array of floats, refused
    as scikit-learn refuses it: sparse, complex, 1-D, no columns, or with
    NaN or infinity."""
    if _sparse(X):
        raise TypeError("sparse input is not supported: pass a dense array (X.toarray())")
    try:
        import numpy as np
    except ImportError:
        return X
    arr = np.asarray(X)
    if np.iscomplexobj(arr):
        raise ValueError("Complex data not supported")
    if arr.ndim == 1:
        raise ValueError(
            "Expected 2D array, got 1D array instead. Reshape your data with "
            "X.reshape(-1, 1) if it has one column, or X.reshape(1, -1) if it is one row."
        )
    if arr.ndim != 2:
        raise ValueError(f"Expected 2D array, got {arr.ndim}D array instead")
    if arr.shape[1] == 0:
        raise ValueError(
            f"0 feature(s) (shape={arr.shape}) while a minimum of 1 is required."
        )
    if arr.shape[0] == 0:
        raise ValueError(
            f"0 sample(s) (shape={arr.shape}) while a minimum of 1 is required."
        )
    try:
        arr = arr.astype(float)
    except TypeError as e:
        raise TypeError(f"X must hold numbers: {e}") from None
    except ValueError as e:
        raise ValueError(f"X must hold numbers: {e}") from None
    if not np.isfinite(arr).all():
        raise ValueError("Input X contains NaN or infinity.")
    return arr


def _target_1d(y: Any) -> "list[float]":
    """``y`` as a list of numbers: a column vector ``(n, 1)`` is flattened,
    as scikit-learn does."""
    if y is None:
        raise ValueError("Regressor requires y to be passed, but the target y is None")
    try:
        import numpy as np
    except ImportError:
        return _values(y)
    arr = np.asarray(y) if not isinstance(y, (list, tuple)) or y and isinstance(y[0], (list, tuple)) else None
    if arr is not None and arr.ndim == 1:
        y = arr
    if arr is not None and arr.ndim == 2 and arr.shape[1] == 1:
        warnings.warn(
            "A column-vector y was passed when a 1d array was expected.",
            stacklevel=3,
        )
        y = arr.ravel()
    elif arr is not None and arr.ndim == 2:
        raise ValueError(f"y should be a 1d array, got an array of shape {arr.shape} instead.")
    return _values(y)


class Regressor:
    """A scikit-learn style estimator: ``Regressor().fit(X, y)`` finds the
    best formula for ``y`` from the columns of ``X``, and ``predict(X)``
    computes it.

    ``X`` is a DataFrame, a mapping of column name to values, or a 2-D
    array (whose columns are called ``x0``, ``x1``, ...). After ``fit``,
    ``formula_`` is the formula found, ``candidates_`` every candidate, best
    first, and ``feature_names_in_`` the input names. The parameters are
    those of :func:`search`.

    Works in scikit-learn pipelines and ``cross_val_score`` without
    depending on scikit-learn.
    """

    def __init__(
        self,
        max_size: int = 7,
        max_params: int = 1,
        max_results: int = 10,
    ) -> None:
        self.max_size = max_size
        self.max_params = max_params
        self.max_results = max_results

    # scikit-learn's get_params / set_params, for clone and grid search.
    def get_params(self, deep: bool = True) -> Dict[str, Any]:
        return {
            "max_size": self.max_size,
            "max_params": self.max_params,
            "max_results": self.max_results,
        }

    def set_params(self, **params: Any) -> "Regressor":
        for key, value in params.items():
            if key not in self.get_params():
                raise ValueError(f"unknown parameter {key!r}")
            setattr(self, key, value)
        return self

    # For scikit-learn before 1.6.
    _estimator_type = "regressor"

    def __sklearn_tags__(self) -> Any:
        # The tags of a scikit-learn regressor, without making scikit-learn
        # a dependency (it is imported only when scikit-learn asks).
        from sklearn.base import BaseEstimator, RegressorMixin

        class _Like(RegressorMixin, BaseEstimator):
            pass

        return _Like().__sklearn_tags__()

    def __repr__(self) -> str:
        args = ", ".join(f"{k}={v!r}" for k, v in self.get_params().items())
        return f"Regressor({args})"

    @staticmethod
    def _frame(X: Any) -> "dict[str, list[float]]":
        # A scipy dok matrix is a dict: sparse input is told first.
        if _sparse(X):
            raise TypeError("sparse input is not supported: pass a dense array (X.toarray())")
        if isinstance(X, Mapping) or hasattr(X, "columns"):
            # Number labels (a frame made from an array) are x0, x1...
            return _columns(_table(X, index=False))
        X = _array_2d(X)
        rows = X.tolist() if hasattr(X, "tolist") else [list(r) for r in X]
        if rows and not isinstance(rows[0], (list, tuple)):
            rows = [[v] for v in rows]
        width = len(rows[0]) if rows else 0
        return {f"x{i}": [_float(r[i]) for r in rows] for i in range(width)}

    def fit(self, X: Any, y: Sequence[float]) -> "Regressor":
        cols = self._frame(X)
        y = _target_1d(y)
        candidates = search(
            cols,
            y,
            max_size=self.max_size,
            max_params=self.max_params,
            max_results=self.max_results,
        )
        if not candidates:
            raise ValueError("no formula found")
        self.feature_names_in_ = list(cols)
        self.n_features_in_ = len(cols)
        self.candidates_ = candidates
        self.formula_ = candidates[0]["formula"]
        return self

    def predict(self, X: Any) -> "list[float]":
        if not hasattr(self, "formula_"):
            raise _not_fitted()("this Regressor is not fitted yet: call fit before predict")
        cols = self._frame(X)
        named = isinstance(X, Mapping) or hasattr(X, "columns")
        # A bare array has its columns in the order of fit, as scikit-learn
        # reads it, even when fit was given names.
        if not named and len(cols) == self.n_features_in_:
            cols = dict(zip(self.feature_names_in_, cols.values()))
        missing = [n for n in self.feature_names_in_ if n not in cols]
        if not named and len(cols) != self.n_features_in_:
            raise ValueError(
                f"X has {len(cols)} features, but Regressor is expecting "
                f"{self.n_features_in_} features as input: the formula was fitted on "
                f"{self.n_features_in_}: {', '.join(self.feature_names_in_)}"
            )
        if missing and not named:
            raise ValueError(
                f"X has {len(cols)} columns, but the formula was fitted on "
                f"{self.n_features_in_}: {', '.join(self.feature_names_in_)}"
            )
        if missing:
            raise ValueError(f"missing columns: {', '.join(missing)}")
        values = evaluate({n: cols[n] for n in self.feature_names_in_}, self.formula_)
        try:
            import numpy

            return numpy.asarray(values)  # type: ignore[return-value]
        except ImportError:
            return values

    def score(self, X: Any, y: Sequence[float]) -> float:
        """R² of the predictions, as scikit-learn regressors give."""
        pred = list(self.predict(X))
        truth = _values(y)
        mean = sum(truth) / len(truth)
        ss_res = sum((t - p) ** 2 for t, p in zip(truth, pred))
        ss_tot = sum((t - mean) ** 2 for t in truth)
        return 1.0 - ss_res / ss_tot if ss_tot > 0 else (1.0 if ss_res == 0 else 0.0)
