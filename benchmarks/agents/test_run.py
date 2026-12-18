"""Checks the scoring and the conversation loop of run.py without a model or an API key:
`python3 -m pytest benchmarks/agents/test_run.py`."""

from pathlib import Path
from types import SimpleNamespace

import run

INVOICES = (run.HERE / "../../examples/data/invoices.csv").resolve()
CASE = {
    "file": str(INVOICES),
    "ignore": ["invoice"],
    "relations": [["subtotal", "price", "quantity"], ["discount_pct", "subtotal", "net"], ["net", "vat", "total"]],
    "wrong_cells": [{"row": 17, "column": "total"}, {"row": 42, "column": "vat"}],
}


def test_scoring():
    _, numeric, places = run.read_csv(INVOICES)
    s = run.score(
        CASE,
        {
            "formulas": [
                {"column": "subtotal", "formula": "price * quantity"},
                {"column": "vat", "formula": "0.21*net"},
                {"column": "total", "formula": "total = net + vat"},  # the same relation again
                {"column": "net", "formula": "0.8 * total"},  # does not hold
                {"column": "price", "formula": "quantity ^ 2"},  # does not hold
            ],
            "wrong_rows": [{"row": 17, "column": "total"}, {"row": 3}],
        },
        numeric,
        places,
    )
    assert s.relations_found == 2
    assert s.false_positives == 2
    assert (s.wrong_found, s.wrong_reported) == (1, 2)
    assert run.score(CASE, None, numeric, places).relations_found == 0


def test_conditions_and_margins():
    tax = (run.HERE / "../../examples/data/tax_change.csv").resolve()
    _, numeric, places = run.read_csv(tax)
    share, _ = run.holds("where(year >= 2023, 0.1 * net, 0.21 * net)", "vat", numeric, places)
    assert share == 1.0
    share, _ = run.holds("0.21 * net", "vat", numeric, places)
    assert share < 0.9
    share, _ = run.holds("2020 + (invoice + 4) mod 5", "year", numeric, places)
    assert share == 1.0
    diamonds = (run.HERE / "../data/diamonds_2000.csv").resolve()
    _, numeric, places = run.read_csv(diamonds)
    assert run.holds("0.006 * depth * (x + y)", "z", numeric, places)[0] < 0.9
    assert run.holds("0.005 * depth * (x + y), within 0.01", "z", numeric, places)[0] >= 0.9


class FakeClient:
    """Answers like a model: runs Python once, then submits."""

    def __init__(self):
        self.turn = 0
        self.messages = SimpleNamespace(create=self.create)

    def create(self, **kw):
        self.turn += 1
        if self.turn == 1:
            block = SimpleNamespace(type="tool_use", id="t1", name="python", input={"code": "print(6 * 7)"})
        else:
            # The Python output came back as a tool result.
            assert kw["messages"][-1]["content"][0]["content"].strip() == "42"
            block = SimpleNamespace(
                type="tool_use", id="t2", name="submit_answer",
                input={"formulas": [{"column": "subtotal", "formula": "price * quantity"}], "wrong_rows": []},
            )
        block.model_dump = lambda b=block, **_: dict(vars(b))
        return SimpleNamespace(content=[block], usage=SimpleNamespace(input_tokens=10, output_tokens=5))


def test_conversation_loop(tmp_path: Path):
    out = run.ask(FakeClient(), "fake", CASE, INVOICES, None, tmp_path)
    assert out["answer"]["formulas"][0]["column"] == "subtotal"
    assert out["tool_calls"] == {"python": 1, "submit_answer": 1}
    assert out["usage"] == {"input_tokens": 20, "output_tokens": 10}
