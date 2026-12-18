#!/usr/bin/env python3
"""Regrex on the Feynman equations of SRBench (PMLB), next to gplearn.

    python benchmarks/srbench/run.py                 # every equation, 0 % and 1 % noise
    python benchmarks/srbench/run.py --only I_6_2a   # some equations
    python benchmarks/srbench/run.py --methods regrex
    python benchmarks/srbench/run.py --shard 2/8 --results /tmp/out   # an eighth of them
    python benchmarks/srbench/run.py --subset --results /tmp/new --compare benchmarks/srbench/results
                                                     # 30 equations, gained and lost
    python benchmarks/srbench/run.py --rescore --methods regrex pysr gplearn
                                                     # check saved formulas again
    python benchmarks/srbench/run.py --noise srbench # SRBench's 0, 0.1 %, 1 % and 10 %
    python benchmarks/srbench/run.py --set strogatz --methods regrex pysr
                                                     # the 14 held-out Strogatz ODEs

Needs `pmlb`-free internet access to raw.githubusercontent.com and
media.githubusercontent.com (the datasets are cached in
benchmarks/srbench/.cache), the `regrex` command (cargo build --release -p
regrex-cli) and, for the comparison, `pip install gplearn sympy` and
`pip install pysr` (`--methods pysr`, which installs Julia on first use).

For each equation the same rows are used by every method: 1000 rows to
search on and 1000 other rows to check the result, picked with a fixed seed.
With noise, Gaussian noise of standard deviation `noise * RMS(y)` is added to
the target of the search rows only, as in SRBench.

An equation counts as **recovered** when the formula found is the true one
up to a constant factor or offset that sympy can simplify away (SRBench's
"symbolic solution"), after constants within 1e-6 of a simple number (`1.5`,
`1/(4*pi)`) are made exact and logs and powers are expanded, so that
`d^1.5 / (sqrt(G) * sqrt(m1 + m2))` and `-log(V1 / V2)` count; **accurate** when R² on the check rows, against the
noiseless target, is at least 0.999.

Results go to benchmarks/srbench/results/<method>_<noise>.csv, one row per
equation, and a summary is printed.
"""

from __future__ import annotations

import argparse
import csv
import gzip
import io
import json
import math
import os
import random
import re
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
CACHE = HERE / ".cache"
RESULTS = HERE / "results"
REPO = HERE.parent.parent
PMLB = "https://raw.githubusercontent.com/EpistasisLab/pmlb/master"
LFS = "https://media.githubusercontent.com/media/EpistasisLab/pmlb/master"
# `--subset`: 30 equations, half recovered and half missed by Regrex on
# 2026-12-07, for quick before/after checks. The full run stays the reference.
SUBSET = [
    "III_10_19", "III_15_27", "II_10_9", "II_13_17", "II_27_16", "II_34_29a", "II_38_14",
    "II_6_15a", "I_11_19", "I_13_12", "I_18_14", "I_32_5", "I_39_1", "I_43_31", "I_9_18",
    "III_15_12", "III_8_54", "II_24_17", "I_12_11", "I_15_3x", "I_26_2", "I_30_5", "I_37_4",
    "I_48_2", "I_6_2b", "test_12", "test_15", "test_19", "test_3", "test_6",
]
# SRBench's noise levels, for `--noise srbench`.
SRBENCH_NOISE = [0.0, 0.001, 0.01, 0.1]
TRAIN_ROWS = 1000
TEST_ROWS = 1000
SEED = 42


# --- data -----------------------------------------------------------------


def fetch(url: str, path: Path) -> Path:
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        with urllib.request.urlopen(url, timeout=120) as r:
            data = r.read()
        path.write_bytes(data)
    return path


def equation_names(prefix: str = "feynman_") -> list[str]:
    path = fetch(f"{PMLB}/pmlb/all_summary_stats.tsv", CACHE / "all_summary_stats.tsv")
    with open(path) as f:
        rows = csv.DictReader(f, delimiter="\t")
        return sorted(r["dataset"] for r in rows if r["dataset"].startswith(prefix))


def true_formula(name: str) -> str:
    """The `f = ...` line of the dataset's description (`x' = ...` for the
    Strogatz equations)."""
    path = fetch(f"{PMLB}/datasets/{name}/metadata.yaml", CACHE / name / "metadata.yaml")
    text = path.read_text()
    for line in text.splitlines():
        m = re.match(r"\s*([A-Za-z_][A-Za-z0-9_]*)'?\s*=\s*(.+?)\s*$", line)
        if m and m.group(1) not in ("dataset", "source", "publication", "task"):
            return m.group(2)
    raise ValueError(f"no formula in {name}/metadata.yaml")


def load(name: str) -> tuple[list[str], list[list[float]]]:
    path = fetch(f"{LFS}/datasets/{name}/{name}.tsv.gz", CACHE / name / f"{name}.tsv.gz")
    with gzip.open(path, "rt") as f:
        reader = csv.reader(f, delimiter="\t")
        header = next(reader)
        rows = [[float(v) for v in r] for r in reader]
    # The target goes last (the Strogatz files have it first).
    t = header.index("target") if "target" in header else len(header) - 1
    order = [i for i in range(len(header)) if i != t] + [t]
    return [header[i] for i in order], [[r[i] for i in order] for r in rows]


def split(rows: list[list[float]], noise: float):
    # Datasets smaller than 2000 rows (Strogatz has 400) are split 75/25,
    # as in SRBench.
    n_train = min(TRAIN_ROWS, len(rows) * 3 // 4)
    n_test = min(TEST_ROWS, len(rows) - n_train)
    rng = random.Random(SEED)
    idx = rng.sample(range(len(rows)), n_train + n_test)
    train = [list(rows[i]) for i in idx[:n_train]]
    test = [rows[i] for i in idx[n_train:]]
    if noise > 0:
        rms = math.sqrt(sum(r[-1] ** 2 for r in train) / len(train))
        nrng = random.Random(SEED + 1)
        for r in train:
            r[-1] += nrng.gauss(0.0, noise * rms)
    return train, test


# --- formulas -------------------------------------------------------------


def to_sympy(text: str, names: list[str]):
    import sympy as sp

    symbols = {n: sp.Symbol(n, real=True) for n in names}
    text = text.replace("^", "**").replace("π", "pi").replace("²", "**2")
    text = re.sub(r"\bln\(", "log(", text)
    local = dict(symbols)
    local.update({"pi": sp.pi, "e": sp.E, "exp": sp.exp, "sqrt": sp.sqrt, "log": sp.log,
                  "sin": sp.sin, "cos": sp.cos, "tan": sp.tan, "tanh": sp.tanh,
                  "arcsin": sp.asin, "arccos": sp.acos, "arctan": sp.atan,
                  "asin": sp.asin, "acos": sp.acos, "atan": sp.atan})
    return sp.sympify(text, locals=local)


class Timeout(Exception):
    pass


def _alarm(signum, frame):
    raise Timeout()


def normalize(expr):
    """`expr` with floats close to simple numbers made exact (`1.5` is
    `3/2`, `0.0795775` is `1/(4*pi)`), logs of quotients split and powers
    and radicals merged, so that equal formulas written differently
    simplify to the same thing."""
    import sympy as sp

    def exact(x):
        v = sp.nsimplify(x, [sp.pi, sp.E], tolerance=1e-6, rational=False)
        return v if abs(float(v) - float(x)) <= 1e-6 * max(1.0, abs(float(x))) else x

    expr = expr.xreplace({f: exact(f) for f in expr.atoms(sp.Float)})
    expr = sp.expand_log(expr, force=True)
    return sp.radsimp(sp.powsimp(expr, force=True))


def same_up_to_constant(found, truth, seconds: int = 30) -> bool:
    """SRBench's symbolic solution: `truth - found` or `truth / found` is a
    constant (not zero)."""
    import sympy as sp

    if found is None:
        return False
    signal.signal(signal.SIGALRM, _alarm)
    signal.alarm(seconds)
    try:
        for f in (found, normalize(found)):
            diff = sp.simplify(sp.expand_log(truth - f, force=True))
            if diff.free_symbols == set() and diff.is_finite is not False:
                return True
            ratio = sp.simplify(sp.expand_log(truth / f, force=True))
            if ratio.free_symbols == set() and ratio != 0 and ratio.is_finite is not False:
                return True
        # Tiny leftovers of a search (`m - 5.96e-8`) vanish when the ratio's
        # floats are rounded to 5 digits.
        ratio = sp.nsimplify(sp.simplify(truth / found), rational=False, tolerance=1e-5)
        return ratio.free_symbols == set()
    except Timeout:
        return False
    except Exception:
        return False
    finally:
        signal.alarm(0)


def r2(pred: list[float], y: list[float]) -> float:
    mean = sum(y) / len(y)
    ss_tot = sum((v - mean) ** 2 for v in y)
    ss_res = sum((p - v) ** 2 for p, v in zip(pred, y))
    if not math.isfinite(ss_res):
        return float("-inf")
    return 1.0 - ss_res / ss_tot if ss_tot > 0 else (1.0 if ss_res == 0 else float("-inf"))


def evaluate(expr, names: list[str], rows: list[list[float]]) -> list[float]:
    import sympy as sp

    f = sp.lambdify([sp.Symbol(n, real=True) for n in names], expr, "math")
    out = []
    for r in rows:
        try:
            v = complex(f(*r[:-1]))
            out.append(v.real if abs(v.imag) < 1e-12 else float("nan"))
        except (ValueError, ZeroDivisionError, OverflowError, TypeError):
            out.append(float("nan"))
    return out


# --- methods --------------------------------------------------------------


def regrex_binary() -> str:
    exe = REPO / "target" / "release" / ("regrex.exe" if os.name == "nt" else "regrex")
    return str(exe) if exe.exists() else "regrex"


def run_regrex(names: list[str], train: list[list[float]], max_size: int) -> str | None:
    """`regrex scan` on the target column (sums, power laws, known
    constants) and, when it finds nothing, the best formula of `regrex fit`."""
    target = names[-1]
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "data.csv"
        with open(path, "w", newline="") as f:
            w = csv.writer(f)
            w.writerow(names)
            for r in train:
                w.writerow([repr(v) for v in r])
        exe = regrex_binary()
        scan = subprocess.run(
            [exe, "scan", str(path), "--columns", target, "--json", "--max-size", str(max_size)],
            capture_output=True, text=True, check=True,
        )
        for d in json.loads(scan.stdout)["derived"]:
            if d["column"] == target and d.get("regime") is None and d.get("other") is None:
                return d["formula"]
        fit = subprocess.run(
            [exe, "fit", str(path), "--target", target, "--json", "--max-size", str(max_size)],
            capture_output=True, text=True, check=True,
        )
        candidates = json.loads(fit.stdout)["candidates"]
        return candidates[0]["formula"] if candidates else None


def run_gplearn(names: list[str], train: list[list[float]], generations: int) -> str | None:
    from gplearn.genetic import SymbolicRegressor

    model = SymbolicRegressor(
        population_size=1000,
        generations=generations,
        function_set=("add", "sub", "mul", "div", "sqrt", "log", "sin", "cos", "neg", "inv"),
        parsimony_coefficient=0.001,
        random_state=SEED,
        n_jobs=1,
    )
    x = [r[:-1] for r in train]
    y = [r[-1] for r in train]
    model.fit(x, y)
    return gplearn_to_infix(str(model._program), names[:-1])


def run_pysr(names: list[str], train: list[list[float]], seconds: int) -> str | None:
    from pysr import PySRRegressor

    model = PySRRegressor(
        binary_operators=["+", "-", "*", "/"],
        unary_operators=["sqrt", "log", "exp", "sin", "cos"],
        maxsize=30,
        niterations=100000,
        timeout_in_seconds=seconds,
        random_state=SEED,
        progress=False,
        verbosity=0,
    )
    x = [r[:-1] for r in train]
    y = [r[-1] for r in train]
    with tempfile.TemporaryDirectory() as tmp:
        model.set_params(output_directory=tmp)
        model.fit(x, y)
    # Columns are x0, x1, ... to PySR: some Feynman names (gamma, lambda)
    # are sympy functions.
    text = str(model.sympy())
    return re.sub(r"\bx(\d+)\b", lambda m: names[int(m.group(1))], text)


def gplearn_to_infix(program: str, names: list[str]) -> str:
    tokens = re.findall(r"[A-Za-z_][A-Za-z0-9_]*|-?\d+\.?\d*(?:e-?\d+)?|[(),]", program)
    pos = 0
    arity = {"add": 2, "sub": 2, "mul": 2, "div": 2, "sqrt": 1, "log": 1, "sin": 1,
             "cos": 1, "neg": 1, "inv": 1, "abs": 1}

    def parse() -> str:
        nonlocal pos
        tok = tokens[pos]
        pos += 1
        if tok in arity:
            pos += 1  # (
            args = []
            for i in range(arity[tok]):
                args.append(parse())
                pos += 1  # , or )
            a = args
            return {
                "add": lambda: f"({a[0]} + {a[1]})",
                "sub": lambda: f"({a[0]} - {a[1]})",
                "mul": lambda: f"({a[0]} * {a[1]})",
                "div": lambda: f"({a[0]} / {a[1]})",
                "sqrt": lambda: f"sqrt(Abs({a[0]}))",
                "log": lambda: f"log(Abs({a[0]}))",
                "sin": lambda: f"sin({a[0]})",
                "cos": lambda: f"cos({a[0]})",
                "neg": lambda: f"(-{a[0]})",
                "inv": lambda: f"(1 / {a[0]})",
                "abs": lambda: f"Abs({a[0]})",
            }[tok]()
        m = re.fullmatch(r"X(\d+)", tok)
        if m:
            return names[int(m.group(1))]
        return f"({tok})"

    return parse()


# --- main -----------------------------------------------------------------


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--only", nargs="*", help="equations, such as I_6_2a (default: all)")
    ap.add_argument("--noise", nargs="*", default=["0", "0.01"],
                    help="noise levels, or `srbench` for 0, 0.001, 0.01 and 0.1")
    ap.add_argument("--methods", nargs="*", default=["regrex", "gplearn"])
    ap.add_argument("--max-size", type=int, default=7, help="Regrex formula size")
    ap.add_argument("--generations", type=int, default=20, help="gplearn generations")
    ap.add_argument("--pysr-seconds", type=int, default=60, help="PySR time limit per equation")
    ap.add_argument("--shard", help="K/N: only every N-th equation, starting at the K-th (1-based)")
    ap.add_argument("--results", type=Path, default=RESULTS, help="folder for the CSV files")
    ap.add_argument("--subset", action="store_true", help="only the 30 equations of SUBSET")
    ap.add_argument("--set", choices=["feynman", "strogatz"], default="feynman",
                    help="feynman (119 equations) or strogatz (14 ODEs, held out: never tune on them)")
    ap.add_argument("--rescore", action="store_true",
                    help="check the formulas already in the result files again, without searching")
    ap.add_argument("--compare", type=Path,
                    help="a folder of earlier result files: list the equations gained and lost")
    args = ap.parse_args()
    noises = SRBENCH_NOISE if args.noise == ["srbench"] else [float(x) for x in args.noise]

    import sympy as sp  # noqa: F401  (fail early)

    prefix = f"{args.set}_"
    names = equation_names(prefix)
    if args.subset:
        names = [n for n in names if n.removeprefix("feynman_") in SUBSET]
    if args.only:
        wanted = {n if n.startswith(prefix) else f"{prefix}{n}" for n in args.only}
        names = [n for n in names if n in wanted]
    if args.shard:
        k, n = (int(x) for x in args.shard.split("/"))
        names = names[k - 1 :: n]
    args.results.mkdir(parents=True, exist_ok=True)
    for method in args.methods:
        for noise in noises:
            stem = method if args.set == "feynman" else f"{args.set}_{method}"
            out = args.results / f"{stem}_{noise:g}.csv"
            done = {}
            if out.exists():
                with open(out) as f:
                    done = {r["equation"]: r for r in csv.DictReader(f)}
            if args.rescore:
                if not done:
                    continue
                done = {k: rescore(r) for k, r in done.items()}
                write(out, list(done.values()))
            rows = list(done.values())
            for name in names:
                if name in done or args.rescore:
                    continue
                header, data = load(name)
                truth = to_sympy(true_formula(name), header[:-1])
                train, test = split(data, noise)
                start = time.perf_counter()
                try:
                    if method == "regrex":
                        text = run_regrex(header, train, args.max_size)
                    elif method == "pysr":
                        text = run_pysr(header, train, args.pysr_seconds)
                    else:
                        text = run_gplearn(header, train, args.generations)
                    error = ""
                except Exception as e:  # noqa: BLE001
                    text, error = None, f"{type(e).__name__}: {e}"[:200]
                seconds = time.perf_counter() - start
                found = None
                if text:
                    try:
                        found = to_sympy(text, header[:-1])
                    except Exception as e:  # noqa: BLE001
                        error = f"parse: {e}"[:200]
                recovered = same_up_to_constant(found, truth)
                score = r2(evaluate(found, header[:-1], test), [r[-1] for r in test]) if found is not None else float("-inf")
                row = {
                    "equation": name,
                    "truth": str(truth),
                    "found": text or "",
                    "recovered": int(recovered),
                    "accurate": int(score >= 0.999),
                    "r2_test": f"{score:.6g}",
                    "seconds": f"{seconds:.2f}",
                    "error": error,
                }
                rows.append(row)
                print(f"{method} noise={noise:g} {name}: {'✓' if recovered else ('~' if score >= 0.999 else '✗')} {text}  ({seconds:.1f} s)", flush=True)
                write(out, rows)
            if args.only or args.subset or args.shard:
                rows = [r for r in rows if r["equation"] in names]
            n = len(rows)
            rec = sum(int(r["recovered"]) for r in rows)
            acc = sum(int(r["accurate"]) for r in rows)
            secs = sorted(float(r["seconds"]) for r in rows)
            med = secs[len(secs) // 2] if secs else 0
            print(f"== {method}, noise {noise:g}: recovered {rec}/{n} ({100 * rec / max(n, 1):.0f} %), "
                  f"accurate {acc}/{n}, median {med:.1f} s per equation", flush=True)
            if args.compare:
                compare(rows, args.compare / out.name)


def write(path: Path, rows: list[dict]) -> None:
    if not rows:
        return
    with open(path, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0]))
        w.writeheader()
        w.writerows(sorted(rows, key=lambda r: r["equation"]))


def rescore(row: dict) -> dict:
    """`row` of a result file with `recovered` checked again."""
    header, _ = load(row["equation"])
    truth = to_sympy(true_formula(row["equation"]), header[:-1])
    found = None
    if row["found"]:
        try:
            found = to_sympy(row["found"], header[:-1])
        except Exception:  # noqa: BLE001
            pass
    return {**row, "truth": str(truth), "recovered": int(same_up_to_constant(found, truth))}


def compare(rows: list[dict], old_path: Path) -> None:
    """Prints the equations recovered now but not in `old_path`, and back."""
    if not old_path.exists():
        print(f"   no {old_path} to compare with")
        return
    with open(old_path) as f:
        old = {r["equation"]: int(r["recovered"]) for r in csv.DictReader(f)}
    now = {r["equation"]: int(r["recovered"]) for r in rows}
    gained = sorted(e for e in now if now[e] and not old.get(e, 0))
    lost = sorted(e for e in now if not now[e] and old.get(e, 0))
    print(f"   vs {old_path}: +{len(gained)} -{len(lost)}")
    for e in gained:
        print(f"   + {e}")
    for e in lost:
        print(f"   - {e}")


if __name__ == "__main__":
    main()
