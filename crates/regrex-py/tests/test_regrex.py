import json
import math
from pathlib import Path

import pytest

import regrex

DATA = Path(__file__).resolve().parents[2] / "regrex-cli" / "tests"


def test_search_finds_kinetic_energy():
    m = [1.0, 2.5, 4.0, 0.8, 7.2, 3.3, 5.1, 9.0]
    v = [3.0, 1.2, 7.5, 12.0, 0.6, 4.4, 2.2, 5.0]
    e = [0.5 * a * b * b for a, b in zip(m, v)]
    best = regrex.search({"m": m, "v": v}, e, target_name="E")[0]
    assert best["formula"] == "0.5 * m * v^2"
    assert best["exact"]


def test_search_with_units():
    t = [0.5 + 0.3 * i for i in range(12)]
    v0 = [1.0 + (i * 7 % 5) for i in range(12)]
    d = [4.905 * x * x for x in t]
    best = regrex.search({"t": t, "v0": v0}, d, units={"t": "s", "v0": "m/s"}, target_unit="m", max_size=5)[0]
    assert best["formula"] == "4.905 * t^2"


def test_scan_file_reports_exceptions():
    report = regrex.scan_file(DATA / "invoices.csv", ignore=["invoice"])
    assert report["schema_version"] == 1
    vat = next(d for d in report["derived"] if d["column"] == "vat")
    assert vat["formula"] == "0.21 * net"
    assert vat["exception_rows"] == [42]
    assert vat["exceptions"][0]["diagnosis"]["description"] == "used 0.1 instead of 0.21"


def test_scan_file_reads_a_sqlite_table(tmp_path):
    import csv
    import sqlite3

    rows = list(csv.reader(open(DATA / "invoices.csv", newline="")))
    db = tmp_path / "shop.db"
    with sqlite3.connect(db) as conn:
        conn.execute("CREATE TABLE customers (id INTEGER, name TEXT)")
        conn.execute(f"CREATE TABLE invoices ({', '.join(rows[0])})")
        conn.executemany(f"INSERT INTO invoices VALUES ({', '.join('?' * len(rows[0]))})", rows[1:])
    conn.close()
    report = regrex.scan_file(db, sheet="invoices", ignore=["invoice"])
    vat = next(d for d in report["derived"] if d["column"] == "vat")
    assert vat["formula"] == "0.21 * net"
    # The other tables are named, for the next call.
    assert report["sheets"] == ["customers", "invoices"]


def test_scan_mapping_with_missing_values():
    price = [10.0, 5.5, 3.2, 8.0, 1.25, 99.9, 12.3, 7.0, 0.99, 45.0, 2.5, 18.75]
    qty = [2, 4, 1, 3, 10, 1, 5, 6, 12, 2, 8, 3]
    total = [p * q for p, q in zip(price, qty)]
    total[3] = None  # missing cell
    report = regrex.scan({"price": price, "qty": qty, "total": total})
    derived = {d["column"]: d for d in report["derived"]}
    assert derived["total"]["formula"] == "price * qty"
    assert derived["total"]["checked_rows"] == 11


def test_scan_records_and_unequal_columns():
    price = [10.0, 5.5, 3.2, 8.0, 1.25, 99.9, 12.3, 7.0, 0.99, 45.0, 2.5, 18.75]
    qty = [2, 4, 1, 3, 10, 1, 5, 6, 12, 2, 8, 3]
    records = [{"price": p, "qty": q, "total": p * q} for p, q in zip(price, qty)]
    del records[3]["total"]  # a missing key is an empty cell
    derived = {d["column"]: d for d in regrex.scan(records)["derived"]}
    assert derived["total"]["formula"] == "price * qty"
    assert derived["total"]["checked_rows"] == 11
    # Columns of different lengths are a ValueError, not a crash.
    with pytest.raises(ValueError, match="as many values"):
        regrex.scan({"a": [1, 2, 3], "b": [1, 2]})


def test_scan_pandas_dataframe():
    pd = pytest.importorskip("pandas")
    df = pd.DataFrame({"a": [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], "label": list("abcdefg")})
    df["b"] = df["a"] * 3 + 1
    report = regrex.scan(df)
    assert [d["formula"] for d in report["derived"] if d["column"] == "b"] == ["3 * a + 1"]


def test_scan_dataframe_reads_dates_and_text_like_a_file():
    pd = pytest.importorskip("pandas")
    country = ["ES", "FR", "FR", "ES", "FR", "ES", "ES", "FR"] * 5
    net = [10.0 + 7.3 * i for i in range(40)]
    vat = [round((0.21 if c == "ES" else 0.2) * n, 2) for c, n in zip(country, net)]
    df = pd.DataFrame(
        {"country": country, "net": net, "vat": vat, "day": pd.date_range("2024-01-01", periods=40)}
    )
    report = regrex.scan(df)
    assert report["category_columns"] == ["country"]
    assert {"column": "day", "read_as": "dates as days since 1970-01-01"} in report["converted_columns"]
    vat_formula = next(d for d in report["derived"] if d["column"] == "vat")
    assert vat_formula["other"]["split"]["rule"] in ("country = FR", "country = ES")


def test_describe_a_dataframe_like_its_file():
    pd = pytest.importorskip("pandas")
    path = str(DATA / "invoices.csv")
    from_file = regrex.describe_file(path)
    from_frame = regrex.describe(pd.read_csv(path))
    assert from_frame["rows"] == from_file["rows"]
    assert from_frame["structure"]["order"] == from_file["structure"]["order"]
    assert [c["name"] for c in from_frame["columns"]] == [c["name"] for c in from_file["columns"]]
    assert regrex.describe([{"a": 1}, {"a": 2, "b": 3}])["rows"] == 2


def test_fill_a_dataframe_like_its_file():
    pd = pytest.importorskip("pandas")
    path = Path(__file__).resolve().parents[3] / "examples" / "data" / "invoices_gaps.csv"
    from_file = regrex.fill_file(str(path))
    from_frame = regrex.fill(pd.read_csv(path))
    assert from_frame["changes"] == from_file["changes"]
    assert from_frame["changes_total"] == from_file["changes_total"] > 0
    with pytest.raises(FileNotFoundError):
        regrex.fill_file("no-such-file.csv")


def test_fill_gives_back_a_repaired_copy_of_the_data():
    pd = pytest.importorskip("pandas")
    path = Path(__file__).resolve().parents[3] / "examples" / "data" / "invoices_gaps.csv"
    frame = pd.read_csv(path)
    out = regrex.fill(frame)
    repaired = out["data"]
    assert isinstance(repaired, pd.DataFrame)
    assert frame.isna().sum().sum() > repaired.isna().sum().sum()
    for c in out["changes"]:
        assert repaired[c["column"]].iloc[c["row"] - 1] == pytest.approx(float(c["after"]))
    assert repaired.dtypes.to_dict() == frame.dtypes.to_dict()
    records = frame.to_dict("records")
    fixed = regrex.fill(records)["data"]
    c = out["changes"][0]
    assert fixed[c["row"] - 1][c["column"]] == pytest.approx(float(c["after"]))
    assert math.isnan(records[c["row"] - 1][c["column"]]), "the data itself is left as it is"


def test_errors_are_value_errors():
    with pytest.raises(ValueError, match="unknown unit"):
        regrex.search({"x": [1.0, 2.0]}, [1.0, 2.0], units={"x": "parsecs"}, target_unit="m")
    with pytest.raises(ValueError, match="missing"):
        regrex.search({"x": [1.0, 2.0]}, [1.0, math.nan])
    with pytest.raises(TypeError):
        regrex.scan([1, 2, 3])


def test_scan_tolerates_rounded_values_like_scan_file():
    import csv

    rows = list(csv.DictReader(open(DATA / "invoices.csv", newline="")))
    data = {name: [float(r[name]) for r in rows] for name in rows[0] if name not in ("invoice", "product")}
    from_file = regrex.scan_file(DATA / "invoices.csv", ignore=["invoice"])
    from_data = regrex.scan(data)
    vat_file = next(d for d in from_file["derived"] if d["column"] == "vat")
    vat_data = next(d for d in from_data["derived"] if d["column"] == "vat")
    assert vat_data["formula"] == vat_file["formula"] == "0.21 * net"
    assert vat_data["matched_rows"] == vat_file["matched_rows"]
    assert vat_data["exception_rows"] == vat_file["exception_rows"] == [42]


def test_scan_takes_decimals_by_hand():
    net = [10.0 + 7.3 * i for i in range(40)]
    vat = [round(0.21 * x, 1) for x in net]
    report = regrex.scan({"net": net, "vat": vat}, decimals={"vat": 1})
    vat_row = next(d for d in report["derived"] if d["column"] == "vat")
    assert vat_row["formula"] == "0.21 * net"
    assert vat_row["exception_rows"] == []


def _track(tmp_path):
    """A small track table and a second file of designed radii, matched on
    line and chainage."""
    a = ["line,pk,curve,radius"]
    b = ["line,pk,design_radius"]
    for line in ("L1", "L2"):
        for pk in range(0, 400, 5):
            curve = "circular" if 100 <= pk < 300 else "straight"
            r = 500 + (pk // 100) * 100 if curve == "circular" else 0
            a.append(f"{line},{pk},{curve},{r}")
            b.append(f"{line},{pk},{r}")
    pa, pb = tmp_path / "track.csv", tmp_path / "design.csv"
    pa.write_text("\n".join(a) + "\n")
    pb.write_text("\n".join(b) + "\n")
    return pa, pb


def test_scan_file_with_a_second_file(tmp_path):
    a, b = _track(tmp_path)
    report = regrex.scan_file(a, with_=b)
    assert report["joined"]["keys"] == ["line", "pk"]
    assert report["joined"]["matched_rows"] == report["rows"] == 160
    copy = next(d for d in report["derived"] if d["column"] == "design_radius")
    assert copy["copy_of"] == "radius"


def test_quick_scan_file():
    report = regrex.scan_file(DATA / "invoices.csv", ignore=["invoice"], max_size=3, quick=True)
    assert report["quick"]["sample_rows"] == 60
    assert report["quick"]["dropped"] == []
    derived = {d["column"]: d for d in report["derived"]}
    assert "subtotal" in derived
    # price = subtotal / quantity is the same relation, listed with it.
    assert {"column": "price", "formula": "subtotal / quantity"} in derived["subtotal"]["equivalent"]


def test_describe_file_gives_the_structure(tmp_path):
    a, _ = _track(tmp_path)
    d = regrex.describe_file(a)
    assert d["describe_schema_version"] == 1
    assert d["rows"] == 160
    assert d["structure"]["groups"] == ["line"]
    assert d["structure"]["order"] == "pk"
    kinds = {c["name"]: c["kind"] for c in d["columns"]}
    assert kinds["curve"] == "text" and kinds["radius"] == "number"


def test_tolerance_finds_laws_of_measured_data():
    # A falling time measured to about 1 %: never exact within rounding.
    h = [0.5 * i for i in range(1, 61)]
    t = [
        round(math.sqrt(2 * x / 9.81) * (1 + 0.008 * (1 if i % 2 else -1) * (i % 5) / 4), 4)
        for i, x in enumerate(h, start=1)
    ]
    exact = regrex.scan({"h": h, "t": t})
    assert "tolerance" not in exact
    assert [d["column"] for d in exact["derived"]] == []
    report = regrex.scan({"h": h, "t": t}, tolerance=0.02)
    assert report["tolerance"] == 0.02
    assert [d["column"] for d in report["derived"]] == ["t"]
    with pytest.raises(ValueError):
        regrex.scan({"h": h, "t": t}, tolerance=0.9)


def test_max_formulas_finds_three_rates_mixed():
    rates = [0.21, 0.1, 0.04]
    net = [round(20 + (i * 37) % 101 + ((i * 13) % 7) / 5, 2) for i in range(90)]
    vat = [round(x * rates[(i * 7) % 3], 2) for i, x in enumerate(net)]
    data = {"net": net, "vat": vat}
    assert regrex.scan(data)["derived"] == []
    (d,) = regrex.scan(data, max_formulas=3)["derived"]
    assert d["column"] == "vat"
    formulas = [d["formula"], d["other"]["formula"]] + [o["formula"] for o in d["more_formulas"]]
    assert sorted(formulas) == ["0.04 * net", "0.1 * net", "0.21 * net"]
    with pytest.raises(ValueError):
        regrex.scan(data, max_formulas=6)
    # The deep search looks for a third formula where two leave rows.
    (d,) = regrex.scan(data, depth="deep")["derived"]
    assert len(d["more_formulas"]) == 1
    with pytest.raises(ValueError):
        regrex.scan(data, depth="deepest")


def test_a_fast_scan_finds_simple_formulas():
    net = [round(20 + (i * 37) % 101 + ((i * 13) % 7) / 5, 2) for i in range(60)]
    vat = [round(0.21 * x, 2) for x in net]
    (d,) = regrex.scan({"net": net, "vat": vat}, depth="fast")["derived"]
    assert d["formula"] == "0.21 * net"


def test_search_ranks_values_spanning_orders_of_magnitude_by_relative_error():
    a = [10 ** (-2 + 3.5 * i / 79) for i in range(80)]
    m = [0.2 + 2.0 * ((i * 37) % 80) / 80 for i in range(80)]
    p = [365.25 * x**1.5 / math.sqrt(y) for x, y in zip(a, m)]
    for i in range(3, 80, 10):
        p[i] *= 5  # catalogue errors
    found = regrex.search({"a": a, "m": m}, p, max_size=5)
    assert found[0]["formula"].endswith("* a^1.5 / sqrt(m)")
    assert found[0]["within_1pct"] >= 0.85


def test_check_report_on_a_new_file(tmp_path):
    net = [3.5 * i for i in range(1, 41)]
    old = tmp_path / "old.csv"
    new = tmp_path / "new.csv"
    old.write_text("net,vat\n" + "".join(f"{n},{0.21 * n:.2f}\n" for n in net))
    new.write_text(
        "net,vat\n"
        + "".join(f"{n},{(0.23 if i < 10 else 0.21) * n:.2f}\n" for i, n in enumerate(net))
    )
    saved = regrex.scan_file(str(old))
    report = regrex.check_report(str(new), saved)
    (check,) = report["checks"]
    assert check["formula"] == "0.21 * net"
    assert check["status"] == "worse"
    assert check["match_ratio"] == 0.75
    saved_path = tmp_path / "old.json"
    saved_path.write_text(json.dumps(saved))
    assert regrex.check_report(str(old), saved_path)["checks"][0]["status"] == "holds"
    with pytest.raises(ValueError):
        regrex.check_report(str(new), {"nothing": []})
    # The data itself, not only a file (#652).
    frame = {"net": net, "vat": [round(0.21 * n, 2) for n in net]}
    assert regrex.check_report(frame, saved)["checks"][0]["status"] == "holds"




def test_scan_file_some_columns_time_limit_and_agent_format():
    path = str(DATA / "invoices.csv")
    report = regrex.scan_file(path, ignore=["invoice"], columns=["VAT"])
    assert [d["column"] for d in report["derived"]] == ["vat"]
    assert report["derived"][0]["formula"] == "0.21 * net"

    agent = regrex.scan_file(path, ignore=["invoice"], columns=["vat"], format="agent")
    assert agent["agent_schema_version"] == 1
    assert [f["column"] for f in agent["found"]] == ["vat"]

    # A limit that has passed before the first search: nothing is searched,
    # and the report says so.
    stopped = regrex.scan_file(path, ignore=["invoice"], time_limit=1e-9)
    assert stopped["partial"]["reason"] == "time_limit"
    assert stopped["partial"]["not_searched"]

    frame = _invoices()
    assert [d["column"] for d in regrex.scan(frame, columns=["vat"])["derived"]] == ["vat"]

    with pytest.raises(ValueError, match="quick cannot be combined with columns"):
        regrex.scan_file(path, columns=["vat"], quick=True)
    with pytest.raises(ValueError, match="format"):
        regrex.scan_file(path, format="table")
    with pytest.raises(ValueError, match="no numeric column"):
        regrex.scan_file(path, columns=["nope"])




def test_a_missing_file_is_file_not_found():
    with pytest.raises(FileNotFoundError):
        regrex.scan_file("does-not-exist.csv")
    with pytest.raises(FileNotFoundError):
        regrex.describe_file("does-not-exist.csv")
    with pytest.raises(ValueError, match="has no sheets"):
        regrex.scan_file(str(DATA / "invoices.csv"), sheet="Sheet1")


def _invoices():
    import csv

    rows = list(csv.DictReader(open(DATA / "invoices.csv", newline="")))
    return {k: [float(r[k]) for r in rows] for k in ("price", "quantity", "net", "vat", "total")}


def test_fit_file_finds_the_vat_rate():
    path = str(DATA / "invoices.csv")
    result = regrex.fit_file(path, "VAT", inputs=["net", "price"], results=3)
    assert result["target"] == "vat"
    assert any(c["formula"] == "0.21 * net" for c in result["candidates"])
    with pytest.raises(ValueError, match="text read as"):
        regrex.fit_file(path, "product")
    with pytest.raises(ValueError, match="results must be"):
        regrex.fit_file(path, "vat", results=0)


def test_check_finds_the_broken_row():
    result = regrex.check(_invoices(), "vat", "0.21 * net")
    assert result["formula"] == "0.21 * net"
    assert result["exception_rows"] == [42]
    assert result["exceptions"][0]["diagnosis"]["description"] == "used 0.1 instead of 0.21"
    assert "constants" not in result


def test_check_fits_a_rate():
    result = regrex.check(_invoices(), "vat", "rate * net")
    assert result["formula"] == "0.21 * net"
    assert result["constants"] == {"rate": pytest.approx(0.21)}
    assert result["exception_rows"] == [42]


def test_check_warns_about_a_misspelled_column():
    with pytest.warns(UserWarning, match="did you mean net"):
        result = regrex.check(_invoices(), "vat", "0.21 * nett")
    assert "nett" in result["constants"]
    # Another case is the column itself, and the column may lead the formula.
    result = regrex.check(_invoices(), "VAT", "vat = rate * Net")
    assert result["formula"] == "0.21 * net"
    assert result["constants"] == {"rate": pytest.approx(0.21)}
    assert "Net was read as the column net" in result["warnings"][0]


def test_fit_shape_finds_a_power_law():
    x = [1.0 + 0.37 * i for i in range(40)]
    y = [2.5 * v**1.5 for v in x]
    result = regrex.fit_shape({"x": x, "y": y}, "y", "a * x^b")
    assert result["constants"]["a"] == pytest.approx(2.5)
    assert result["constants"]["b"] == pytest.approx(1.5)
    assert result["matched_rows"] == 40




def test_fit_writes_round_constants():
    # bmi rounded to 0.1 fits 10001 * w / h^2; written as 10000 (#509).
    data = {
        "w": [50, 60, 70, 80, 90, 55, 65],
        "h": [160, 170, 175, 180, 190, 150, 200],
        "bmi": [19.5, 20.8, 22.9, 24.7, 24.9, 24.4, 16.3],
    }
    result = regrex.fit(data, "bmi")
    assert result["candidates"][0]["formula"] == "10000 * w / h^2"


def test_a_pandas_index_of_dates_is_a_column():
    pd = pytest.importorskip("pandas")
    # An index of dates is read as the first column, as to_csv writes it;
    # fill gives the frame back with its index (#554).
    idx = pd.date_range("2024-01-01", periods=40, freq="D", name="day")
    df = pd.DataFrame({"visits": [100 + 3 * i for i in range(40)]}, index=idx)
    df["orders"] = df["visits"] // 10
    assert regrex.scan(df)["columns"] == ["day", "visits", "orders"]
    holes = df.copy()
    holes.iloc[3, 1] = float("nan")
    repaired = regrex.fill(holes)["data"]
    assert list(repaired.columns) == ["visits", "orders"]
    assert repaired.index.equals(df.index)
    assert repaired.iloc[3, 1] == df.iloc[3, 1]
    # A model's inputs leave the index out.
    model = regrex.Regressor().fit(df[["visits"]], df["orders"])
    assert list(model.feature_names_in_) == ["visits"]


def test_durations_of_whole_days_are_days():
    pd = pytest.importorskip("pandas")
    # end - start of two dates is days, not 1440 * days (#591).
    start = pd.date_range("2024-01-01", periods=30, freq="3D")
    days = [i % 7 + 1 for i in range(30)]
    df = pd.DataFrame({"days": days, "dur": [pd.Timedelta(days=d) for d in days]})
    found = {d["column"]: d["formula"] for d in regrex.scan(df)["derived"]}
    assert found.get("dur") == "days", found


def test_check_takes_a_rule_as_a_scan_writes_it():
    # A rule for a yes/no column, with a row that breaks it (#610).
    data = {
        "due": [10, 12, 8, 20, 5],
        "delivered": [12, 12, 7, 25, 5],
        "late": ["yes", "no", "no", "yes", "yes"],
    }
    out = regrex.check(data, "late = yes when delivered > due, else no")
    assert (out["matched_rows"], out["checked_rows"]) == (4, 5)
    assert out["wrong_rows"] == [5]
    out = regrex.check(data, "late", "yes when delivered >= due, else no")
    assert out["matched_rows"] == 4


def test_fill_gives_a_category_from_its_rule():
    # late from delivered and due, with two empty cells (#612).
    due = [(i * 7) % 29 + 1 for i in range(120)]
    done = [d + (i * 3) % 11 - 5 for i, d in enumerate(due)]
    late = ["yes" if e > d else "no" for d, e in zip(due, done)]
    late[5] = None
    late[9] = None
    out = regrex.fill({"due": due, "delivered": done, "late": late})
    filled = out["data"]["late"]
    assert filled[5] == ("yes" if done[5] > due[5] else "no")
    assert filled[9] == ("yes" if done[9] > due[9] else "no")
    # A column of booleans gets a boolean.
    flags = [e > d for d, e in zip(due, done)]
    flags[5] = None
    out = regrex.fill({"due": due, "delivered": done, "late": flags})
    assert out["data"]["late"][5] is (done[5] > due[5])


def test_check_a_formula_as_the_scan_prints_it():
    # #660: a formula per category, and a rounding after a formula.
    data = {
        "segment": ["a", "b"] * 30,
        "amount": list(range(60)),
        "fee": [round(i * 0.1, 1) if i % 2 == 0 else 0 for i in range(60)],
    }
    r = regrex.check(data, "fee", "by segment: a: 0.1 * amount; b: 0")
    assert r["matched_rows"] == 60
    net = list(range(1, 41))
    r = regrex.check({"net": net, "vat": [round(0.21 * n, 2) for n in net]}, "vat",
                     "0.21 * net, rounded to 2 decimals")
    assert r["matched_rows"] == 40


def test_fill_from_formulas_given():
    # #643: fill from the formula and the rule given, not from a scan.
    due = [(i * 7) % 29 + 1 for i in range(60)]
    done = [d + (i * 3) % 11 - 5 for i, d in enumerate(due)]
    late = ["yes" if e > d else "no" for d, e in zip(due, done)]
    net = [10 + i for i in range(60)]
    vat = [round(0.21 * n, 2) for n in net]
    late[3] = None
    vat[8] = None
    out = regrex.fill(
        {"net": net, "vat": vat, "due": due, "delivered": done, "late": late},
        formulas=["vat = 0.21 * net", "late = yes when delivered > due, else no"],
    )
    assert out["data"]["late"][3] == ("yes" if done[3] > due[3] else "no")
    assert out["data"]["vat"][8] == round(0.21 * net[8], 2)
    with pytest.raises(ValueError, match="too few to fill from"):
        regrex.fill({"net": net, "vat": vat}, formulas="vat = 0.5 * net")


def test_fill_gives_a_text_column_set_by_another():
    # region from the other rows of its country (#634).
    codes = ["ES", "FR", "DE", "IT", "US", "CA", "MX", "JP", "CN", "IN", "BR", "AR", "CL"]
    regions = ["EU"] * 4 + ["AM"] * 3 + ["AS"] * 3 + ["SA"] * 3
    country = [codes[i * 7 % 13] for i in range(200)]
    region = [regions[i * 7 % 13] for i in range(200)]
    region[3] = None
    out = regrex.fill({"order": list(range(200)), "country": country, "region": region})
    assert out["data"]["region"][3] == regions[3 * 7 % 13]


def test_evaluate_takes_a_formula_with_its_column():
    # `total = qty * price`, as a scan writes it (#606).
    data = {"qty": [3, 2], "price": [1.5, 4.0]}
    assert regrex.evaluate(data, "total = qty * price") == [4.5, 8.0]
    # As pandas code writes it (#676).
    assert regrex.evaluate(data, "np.sqrt(qty**2) * price") == [4.5, 8.0]


def test_pandas_durations_are_minutes():
    # A Timedelta column was left out (#513).
    pd = pytest.importorskip("pandas")
    qty = [1 + (i * 7) % 19 for i in range(50)]
    df = pd.DataFrame({"qty": qty, "dur": pd.to_timedelta([95 * q for q in qty], unit="min")})
    report = regrex.scan(df)
    assert [(d["column"], d["formula"]) for d in report["derived"]] == [("dur", "95 * qty")]
    assert {"column": "dur", "read_as": "times as minutes"} in report["converted_columns"]


def test_arrow_tables_and_duckdb_relations():
    # Both failed with "Index must either be string or integer" (#517).
    pa = pytest.importorskip("pyarrow")
    qty = [1 + (i * 7) % 19 for i in range(50)]
    price = [2.5 + (i * 13) % 40 for i in range(50)]
    table = pa.table({"qty": qty, "price": price, "total": [q * p for q, p in zip(qty, price)]})
    for data in (table, table.to_batches()[0]):
        report = regrex.scan(data)
        assert [(d["column"], d["formula"]) for d in report["derived"]] == [("total", "qty * price")]
    duckdb = pytest.importorskip("duckdb")
    rel = duckdb.sql("select i as qty, i * 0.5 + 1 as price, i * (i * 0.5 + 1) as total from range(1, 60) t(i)")
    assert regrex.scan(rel)["derived"][0]["formula"] == "qty * price"


def test_one_name_as_text_is_one_name():
    # ignore="half" ignored the letters h, a, l, f (#523).
    data = {
        "qty": [1, 2, 3, 4, 5, 6, 7],
        "price": [2, 4, 6, 1, 3, 5, 7],
        "total": [2, 8, 18, 4, 15, 30, 49],
        "half": [1, 2, 3, 4, 5, 6, 7.0],
    }
    report = regrex.scan(data, ignore="half")
    assert [d["column"] for d in report["derived"]] == ["total"]
    assert regrex.fit(data, "total", inputs="qty")["inputs"] == ["qty"]
    assert regrex.fit(data, "total", ignore="half")["inputs"] == ["qty", "price"]


def test_fill_file_fills_gaps_and_lists_the_changes(tmp_path):
    gaps = Path(__file__).resolve().parents[3] / "examples" / "data" / "invoices_gaps.csv"
    report = regrex.scan_file(str(DATA / "invoices.csv"), ignore=["invoice"])
    result = regrex.fill_file(str(gaps), report=report, overwrite=True)
    filled = [c for c in result["changes"] if c["status"] == "filled"]
    assert {c["column"] for c in filled} == {"total"}
    assert result["changes_total"] == len(result["changes"])
    total = next(c for c in result["columns"] if c["column"] == "total")
    assert total["filled"] == 2
    # The repaired table, with the filled cells in it.
    header, rows = result["header"], result["rows"]
    col = header.index("total")
    for c in filled:
        assert rows[c["row"] - 1][col] == c["after"]
    with pytest.raises(ValueError, match="min_confidence"):
        regrex.fill_file(str(gaps), min_confidence="maybe")


def test_check_rejects_unknown_columns():
    with pytest.raises(ValueError):
        regrex.check({"x": [1.0, 2.0]}, "y", "x")
    with pytest.raises(ValueError):
        regrex.check({"x": [1.0, 2.0], "y": [2.0, 4.0]}, "y", "a * b * c * d * e * x")


def test_check_refuses_the_column_itself():
    data = {"net": [10.0, 20.0, 30.0], "vat": [2.1, 4.2, 6.3], "total": [12.1, 24.2, 36.3]}
    for formula in ("total", "total - vat", "2 * total - net"):
        with pytest.raises(ValueError, match="uses total itself"):
            regrex.check(data, "total", formula)


def test_out_of_range_options_are_value_errors():
    data = {"x": [1.0, 2.0, 3.0], "y": [2.0, 4.0, 6.0]}
    with pytest.raises(ValueError, match="max_size must be from 1 to 9"):
        regrex.search({"x": data["x"]}, data["y"], max_size=10**9)
    with pytest.raises(ValueError, match="max_size must be from 1 to 9"):
        regrex.search({"x": data["x"]}, data["y"], max_size=0)
    with pytest.raises(ValueError, match="max_params must be from 0 to 3"):
        regrex.search({"x": data["x"]}, data["y"], max_params=4)
    with pytest.raises(ValueError, match="max_results must be from 1 to 50"):
        regrex.search({"x": data["x"]}, data["y"], max_results=0)
    with pytest.raises(ValueError, match="min_match must be from 0 to 1"):
        regrex.scan(data, min_match=math.nan)
    with pytest.raises(ValueError, match="min_match must be from 0 to 1"):
        regrex.scan(data, min_match=1.5)
    with pytest.raises(ValueError, match="max_size must be from 1 to 9"):
        regrex.scan(data, max_size=10**9)
    # Bad options fail before the file is read: this file does not exist.
    with pytest.raises(ValueError, match="max_size must be from 1 to 9"):
        regrex.scan_file("does-not-exist.csv", max_size=0)


def test_evaluate():
    assert regrex.evaluate({"m": [2.0, 4.0], "v": [3.0, 1.0]}, "0.5 * m * v^2") == [9.0, 2.0]


def test_library_lists_formulas_by_domain():
    everything = regrex.library()
    finance = regrex.library("finance")
    assert 0 < len(finance) < len(everything)
    assert all(f["domain"] == "finance" for f in finance)
    assert {"id", "name", "formula", "variables"} <= set(finance[0])
    with pytest.raises(ValueError):
        regrex.library("astrology")


def test_scan_library_only():
    invoices = _invoices()
    report = regrex.scan({k: invoices[k] for k in ("net", "vat")}, library_only=True)
    vat = next(d for d in report["derived"] if d["column"] == "vat")
    assert vat["formula"] == "0.21 * net"
    assert vat["exception_rows"] == [42]
    with pytest.raises(ValueError):
        regrex.scan(_invoices(), library_only=True, domain="astrology")
    with pytest.raises(ValueError):
        regrex.scan(_invoices(), domain="finance")


def test_scan_file_library_only():
    report = regrex.scan_file(DATA / "invoices.csv", ignore=["invoice"], library_only=True, domain="finance")
    formulas = {d["column"]: d["formula"] for d in report["derived"]}
    assert formulas["subtotal"] == "price * quantity"
    assert formulas["total"] in ("net + vat", "1.21 * net")


def test_scan_operators_and_inputs():
    data = _invoices()
    report = regrex.scan(data, operators=["+", "*"], max_inputs=3, max_params=1)
    total = next(d for d in report["derived"] if d["column"] == "total")
    assert total["formula"] in ("net + vat", "vat + net")
    with pytest.raises(ValueError):
        regrex.scan(data, operators=["tan"])
    with pytest.raises(ValueError):
        regrex.scan(data, max_inputs=0)


def test_numpy_and_polars_inputs():
    np = pytest.importorskip("numpy")
    m = np.array([1.0, 2.5, 4.0, 0.8, 7.2, 3.3, 5.1, 9.0])
    v = np.array([3.0, 1.2, 7.5, 12.0, 0.6, 4.4, 2.2, 5.0])
    best = regrex.search({"m": m, "v": v}, 0.5 * m * v * v, target_name="E")[0]
    assert best["formula"] == "0.5 * m * v^2"
    pl = pytest.importorskip("polars")
    frame = pl.DataFrame({"m": m, "v": v, "E": 0.5 * m * v * v, "name": [str(i) for i in range(8)]})
    report = regrex.scan(frame)
    assert any(d["column"] == "E" for d in report["derived"])


def test_regressor_fits_and_predicts():
    np = pytest.importorskip("numpy")
    rng = np.random.default_rng(1)
    X = rng.uniform(1, 5, size=(60, 2))
    y = 3.0 * X[:, 0] / X[:, 1]
    model = regrex.Regressor(max_size=5).fit(X, y)
    assert model.formula_ == "3 * x0 / x1"
    assert model.feature_names_in_ == ["x0", "x1"]
    pred = model.predict(X[:5])
    assert np.allclose(pred, y[:5])
    assert model.score(X, y) == pytest.approx(1.0)
    assert model.get_params()["max_size"] == 5
    assert model.set_params(max_size=6).max_size == 6
    with pytest.raises(ValueError):
        regrex.Regressor().predict(X)


def test_regressor_in_a_scikit_learn_pipeline():
    sklearn = pytest.importorskip("sklearn")
    from sklearn.base import clone
    from sklearn.model_selection import cross_val_score

    np = pytest.importorskip("numpy")
    rng = np.random.default_rng(2)
    X = rng.uniform(1, 5, size=(80, 2))
    y = X[:, 0] ** 2 + X[:, 1]
    assert clone(regrex.Regressor(max_size=5)).max_size == 5
    scores = cross_val_score(regrex.Regressor(max_size=5), X, y, cv=3)
    assert min(scores) > 0.999
    assert sklearn


def test_scan_file_exports_formulas_that_compute_the_column():
    pd = pytest.importorskip("pandas")
    path = DATA / "invoices.csv"
    report = regrex.scan_file(path, ignore=["invoice"], export="python")
    export = report["export"]
    assert export["language"] == "python"
    namespace = {}
    exec(export["code"], namespace)
    df = namespace["add_regrex_columns"](pd.read_csv(path))
    # The file has a few deliberate mistakes; every other row matches.
    for column in ["vat", "total"]:
        d = next(d for d in report["derived"] if d["column"] == column)
        same = ((df[column + "_regrex"] - df[column]).abs() < 1e-9).sum()
        assert same == d["matched_rows"]


def test_scan_export_sql_and_bad_language():
    net = [1.5 * i for i in range(1, 41)]
    vat = [round(0.21 * n, 2) for n in net]
    report = regrex.scan({"net": net, "vat": vat}, export="sql")
    assert 'AS "vat_regrex"' in report["export"]["code"]
    assert 'FROM "data"' in report["export"]["code"]
    with pytest.raises(ValueError):
        regrex.scan({"net": net, "vat": vat}, export="cobol")


def test_scan_a_numpy_array():
    np = pytest.importorskip("numpy")
    x = np.arange(30.0)
    data = np.column_stack([x, 3 * x + 2])
    report = regrex.scan(data, columns=["x1"])
    assert report["derived"][0]["formula"] == "3 * x0 + 2"
    assert [c["name"] for c in regrex.describe(data)["columns"]] == ["x0", "x1"]


def test_check_takes_the_column_in_the_formula():
    data = {"net": [10.0, 20, 30, 40], "vat": [2.1, 4.2, 6.3, 8.4]}
    assert regrex.check(data, "vat = 0.21 * net")["matched_rows"] == 4
    with pytest.raises(ValueError, match="names no column"):
        regrex.check(data, "0.21 * net")
    # As pandas code writes it (#683).
    assert regrex.check(data, "df['vat'] = round(df['net'] * 0.21, 2)")["matched_rows"] == 4


def test_units_in_the_column_names_of_a_table_are_read_as_in_a_file():
    data = {
        "net (EUR)": [10.0, 20, 30, 40, 50, 60, 70, 80, 90, 100],
        "vat (EUR)": [2.1, 4.2, 6.3, 8.4, 10.5, 12.6, 14.7, 16.8, 18.9, 21.0],
    }
    report = regrex.scan(data)
    assert report["columns"] == ["net", "vat"]
    assert report["derived"][0]["formula"] in ("0.21 * net", "4.7619 * vat")
    assert regrex.check(data, "vat = rate * net")["formula"] == "0.21 * net"
    assert regrex.check(data, "vat (EUR)", "0.21 * net")["matched_rows"] == 10


def test_a_column_with_empty_cells_is_kept():
    # 5 of 30 cells empty: still a column of numbers, not text (#377).
    pd = pytest.importorskip("pandas")
    price = [float("nan") if i % 7 == 0 else 2 + 1.5 * i for i in range(30)]
    df = pd.DataFrame({"name": ["x"] * 30, "price": price})
    df["total"] = df.price * 2
    assert sorted(regrex._columns(df)) == ["price", "total"]
    assert regrex.check(df, "total = 2 * price")["matched_rows"] == 25


def test_date_columns_are_checked_as_scan_reads_them():
    # Dates as days since 1970, with a time as minutes, in UTC (#380).
    pd = pytest.importorskip("pandas")
    df = pd.DataFrame({"start": pd.date_range("2025-01-01", periods=30, freq="D")})
    df["end"] = df.start + pd.Timedelta(days=30)
    df["t"] = pd.date_range("2025-01-01 08:00", periods=30, freq="h", tz="Europe/Madrid")
    df["t2"] = df.t + pd.Timedelta(minutes=45)
    assert regrex.check(df, "end = start + 30")["matched_rows"] == 30
    assert regrex.check(df, "t2 = t + 45")["matched_rows"] == 30
    assert regrex.fit_shape(df, "end", "start + k")["formula"] == "start + 30"
    ranges = regrex.scan(df)["derived"]
    by_column = {r["column"]: r["min"] for d in ranges for r in d["checked_range"]}
    assert by_column["start"] == regrex._values(df.start)[0]
    assert by_column["t"] == regrex._values(df.t)[0]
    # Seconds are a fraction of a minute, as in a file (#667).
    s = pd.DataFrame({"a": pd.to_datetime(["2025-01-01 10:00:09", "2025-01-01 11:30:50"] * 10)})
    s["b"] = s.a + pd.to_timedelta([6.25, 7.5] * 10, unit="min")
    s["minutes"] = [6.25, 7.5] * 10
    assert regrex.check(s, "minutes = b - a")["matched_rows"] == 20


def test_fit_a_data_frame():
    rows = [{"w": w, "h": 1.5 + i / 50} for i, w in enumerate([1, 2, 3, 4, 5, 6, 7, 8, 9, 10] * 3)]
    for r in rows:
        r["bmi"] = r["w"] * 10 / r["h"] ** 2
    out = regrex.fit(rows, "bmi")
    assert out["target"] == "bmi"
    assert any(c["formula"] == "10 * w / h^2" and c["exact"] for c in out["candidates"])
    assert regrex.fit(rows, "bmi", inputs=["w"])["inputs"] == ["w"]
    with pytest.raises(ValueError, match="did you mean"):
        regrex.fit(rows, "bmii")


def test_polars_lazy_frames_and_series():
    pl = pytest.importorskip("polars")
    df = pl.DataFrame({"qty": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] * 3,
                       "price": [float(i % 7 + 1) * 1.5 for i in range(30)]})
    df = df.with_columns((pl.col("qty") * pl.col("price")).alias("total"))
    import warnings
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        assert [d["formula"] for d in regrex.scan(df.lazy())["derived"]] == ["qty * price"]
        assert regrex.check(df.lazy(), "total", "qty * price")["matched_rows"] == 30
    assert regrex.describe(df["qty"])["rows"] == 30


def test_regressor_predicts_a_bare_array_by_position():
    X = {"m": [1.0 + i / 4 for i in range(40)], "v": [5.0 - i / 13 for i in range(40)]}
    y = [0.5 * m * v * v for m, v in zip(X["m"], X["v"])]
    r = regrex.Regressor().fit(X, y)
    rows = [[X["m"][i], X["v"][i]] for i in range(3)]
    assert list(r.predict(rows)) == pytest.approx(y[:3])
    with pytest.raises(ValueError, match="fitted on 2: m, v"):
        r.predict([[1.0], [2.0]])


def test_pandas_column_labels_become_names():
    pd = pytest.importorskip("pandas")
    rows = [[i, (i * 7) % 11 + 1] for i in range(1, 31)]
    df = pd.DataFrame([[a, b, a * b] for a, b in rows], columns=pd.MultiIndex.from_tuples(
        [("in", "qty"), ("in", "price"), ("out", "total")]))
    assert [d["column"] for d in regrex.scan(df)["derived"]] == ["out total"]
    df = pd.DataFrame([[a, b, a * b] for a, b in rows])
    assert [(d["column"], d["formula"]) for d in regrex.scan(df)["derived"]] == [("x2", "x0 * x1")]
    df = pd.DataFrame([[a, b, a * b] for a, b in rows], columns=["a", "a", "b"])
    assert [(d["column"], d["formula"]) for d in regrex.scan(df)["derived"]] == [("b", "a * a_2")]


def test_evaluate_takes_the_formula_first_too():
    data = {"a": [1.0, 2.0], "b": [3.0, 4.0]}
    assert regrex.evaluate(data, "a * b") == regrex.evaluate("a * b", data) == [3.0, 8.0]
    with pytest.raises(TypeError, match="formula must be text"):
        regrex.evaluate(data, 3)
    with pytest.raises(ValueError, match="the columns are a, b"):
        regrex.evaluate(data, "a * c")


def test_regressor_refuses_input_as_scikit_learn_does():
    np = pytest.importorskip("numpy")
    X = np.column_stack([np.arange(1.0, 21.0), np.arange(2.0, 22.0)])
    y = X[:, 0] * X[:, 1]
    with pytest.raises(ValueError, match="not fitted"):
        regrex.Regressor().predict(X)
    with pytest.raises(ValueError, match="Reshape your data"):
        regrex.Regressor().fit(X[:, 0], y)
    bad = X.copy()
    bad[3, 1] = np.nan
    with pytest.raises(ValueError, match="NaN or infinity"):
        regrex.Regressor().fit(bad, y)
    with pytest.raises(ValueError, match="requires y"):
        regrex.Regressor().fit(X, None)
    model = regrex.Regressor(max_size=3).fit(X, y.reshape(-1, 1))
    with pytest.raises(ValueError, match="expecting 2 features"):
        model.predict(X[:, :1].reshape(-1, 1))


def test_regressor_reads_a_frame_of_number_labels_as_x0_x1():
    pd = pytest.importorskip("pandas")
    np = pytest.importorskip("numpy")
    X = np.column_stack([np.arange(1.0, 31.0), (np.arange(30) % 7) + 1.0])
    y = 3 * X[:, 1]
    frame = regrex.Regressor(max_size=3).fit(pd.DataFrame(X), y)
    array = regrex.Regressor(max_size=3).fit(X, y)
    assert frame.formula_ == array.formula_ == "3 * x1"


def test_text_numbers_in_a_frame_are_read_as_a_file_reads_them():
    # `10%` is 0.1 and `$1,200` is 1200 in check, evaluate and fit, as in
    # scan and in a file (#689).
    pd = pytest.importorskip("pandas")
    df = pd.DataFrame(
        {
            "price": [100.0, 80.0, 50.0, 20.0] * 5,
            "discount": ["10%", "0%", "5%", "20%"] * 5,
        }
    )
    df["net"] = df.price * ([0.9, 1.0, 0.95, 0.8] * 5)
    out = regrex.check(df, "net = price * (1 - discount)")
    assert out["match_ratio"] == 1.0
    assert "discount" in out["inputs"]
    money = pd.DataFrame({"a": ["$1,200", "$300"] * 3, "b": [1, 2] * 3})
    assert regrex.evaluate(money, "a * b")[:2] == [1200.0, 600.0]
