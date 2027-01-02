# Type stubs for the native part of the package; the friendly API, with
# documentation, is in __init__.py. Functions return JSON strings.
from typing import Tuple, Any, Dict, List, Optional, Sequence

__version__: str

def search_json(
    names: Sequence[str],
    columns: Sequence[Sequence[float]],
    target: Sequence[float],
    target_name: str,
    max_size: int = 7,
    max_params: int = 1,
    max_results: int = 10,
    units: Optional[Sequence[Optional[str]]] = None,
    target_unit: Optional[str] = None,
) -> str: ...
def scan_json(
    names: Sequence[str],
    columns: Sequence[Sequence[float]],
    units: Optional[Sequence[Optional[str]]] = None,
    source: str = "<data>",
    decimals: Optional[Sequence[Optional[int]]] = None,
    options: Optional[Dict[str, Any]] = None,
) -> str: ...
def scan_rows_json(
    header: Sequence[str],
    rows: Sequence[Sequence[str]],
    source: str = "<data>",
    options: Optional[Dict[str, Any]] = None,
) -> str: ...
def describe_rows_json(
    header: Sequence[str], rows: Sequence[Sequence[str]], source: str
) -> str: ...
def fill_rows_json(
    header: Sequence[str],
    rows: Sequence[Sequence[str]],
    report: Optional[str] = None,
    overwrite: bool = False,
    min_confidence: str = "likely",
    formulas: Sequence[str] = ...,
) -> str: ...
def scan_file_json(
    path: str,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = ...,
    with_path: Optional[str] = None,
    quick: bool = False,
    sample: Optional[int] = None,
    options: Optional[Dict[str, Any]] = None,
) -> str: ...
def fit_file_json(
    path: str,
    target: str,
    inputs: Sequence[str] = ...,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = ...,
    with_path: Optional[str] = None,
    max_size: int = 7,
    results: int = 10,
    time_limit: Optional[float] = None,
) -> str: ...
def check_report_json(
    path: str,
    report: str,
    report_name: str = "report",
    sheet: Optional[str] = None,
    with_path: Optional[str] = None,
) -> str: ...
def fill_file_json(
    path: str,
    report: Optional[str] = None,
    sheet: Optional[str] = None,
    ignore: Sequence[str] = ...,
    overwrite: bool = False,
    min_confidence: str = "likely",
    formulas: Sequence[str] = ...,
) -> str: ...
def check_report_rows_json(
    header: Sequence[str], rows: Sequence[Sequence[str]], report: str, report_name: str
) -> str: ...
def describe_file_json(
    path: str, sheet: Optional[str] = None, with_path: Optional[str] = None
) -> str: ...
def check_json(
    names: Sequence[str],
    columns: Sequence[Sequence[float]],
    target: Optional[str],
    formula: str,
    decimals: Optional[Sequence[Optional[int]]] = None,
    tolerance: Optional[float] = None,
) -> str: ...
def evaluate(names: Sequence[str], columns: Sequence[Sequence[float]], formula: str) -> List[float]: ...
def library_json(domain: Optional[str] = None) -> str: ...
def split_header(header: str) -> Tuple[str, Optional[str]]: ...
def column_values(cells: List[str]) -> Optional[List[float]]: ...
