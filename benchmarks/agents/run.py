#!/usr/bin/env python3
"""An LLM with and without Regrex on the same questions (#135).

For each file of `cases.toml` a model is asked: which columns are computed
from other columns, with what formula, and which rows break them? It
answers twice:

- alone: it can run Python (pandas, NumPy) on the file;
- with Regrex: the same, plus the tools of the Regrex MCP server
  (`regrex mcp`), called over stdio exactly as an assistant would.

Each answer is scored against the file: a formula counts for a relation of
`cases.toml` when it holds on at least 90% of the rows (within the
column's rounding) and every column it uses belongs to that relation; any
other formula is a false positive. Wrong rows are compared with the cells
planted wrong. Tool calls, tokens and time are recorded, and every
transcript is kept.

    pip install anthropic pandas numpy
    export ANTHROPIC_API_KEY=...
    cargo build --release -p regrex-cli
    python3 benchmarks/agents/run.py --model claude-sonnet-5-5

Without an API key, `--oracle` answers each question with Regrex's own scan
instead of a model: a quick check that the MCP client and the scoring work.
Results go to `benchmarks/agents/results/<date>-<model>/`: `results.md`
(the table), `results.json` and one transcript per run.
"""

from __future__ import annotations

import argparse
import datetime
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent

MAX_TURNS = 30
MAX_TOKENS = 8000
PYTHON_TIMEOUT_S = 120
TOOL_OUTPUT_CHARS = 20_000
MIN_MATCH = 0.9

SYSTEM = """You are a careful data analyst. You are given one CSV file.
Find which columns are computed from other columns of the same row, with \
their exact formula, and the rows whose values break those formulas (typing \
mistakes, wrong cells). Only report formulas you have checked on the data: a \
formula that only approximates a column is not one. A table may have no \
computed column at all; then say so with an empty list.

Write formulas with column names, + - * / ^, parentheses, numbers, pi, \
sqrt exp log sin cos abs, floor, round(x, digits), x mod y, and \
where(condition, a, b) when the formula changes with a condition (such as \
where(year >= 2023, 0.1 * net, 0.21 * net)). When a formula holds only up to \
a small margin because its inputs are rounded, add the margin: \
`200 * z / (x + y), within 0.05`.

When you are done, call submit_answer once."""

QUESTION = """File: {path}
{ignore}Which columns are computed from other columns, with what formula, and \
which rows (numbered from 1 after the header) break those formulas?"""

SUBMIT = {
    "name": "submit_answer",
    "description": "Gives the final answer. Call it once, at the end.",
    "input_schema": {
        "type": "object",
        "properties": {
            "formulas": {
                "type": "array",
                "description": "One entry per computed column. Empty when no column is computed from others.",
                "items": {
                    "type": "object",
                    "properties": {
                        "column": {"type": "string"},
                        "formula": {"type": "string", "description": "The right-hand side, with column names."},
                    },
                    "required": ["column", "formula"],
                },
            },
            "wrong_rows": {
                "type": "array",
                "description": "Rows (from 1 after the header) whose values break a formula, with the column that looks wrong.",
                "items": {
                    "type": "object",
                    "properties": {"row": {"type": "integer"}, "column": {"type": "string"}},
                    "required": ["row"],
                },
            },
        },
        "required": ["formulas", "wrong_rows"],
    },
}

PYTHON_TOOL = {
    "name": "python",
    "description": (
        "Runs a Python 3 script and returns what it prints (stdout and stderr). pandas and NumPy are "
        "installed. The CSV file is at the path given in the question. Each call is a fresh process."
    ),
    "input_schema": {
        "type": "object",
        "properties": {"code": {"type": "string"}},
        "required": ["code"],
    },
}


# --- The Regrex MCP server, over stdio ---------------------------------------------------------


class Mcp:
    """A minimal MCP client: starts `regrex mcp` and calls its tools."""

    def __init__(self, binary: str, allow: Path):
        self.proc = subprocess.Popen(
            [binary, "mcp", "--allow", str(allow)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self.next_id = 0
        self.request("initialize", {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "regrex-agent-benchmark", "version": "1"},
        })
        self.notify("notifications/initialized")
        self.tools = self.request("tools/list", {})["tools"]

    def notify(self, method: str, params: dict | None = None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def request(self, method: str, params: dict) -> dict:
        self.next_id += 1
        rid = self.next_id
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}) + "\n")
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                raise RuntimeError("the Regrex MCP server stopped")
            msg = json.loads(line)
            if msg.get("id") != rid:
                continue  # progress notifications
            if "error" in msg:
                raise RuntimeError(msg["error"].get("message", str(msg["error"])))
            return msg["result"]

    def call(self, name: str, arguments: dict) -> str:
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        return "\n".join(c.get("text", "") for c in result.get("content", []) if c.get("type") == "text")

    def anthropic_tools(self) -> list[dict]:
        return [
            {"name": t["name"], "description": t.get("description", ""), "input_schema": t["inputSchema"]}
            for t in self.tools
        ]

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=10)


# --- Scoring -----------------------------------------------------------------------------------


def decimals(text: str) -> int:
    text = text.strip()
    if "e" in text.lower() or "." not in text:
        return 0
    return len(text.split(".", 1)[1])


def read_csv(path: Path):
    import pandas as pd

    raw = pd.read_csv(path, dtype=str, keep_default_na=False)
    numeric = {}
    places = {}
    for c in raw.columns:
        values = pd.to_numeric(raw[c].replace("", None), errors="coerce")
        if values.notna().mean() >= 0.9:
            numeric[c] = values.to_numpy(dtype=float)
            places[c] = max((decimals(v) for v in raw[c] if v), default=0)
    return raw, numeric, places


def to_python(formula: str, names: list[str]) -> tuple[str, list[str]]:
    """The formula as a NumPy expression on `cols[...]`, and the columns it uses."""
    text = formula.strip()
    text = re.sub(r"^\s*[A-Za-z_][\w ]*=(?!=)", "", text) if "=" in text and "==" not in text and "<=" not in text and ">=" not in text and "!=" not in text else text
    used = []
    # Longest names first, so `net` does not match inside `net_total`.
    out = text
    for i, name in enumerate(sorted(names, key=len, reverse=True)):
        pattern = r"(?<![\w.])" + re.escape(name) + r"(?![\w])"
        if re.search(pattern, out):
            used.append(name)
            out = re.sub(pattern, f"__c{i}__", out)
    placeholder = {f"__c{i}__": name for i, name in enumerate(sorted(names, key=len, reverse=True))}
    out = out.replace("^", "**")
    out = re.sub(r"\bmod\b", "%", out)
    out = re.sub(r"\bdiv\b", "//", out)
    for key, name in placeholder.items():
        out = out.replace(key, f"cols[{name!r}]")
    return out, used


def holds(formula: str, column: str, numeric: dict, places: dict) -> tuple[float, list[str]]:
    """Share of the rows where `formula` gives `column` within its rounding, and the columns it uses."""
    import numpy as np

    # `formula, within 0.01`: the largest error allowed besides rounding.
    within = 0.0
    m = re.search(r",\s*within\s+([0-9.eE+-]+)\s*$", formula)
    if m:
        within = abs(float(m.group(1)))
        formula = formula[: m.start()]
    formula = formula.replace("π", "pi").replace("·", "*").replace("×", "*").replace("−", "-")
    expr, used = to_python(formula, list(numeric))
    if column in used or not used:
        return 0.0, used
    env = {
        "cols": numeric, "np": np, "pi": math.pi, "e": math.e,
        "sqrt": np.sqrt, "exp": np.exp, "log": np.log, "ln": np.log, "sin": np.sin, "cos": np.cos,
        "tan": np.tan, "abs": np.abs, "floor": np.floor, "ceil": np.ceil, "where": np.where,
        "round": lambda x, d=0: np.round(np.asarray(x, dtype=float) + 1e-9 * np.sign(x), int(d)),
        "min": np.minimum, "max": np.maximum,
    }
    try:
        with np.errstate(all="ignore"):
            pred = np.asarray(eval(expr, {"__builtins__": {}}, env), dtype=float)  # noqa: S307 - model text, local run
    except Exception:
        return 0.0, used
    y = numeric[column]
    pred = np.broadcast_to(pred, y.shape)
    ok = np.isfinite(y)
    tol = np.maximum(0.5 * 10.0 ** -places.get(column, 0) + 1e-6 * np.abs(y) + 1e-12, within)
    good = ok & np.isfinite(pred) & (np.abs(pred - y) <= tol * 1.0001)
    return float(good.sum()) / max(int(ok.sum()), 1), used


@dataclass
class Score:
    relations: int = 0
    relations_found: int = 0
    false_positives: int = 0
    wrong_cells: int = 0
    wrong_found: int = 0
    wrong_reported: int = 0
    details: list = field(default_factory=list)


def score(case: dict, answer: dict | None, numeric: dict, places: dict) -> Score:
    s = Score(relations=len(case["relations"]), wrong_cells=len(case["wrong_cells"]))
    if answer is None:
        s.details.append("no answer")
        return s
    credited = set()
    for f in answer.get("formulas", []):
        column, formula = f.get("column", ""), f.get("formula", "")
        if column not in numeric:
            s.false_positives += 1
            s.details.append(f"{column} = {formula}: not a numeric column")
            continue
        share, used = holds(formula, column, numeric, places)
        group = {column, *used}
        rel = next((i for i, r in enumerate(case["relations"]) if group <= set(r)), None)
        if share < MIN_MATCH or rel is None:
            s.false_positives += 1
            why = f"holds on {share:.0%}" if share < MIN_MATCH else "not a planted relation"
            s.details.append(f"{column} = {formula}: false ({why})")
        else:
            credited.add(rel)
            s.details.append(f"{column} = {formula}: right (holds on {share:.0%})")
    s.relations_found = len(credited)
    planted = {c["row"] for c in case["wrong_cells"]}
    reported = {int(w["row"]) for w in answer.get("wrong_rows", []) if str(w.get("row", "")).lstrip("-").isdigit()}
    s.wrong_reported = len(reported)
    s.wrong_found = len(planted & reported)
    return s


# --- Running a model ---------------------------------------------------------------------------


def run_python(code: str, workdir: Path) -> str:
    try:
        out = subprocess.run(
            [sys.executable, "-c", code], cwd=workdir, capture_output=True, text=True, timeout=PYTHON_TIMEOUT_S
        )
        text = out.stdout + (("\n[stderr]\n" + out.stderr) if out.stderr else "")
    except subprocess.TimeoutExpired:
        text = f"[stopped after {PYTHON_TIMEOUT_S} s]"
    return text[:TOOL_OUTPUT_CHARS] + ("\n[output cut]" if len(text) > TOOL_OUTPUT_CHARS else "")


def ask(client, model: str, case: dict, path: Path, mcp: Mcp | None, workdir: Path) -> dict:
    tools = [PYTHON_TOOL, SUBMIT] + (mcp.anthropic_tools() if mcp else [])
    ignore = f"The column(s) {', '.join(case['ignore'])} are identifiers.\n" if case["ignore"] else ""
    messages = [{"role": "user", "content": QUESTION.format(path=path, ignore=ignore)}]
    usage = {"input_tokens": 0, "output_tokens": 0}
    calls: dict[str, int] = {}
    answer = None
    started = time.monotonic()
    for _ in range(MAX_TURNS):
        response = client.messages.create(
            model=model, max_tokens=MAX_TOKENS, system=SYSTEM, tools=tools, messages=messages
        )
        usage["input_tokens"] += response.usage.input_tokens
        usage["output_tokens"] += response.usage.output_tokens
        messages.append({"role": "assistant", "content": [b.model_dump(exclude_none=True) for b in response.content]})
        uses = [b for b in response.content if b.type == "tool_use"]
        if not uses:
            break
        results = []
        for u in uses:
            calls[u.name] = calls.get(u.name, 0) + 1
            if u.name == "submit_answer":
                answer = u.input
                text = "Answer received."
            elif u.name == "python":
                text = run_python(u.input.get("code", ""), workdir)
            elif mcp:
                try:
                    text = mcp.call(u.name, u.input)
                except Exception as e:  # the error goes back to the model, as an assistant would see it
                    text = f"Error: {e}"
                text = text[:TOOL_OUTPUT_CHARS]
            else:
                text = f"Unknown tool {u.name}"
            results.append({"type": "tool_result", "tool_use_id": u.id, "content": text})
        messages.append({"role": "user", "content": results})
        if answer is not None:
            break
    return {
        "answer": answer,
        "usage": usage,
        "tool_calls": calls,
        "seconds": round(time.monotonic() - started, 1),
        "messages": messages,
    }


def oracle(case: dict, path: Path, mcp: Mcp) -> dict:
    """Regrex's own scan as the answer: checks the MCP client and the scoring without a model."""
    started = time.monotonic()
    report = json.loads(mcp.call("scan_dataset", {"path": str(path), "ignore": case["ignore"]}))
    formulas = []
    for d in report["derived"]:
        formula = d["formula"]
        # A second formula told apart by a rule becomes a where().
        other = d.get("other")
        if other and other.get("split"):
            formula = f"where({other['split']['rule']}, {other['formula']}, {formula})"
        formulas.append({"column": d["column"], "formula": formula})
    # Rows of a second formula follow it: they are not wrong.
    wrong = []
    for d in report["derived"]:
        others = {r for o in [d.get("other")] + d.get("more_formulas", []) if o for r in o["rows"]}
        wrong += [{"row": r} for r in d.get("exception_rows", []) if r not in others]
    return {
        "answer": {"formulas": formulas, "wrong_rows": wrong},
        "usage": {"input_tokens": 0, "output_tokens": 0},
        "tool_calls": {"scan_dataset": 1},
        "seconds": round(time.monotonic() - started, 1),
        "messages": [],
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--model", default="claude-sonnet-5-5")
    ap.add_argument("--modes", default="alone,regrex", help="alone, regrex or both (default)")
    ap.add_argument("--only", help="Only the cases whose file name contains this text")
    ap.add_argument("--oracle", action="store_true", help="Answer with Regrex's scan instead of a model (no API key needed)")
    ap.add_argument("--regrex", default=str(ROOT / "target" / "release" / "regrex"), help="The regrex binary")
    ap.add_argument("--results", default=str(HERE / "results"))
    args = ap.parse_args()

    cases = tomllib.loads((HERE / "cases.toml").read_text())["case"]
    if args.only:
        cases = [c for c in cases if args.only in c["file"]]
    modes = ["regrex"] if args.oracle else [m.strip() for m in args.modes.split(",")]
    client = None
    if not args.oracle:
        import anthropic

        client = anthropic.Anthropic()
    label = "oracle" if args.oracle else args.model
    out = Path(args.results) / f"{datetime.date.today().isoformat()}-{label}"
    (out / "transcripts").mkdir(parents=True, exist_ok=True)

    rows = []
    for case in cases:
        source = (HERE / case["file"]).resolve()
        _, numeric, places = read_csv(source)
        for mode in modes:
            # Each run gets its own copy of the file, so nothing is shared between runs.
            with tempfile.TemporaryDirectory() as tmp:
                workdir = Path(tmp)
                path = workdir / source.name
                path.write_bytes(source.read_bytes())
                mcp = Mcp(args.regrex, workdir) if mode == "regrex" else None
                try:
                    run = oracle(case, path, mcp) if args.oracle else ask(client, args.model, case, path, mcp, workdir)
                finally:
                    if mcp:
                        mcp.close()
            s = score(case, run["answer"], numeric, places)
            name = f"{mode}-{source.stem}"
            (out / "transcripts" / f"{name}.json").write_text(json.dumps({**run, "score": s.__dict__}, indent=1, default=str))
            rows.append({"file": source.name, "mode": mode, **s.__dict__, **run["usage"],
                         "tool_calls": sum(run["tool_calls"].values()), "seconds": run["seconds"]})
            print(f"{source.name:28} {mode:7} relations {s.relations_found}/{s.relations}  false {s.false_positives}  "
                  f"wrong rows {s.wrong_found}/{s.wrong_cells} (reported {s.wrong_reported})  "
                  f"tools {rows[-1]['tool_calls']}  tokens {run['usage']['input_tokens'] + run['usage']['output_tokens']}  "
                  f"{run['seconds']} s", flush=True)

    (out / "results.json").write_text(json.dumps(rows, indent=1))
    lines = [
        f"# Agent benchmark: {label}, {datetime.date.today().isoformat()}",
        "",
        "| File | Mode | Relations | False formulas | Wrong rows found | Rows reported | Tool calls | Tokens (in / out) | Time |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for r in rows:
        lines.append(
            f"| {r['file']} | {r['mode']} | {r['relations_found']} / {r['relations']} | {r['false_positives']} | "
            f"{r['wrong_found']} / {r['wrong_cells']} | {r['wrong_reported']} | {r['tool_calls']} | "
            f"{r['input_tokens']:,} / {r['output_tokens']:,} | {r['seconds']} s |"
        )
    lines += ["", "| Mode | Relations | False formulas | Wrong rows found | Tokens | Time |", "| --- | ---: | ---: | ---: | ---: | ---: |"]
    for mode in modes:
        rs = [r for r in rows if r["mode"] == mode]
        lines.append(
            f"| {mode} | {sum(r['relations_found'] for r in rs)} / {sum(r['relations'] for r in rs)} | "
            f"{sum(r['false_positives'] for r in rs)} | {sum(r['wrong_found'] for r in rs)} / {sum(r['wrong_cells'] for r in rs)} | "
            f"{sum(r['input_tokens'] + r['output_tokens'] for r in rs):,} | {sum(r['seconds'] for r in rs):.0f} s |"
        )
    (out / "results.md").write_text("\n".join(lines) + "\n")
    print(f"\nResults in {out}")


if __name__ == "__main__":
    main()
