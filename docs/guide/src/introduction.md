# Introduction

Regrex finds the formulas behind your data. Give it a table, and it tells you which columns are computed from others (`vat = 0.21 * net`), which rows break those formulas, and often what went wrong in them (`used 0.1 instead of 0.21`).

It is not a black-box model: every result is a formula you can read, checked row by row, with the rows where it does not hold.

This guide walks through real cases with the example files of the repository. Every command and its output in it are run by the test suite, so what you read here is what Regrex prints today.

- [Getting started](getting-started.md): the browser, the command line and Python.
- [Find the formulas in a spreadsheet](spreadsheet.md): invoices with a wrong VAT and a wrong total.
- [Recover a physics law](physics.md): Coulomb's law from 1,000 measurements.
- [Check formulas on new data](check.md): next month's export, where the VAT rate changed.
- [Use it from an AI assistant](assistants.md): Claude, Cursor or VS Code calling Regrex.
- [Reading the results](reading-results.md): exceptions, diagnoses, badges and confidence.

The reference for the JSON output is [docs/json-output.md](https://github.com/dabupr/regrex/blob/main/docs/json-output.md).
