# Using Regrex from AI assistants (MCP)

`regrex mcp` runs a [Model Context Protocol](https://modelcontextprotocol.io) server on stdin and stdout. Assistants that support MCP, such as Claude Desktop, Claude Code, Cursor or VS Code, can then scan your files and fit formulas themselves, instead of guessing.

The server only reads the files it is asked about, inside the folders you allow, keeps no state and never uses the network. See [What the server can read](#what-the-server-can-read).

## Setup

Install the command-line tool first:

```sh
cargo install regrex-cli
```

**Claude Code**

```sh
claude mcp add regrex -- regrex mcp
```

**Claude Desktop, Cursor and other clients** that use a JSON configuration file (`claude_desktop_config.json`, `.cursor/mcp.json`, …):

```json
{
  "mcpServers": {
    "regrex": { "command": "regrex", "args": ["mcp"] }
  }
}
```

**VS Code** (`.vscode/mcp.json`):

```json
{
  "servers": {
    "regrex": { "type": "stdio", "command": "regrex", "args": ["mcp"] }
  }
}
```

Use the full path to `regrex` (for example `~/.cargo/bin/regrex`) if the client does not find it.

By default the server reads files only in the folder it is started in, which depends on the client. Name the folders with your data with `--allow`:

```sh
claude mcp add regrex -- regrex mcp --allow ~/data --allow ~/exports
```

```json
{ "command": "regrex", "args": ["mcp", "--allow", "/home/me/data"] }
```

## What the server can read

- **Only files inside the allowed folders.** `--allow <folder>` can be repeated; without it, the folder the server is started in is allowed. `--allow /` allows every file. A path may be written as assistants often do (`~/data/sales.csv`, a `file://` URI as MCP roots give, spaces around it); it is resolved before it is compared, so `..` and symbolic links cannot lead out of an allowed folder, and a file outside is refused with the same message whether it exists or not. This applies to `path`, `with` and `report_path`.
- **Only files up to `--max-file-size`** (default `2GB`; written as `500MB`, `2GB`, `64k` or a number of bytes). A larger file is refused with a message saying so, before it is opened.
- **Nothing else.** The server is read-only: it writes no files, uses no network and runs no code. Formulas given to it (`check_formula`, `check_units`, `fit_formula` shapes) are parsed by Regrex's own parser of `+ - * / ^` and a few functions, and never run as code.

Reports contain column names, text values and the relations found, which the assistant then sees. Allow only the folders you mean to share with it.

## Tools

| Tool | What it does | Required arguments |
| --- | --- | --- |
| `describe_table` | Tells what a file holds without searching: every column with its values and range, how the table is laid out (groups, the order of the rows, the role of each column) and the relations between text columns. About as fast as reading the file. | `path` |
| `scan_dataset` | Finds the columns of a file computed from other columns, with the rows that break each formula. `quick: true` searches a sample of rows first and confirms on all rows (several times faster on large files); `depth` (`fast`, `normal` or `deep`) sets how far it looks: `fast` answers in seconds, `deep` searches again with longer formulas what normal leaves unexplained; `format: "agent"` returns the compact report for judging the results; `tolerance` (such as `0.05`) lets rows of measured data match within that share of their value; `max_formulas` (1 to 5, default 2, deep 3) is how many formulas a column may follow for different kinds of rows (three VAT rates need 3); `time_limit_s` stops it after that many seconds with what it found, and then searches progressively by default (`progressive`: every column fast first, then deeper, so every column has its best formula so far; `partial.depth_reached` says which stage ended) (see [long scans](#long-scans-progress-cancelling-and-a-time-limit)). | `path` |
| `fit_formula` | Finds candidate formulas for one column of a file. On many rows and inputs a fit can take minutes: `time_limit_s` returns the best formulas found by then, with `partial` (reason `time_limit`), and `inputs` narrows the search. | `path`, `target` |
| `fit_values` | Finds candidate formulas for values given directly. `target` is a list, or `{"name": [...]}` to name it. | `inputs`, `target` |
| `check_formula` | Checks a formula you suspect against a column and lists the rows that do not follow it. Names that are not columns are constants to fit, given in `constants`; `warnings` lists names read as a column written in another case and constants that look like a misspelled column. A rule as `scan_dataset` gives it for a flag or a category (`late = yes when delivered > due, else no`, or written as `IF(…)`, `np.where(…)` or Python's `a if cond else b`) is checked too, with `matched_rows`, `checked_rows`, `wrong_rows` and, for the first rows that break it, `wrong` (`row`, `actual`, `expected`, and the `values` the rule reads). `export` (`sql`, `python`, `excel`) also writes the formula or rule as code, as `scan_dataset` does. A formula lists the first 100 rows that break it (`exception_rows_shown` says so when there are more), and `off_by` gives the few fixed amounts most of them miss it by, when they do. | `path`, `formula` (as `vat = rate * net`, or with `target`; `column` is read as `target` too) |
| `check_report` | Checks every formula of a saved scan (the result of `scan_dataset`, as `report`, or a saved file, as `report` or `report_path`) on a new file, without searching: whether each still holds, and the rows that break it. The saved rules for flags and categories are checked too. | `path`, and `report` or `report_path` |
| `fill_table` | Fills the empty cells of computed columns from their formula, written the way the column writes its values, and finds the cells that break it, as `regrex fill`. Flags and categories set by a rule that holds on every row (`grade = A when total >= 90; …`) are filled from it too, and a text column set by another (`region = set by country`) from the rows with the same value. Writes no file: it returns what was done per formula and the changed cells (`row`, `column`, `status`, `before`, `after`) for the assistant to apply. Takes `overwrite`, `min_confidence`, `max_changes`, and `report` or `report_path` to use saved formulas instead of scanning, or `formulas` to fill from those you give (`["vat = 0.21 * net", "late = yes when delivered > due, else no"]`). | `path` |
| `check_units` | Computes the units of a formula and checks them against an expected unit; with the right dimension but units of another size (km, km/h and min), says what to multiply by (`scale`, `message`). | `formula`, `units` (an object, or text such as `"m: kg, v: m/s"`) |

The tools that read a file also take `sheet` (a sheet or a database table), `ignore` (columns to leave out) and `with`, a second file whose rows are matched with those of the first on the columns both have, such as a line, a track and a chainage, so relations between the two files are found.

## Long scans: progress, cancelling and a time limit

A scan of a large or wide file can take minutes. The server keeps reading requests while a tool runs, so:

- **Progress.** When a `tools/call` request has `_meta.progressToken`, `scan_dataset` sends a `notifications/progress` each time a column is done (`progress` columns out of `total`, with a `message` such as `"vat: formula found"`). A quick scan sends one per formula confirmed, without a total.
- **Cancelling.** `notifications/cancelled` with the request's id stops the scan within about a second, and it answers with what it found so far.
- **Time limit.** `time_limit_s` on `scan_dataset` stops it after that many seconds, the same way.

A stopped scan says so in `partial`: `reason` (`cancelled` or `time_limit`) and `not_searched`, the columns whose search was cut short or never started. A formula reported for one of them holds on its rows but may not be the simplest. Tool calls run one at a time; `ping` is answered while one runs.

Every tool returns the JSON described in [json-output.md](json-output.md), both as text and as `structuredContent`. Invalid arguments, such as a missing file, an unknown column or an argument the tool does not take (`colums`: did you mean `columns`?), come back as a tool result with `isError: true` so the assistant can correct its call. Arguments written loosely are read as meant: a `report` given as a string of JSON, one name where a list is expected, a number written as text.

## Example prompts

- "Which columns of `sales.xlsx` are calculated from other columns? Are there rows that don't follow the rule?"
- "I measured these fall times and distances: … Find the formula."
- "Is `0.5 * m * v^2` an energy if `m` is in kg and `v` in m/s?"
- "What is in `track.parquet`? Then find the formulas, quickly."
- "How do the columns of `design.csv` relate to the measurements in `survey.csv`?"

## Testing the server by hand

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"sh","version":"0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"scan_dataset","arguments":{"path":"examples/data/invoices.csv","ignore":["invoice"]}}}' \
  | regrex mcp
```

Or use the [MCP Inspector](https://github.com/modelcontextprotocol/inspector): `npx @modelcontextprotocol/inspector regrex mcp`.
