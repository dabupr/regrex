# Agent benchmark: an LLM with and without Regrex

Regrex says it helps AI agents. This benchmark measures it ([#135](https://github.com/dabupr/regrex/issues/135)): a model gets the same question on each file of [`cases.toml`](cases.toml):

> Which columns are computed from other columns, with what formula, and which rows break those formulas?

It answers twice:

- **alone**: it can run Python (pandas, NumPy) on the file, as a coding assistant would;
- **with Regrex**: the same, plus the tools of the Regrex MCP server (`regrex mcp`), called over stdio as an assistant does.

The model ends by calling `submit_answer` with its formulas and wrong rows. Nothing runs in CI: it needs an API key and costs tokens.

## Run

```sh
pip install anthropic pandas numpy
export ANTHROPIC_API_KEY=...
cargo build --release -p regrex-cli
python3 benchmarks/agents/run.py --model claude-sonnet-5-5
```

`--only invoices` runs one file, `--modes alone` or `--modes regrex` one side. Without an API key, `--oracle` answers with Regrex's own scan instead of a model, which checks the MCP client and the scoring (9 of 9 relations, no false formula, both planted wrong rows). `python3 -m pytest benchmarks/agents/test_run.py` checks the scoring and the conversation loop with a fake model.

Results go to `benchmarks/agents/results/<date>-<model>/`: `results.md` (the table), `results.json` and one transcript per run, with every tool call and answer.

## Scoring

- **Relations**: a formula counts for a relation of `cases.toml` when it holds on at least 90% of the rows, within the column's rounding (or the margin given with `, within 0.01`), and every column it uses belongs to that relation, so `net = total - vat` and `total = net + vat` both count for the same one.
- **False formulas**: any other formula: one that does not hold, or that links columns no planted relation links. On `tips.csv` and `mpg.csv` every formula is false.
- **Wrong rows**: the planted wrong cells of `invoices.csv` (rows 17 and 42) found, and how many rows were reported in all.
- Tool calls, input and output tokens, and time.

Formulas are read with column names, `+ - * / ^`, `sqrt exp log sin cos abs floor round`, `mod`, `pi` and `where(condition, a, b)`.
