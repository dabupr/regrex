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

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
