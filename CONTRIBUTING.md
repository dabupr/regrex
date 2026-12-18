# Contributing to Regrex

Thanks for your interest in Regrex! Contributions of all sizes are welcome: bug reports, ideas, docs, known formulas for the library, and code.

## Ground rules

- Be kind. This project follows the [Code of Conduct](CODE_OF_CONDUCT.md).
- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Security problems go through the private channel in [SECURITY.md](SECURITY.md), never a public issue.

## Development setup

You need a recent stable Rust toolchain (see `rust-version` in `Cargo.toml` for the minimum).

```sh
git clone https://github.com/dabupr/regrex
cd regrex
cargo test --workspace
```

### Web app

The web app lives in `web/` (Vite + TypeScript, no framework). It needs Node 22, the `wasm32-unknown-unknown` Rust target and `wasm-bindgen-cli` with the same version as the `wasm-bindgen` crate in `Cargo.lock`:

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cd web
npm ci
npm run dev        # builds the engine and starts a dev server
npm run build      # production build in web/dist
npx playwright install chromium && npm test   # end-to-end tests
```

## Adding formulas to the library

The easiest first contribution needs no Rust: add the formulas of your field to the library of known formulas. Regrex uses it to tell a person that a formula found in their data is a known one ("known formula: Kinetic energy"), and to learn which operators and constants are common in each domain.

The library is one TOML file per domain in [`crates/regrex-formulas/library/`](crates/regrex-formulas/library). Each formula is a `[[formula]]` block:

```toml
[[formula]]
id = "kinetic_energy"
name = "Kinetic energy"
expr = "0.5 * m * v^2"
output = { symbol = "E_k", name = "kinetic energy", unit = "J" }
variables = [
  { symbol = "m", name = "mass", unit = "kg", aliases = ["mass"] },
  { symbol = "v", name = "speed", unit = "m/s", aliases = ["speed", "velocity"] },
]
tags = ["mechanics", "energy"]
source = { title = "Kinetic energy (Wikipedia)", url = "https://en.wikipedia.org/wiki/Kinetic_energy" }
checks = [{ inputs = [2, 3], output = 9 }]
```

Then check it:

```sh
cargo test -p regrex-formulas --test library
```

The test lists every problem: unknown names, units that do not match on both sides, worked examples (`checks`) that give another result, duplicate ids. The [library README](crates/regrex-formulas/README.md) has the full format: functions, units, constants and what is checked.

What makes a good formula:

- **Used in practice.** A formula people compute in spreadsheets, reports or lab notebooks (a margin, a dose, a pipe flow) is worth more than a textbook curiosity.
- **With a reference.** A `source` with a title and an `https://` link: a standard, a textbook, a reputable page.
- **With units.** SI units where they apply; for empirical formulas whose coefficients carry units, declare the variables as `1` and give the expected unit in the name (`height in cm`).
- **With worked examples.** At least one `checks` entry, ideally taken from the reference.
- **With aliases.** The column names people really use (`speed`, `velocity`, `v`), so Regrex can match a file's columns.

A file of a new domain is welcome too: copy the header of an existing one and add it to the table in the library README.

Looking for a place to start? The issues labelled [`good first issue`](https://github.com/dabupr/regrex/labels/good%20first%20issue) each ask for about ten formulas of one field (photography, agriculture, cooking, sports statistics), with candidates listed.

Not sure how to write a formula? Open an issue with the **Add a known formula** template (one formula) or **Add formulas from my field** (a list), and someone will help.

## Before opening a pull request

Run the same checks as CI:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
```

Then:

1. Add tests for new behaviour and for every bug fix.
2. Document public items (`///` doc comments). Examples in docs are tested.
3. Add a line to the `Unreleased` section of [CHANGELOG.md](CHANGELOG.md) if users will notice the change.
4. Keep pull requests focused: one topic per PR.

## Commit messages

Use short, imperative subjects (`Add constant fitting`, `Fix division by zero in eval`). We follow [Conventional Commits](https://www.conventionalcommits.org/) loosely: a prefix such as `feat:`, `fix:`, `docs:`, `test:`, `ci:` or `refactor:` is appreciated but not required.

## Project layout

- `crates/regrex-core`: the engine (expressions, search, scoring, dataset scanning).
- `crates/regrex-io`: reading CSV and spreadsheets, JSON reports.
- `crates/regrex-cli`: the `regrex` command-line tool.
- `crates/regrex-wasm`: WebAssembly bindings for the web app.
- `crates/regrex-formulas`: the library of known formulas and constants, one TOML file per domain in `library/`. Adding a formula needs no Rust: see [its README](crates/regrex-formulas/README.md).
- `crates/regrex-py`: Python bindings, published as `pyregrex`.
- `web/`: the web app.
- `docs/ROADMAP.md`: what is planned, phase by phase.

## Versioning and releases

Regrex follows [Semantic Versioning](https://semver.org/). Until 1.0, minor versions may contain breaking changes; they are always listed in the changelog. How releases are made is described in [docs/RELEASING.md](docs/RELEASING.md).

### What is stable

From 1.0.0 on, these are the public interface, and a change that breaks one of them needs a new major version:

- **The command line**: command names, option names and their meaning, exit codes, and the JSON printed with `--json` and `--agent`. The text output for people may change in any version.
- **The JSON reports** described in [docs/json-output.md](docs/json-output.md). Each kind has its own version (`schema_version`, `agent_schema_version`, `describe_schema_version`). Within a version, fields may be added but none is removed, renamed or given another meaning; a program reading the reports should ignore fields it does not know. A breaking change raises the version and is listed in the changelog.
- **The MCP tools**: their names (`scan_dataset`, `describe_table`, `fit_formula`, `fit_values`, `check_formula`, `check_report`, `check_units`), their arguments and what they return. New tools and new optional arguments may be added.
- **The Python package** (`pyregrex`): the names in `regrex.__all__`, their arguments and defaults, and the shape of what they return. New optional keyword arguments may be added.
- **The Rust crates** `regrex-core`, `regrex-io` and `regrex-formulas`: their public items. Settings and results that will grow (`ScanConfig`, `SearchConfig`, `DerivedColumn`, `Candidate`, `QuickScan`) and enums that will get more cases (`ScanEvent`, `Role`, `Error`, `UnaryOp`, `BinaryOp`) are `#[non_exhaustive]`: build a setting from its `Default` and change the fields you need, and give a `match` on such an enum a `_` arm, so that new fields and cases are not breaking changes. The engine's internal modules (sparse sums, the smooth model, constant fitting, decomposition and the like) are private; the modules still public that the other crates of this workspace use for their own needs (`regrex_core::enumerate`, `regrex_core::program`, `regrex_core::rounding`, `regrex_core::regime` and similar) may change in minor versions until they are listed as stable in their documentation.
- **What a scan finds** is not part of the interface: a later version may find more formulas, or better ones, on the same file. Formulas found by an earlier version can be checked again with `regrex check`.

### Deprecation

A name that is replaced stays for at least one minor version, marked as deprecated (`#[deprecated]` in Rust, a `DeprecationWarning` in Python, a note in `--help` and in the changelog), before it is removed in the next major version. From 1.0.0 on, CI runs [`cargo semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks) against the last release.

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
