# regrex-wasm

The [Regrex](https://github.com/dabupr/regrex) engine for JavaScript and TypeScript, compiled to WebAssembly: find the columns of a table that are computed from others (`vat = 0.21 * net`), the rows that break those formulas, and what went wrong in them. It is the engine of the [web app](https://dabupr.github.io/regrex/), and runs in browsers, workers, Node, Deno and Bun with no other dependency. Types are included.

```sh
npm install regrex-wasm
```

## Use

Every method takes and returns JSON text, the same JSON as `regrex scan --json` ([format](https://github.com/dabupr/regrex/blob/main/docs/json-output.md)).

```js
import init, { Dataset } from "regrex-wasm";

await init(); // in Node: await init({ module_or_path: readFileSync(wasmPath) })

const bytes = new Uint8Array(await (await fetch("invoices.csv")).arrayBuffer());
const data = new Dataset("invoices.csv", bytes);

const info = JSON.parse(data.info());               // columns, roles, preview rows
for (const { name } of info.columns) {
  const found = JSON.parse(data.explain(name, "{}")); // a formula for this column, or null
  if (found) console.log(found.column, "=", found.formula, found.exception_rows);
}
data.free();
```

In Node, give `init` the bytes of `regrex_wasm_bg.wasm`:

```js
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import init, { Dataset } from "regrex-wasm";

const wasm = createRequire(import.meta.url).resolve("regrex-wasm/regrex_wasm_bg.wasm");
await init({ module_or_path: readFileSync(wasm) });
```

## API

`new Dataset(fileName, bytes, sheet?, withName?, withBytes?)` reads a CSV, Excel or LibreOffice spreadsheet, JSON, Parquet, Arrow or SQLite file from its bytes (the extension of `fileName` tells which), optionally matched row by row with a second file.

| Method | Returns |
|---|---|
| `info()` | Column names, roles, preview rows and sheets. |
| `explain(column, options)` | A formula for `column` from the other columns (a derived column of the scan report), or `null`. |
| `explain_detailed(column, options, onProgress)` | The same with progress events and the near misses. |
| `fit(target, options)` | Candidate formulas for `target`, as in `regrex fit --json`. |
| `formula(column, text)` | Checks a formula of yours, such as `rate * net`; other names are constants to fit. |
| `review(options)` | The derived columns found so far, with their exceptions diagnosed. |
| `check_report(reportJson, reportName)` | Checks the formulas of a saved report on this file, as `regrex check`. |
| `rows(rowsJson)` | Some rows (numbered from 1) as text. |
| `free()` | Frees the memory of the dataset. |

`library()` returns the built-in library of known formulas.

A scan of a large file takes seconds to minutes: call the engine from a Web Worker (or a `worker_threads` worker in Node) to keep the page responsive, and spread columns over several workers to use more cores, as the web app does.

## License

MIT
