# Benchmarks

## Dataset scan

[`benchmarks/`](../benchmarks/README.md) holds real and planted files with the relations `regrex scan` must find in each one and the datasets where it must find nothing. CI runs it on every push and fails when a found formula is lost or a false positive appears:

```sh
cargo run --release -p regrex-cli --example bench
```

## Feynman equations

[`crates/regrex-core/examples/feynman.rs`](../crates/regrex-core/examples/feynman.rs) runs Regrex on 24 equations from the Feynman Lectures on Physics, the same family of problems as the [AI Feynman](https://space.mit.edu/home/tegmark/aifeynman.html) database used by [SRBench](https://github.com/cavalab/srbench). Each equation gets 100 rows sampled from fixed ranges with a fixed seed, so the results are reproducible:

```sh
cargo run --release -p regrex-core --example feynman          # no noise
cargo run --release -p regrex-core --example feynman -- 0.01  # 1% noise
```

An equation counts as **recovered** when one of the returned formulas matches the true one on 200 new points sampled from ranges twice as wide. Formulas that only fit the training rows, or that only approximate the truth, do not count. The noise is Gaussian, with a standard deviation equal to a fraction of the target's root mean square, as in SRBench.

This is a curated subset with up to 5 inputs, not the full 100-equation database, and the numbers are not comparable to published SRBench results. They are here to track Regrex's own progress and to catch regressions.

Results on 4 cores of an Intel Xeon at 2.1 GHz, Rust 1.97, default settings with `max_params: 2` and the size limit shown in the source:

| | Recovered | Total time |
| --- | ---: | ---: |
| No noise | 22 of 24 (92%) | 204.1 s |
| 1% noise | 20 of 24 (83%) | 497.5 s |

### Without noise

| Equation | True formula | Best formula found | Recovered | Time |
| --- | --- | --- | :---: | ---: |
| I.6.2a | `exp(-theta^2 / 2) / sqrt(2 * pi)` | `1 / sqrt(2 * π) * exp(-0.5 * theta^2)` | ✓ | 2.31 s |
| I.12.1 | `mu * N` | `mu * N` | ✓ | 0.00 s |
| I.12.5 | `q2 * Ef` | `q2 * Ef` | ✓ | 0.00 s |
| I.14.3 | `m * g * z` | `m * g * z` | ✓ | 0.08 s |
| I.14.4 | `k * x^2 / 2` | `0.5 * k * x^2` | ✓ | 0.57 s |
| I.25.13 | `q / C` | `q / C` | ✓ | 0.00 s |
| I.29.4 | `omega / c` | `omega / c` | ✓ | 0.00 s |
| I.39.1 | `3 / 2 * p * V` | `1.5 * p * V` | ✓ | 0.06 s |
| I.39.22 | `n * kb * T / V` | `n * kb * T / V` | ✓ | 6.71 s |
| I.47.23 | `sqrt(gamma * p / rho)` | `sqrt(gamma * p / rho)` | ✓ | 7.36 s |
| I.12.4 | `q1 / (4 * pi * epsilon * r^2)` | `1 / (4 * π) * q1 / (epsilon * r^2)` | ✓ | 8.10 s |
| I.34.27 | `h / (2 * pi) * omega` | `1 / (2 * π) * h * omega` | ✓ | 0.05 s |
| I.43.31 | `mob * kb * T` | `mob * kb * T` | ✓ | 0.08 s |
| II.3.24 | `Pwr / (4 * pi * r^2)` | `1 / (4 * π) * Pwr / r^2` | ✓ | 0.53 s |
| II.8.31 | `epsilon * Ef^2 / 2` | `0.5 * epsilon * Ef^2` | ✓ | 0.52 s |
| II.27.18 | `epsilon * Ef^2` | `epsilon * Ef^2` | ✓ | 0.01 s |
| II.38.14 | `Y / (2 * (1 + sigma))` | `0.5 * Y / (sigma + 1)` | ✓ | 6.16 s |
| III.12.43 | `n * h / (2 * pi)` | `1 / (2 * π) * n * h` | ✓ | 0.07 s |
| I.18.12 | `r * F * sin(theta)` | `r * F * sin(theta)` | ✓ | 7.83 s |
| I.26.2 | `sqrt(L / g) * 2 * pi` | `2 * π * sqrt(L / g)` | ✓ | 5.86 s |
| II.11.28 | `1 + n * alpha / (1 - n * alpha / 3)` | `1 - 3 * n / (n - 3 / alpha)` | ✓ | 8.37 s |
| I.13.4 | `m / 2 * (v^2 + u^2 + w^2)` | `0.5 * m * (v^2 + u^2 + w^2)` | ✓ | 6.91 s |
| I.50.26 | `x1 * (cos(omega * t) + alpha * cos(omega * t)^2)` | `4 * (cos(omega * t) + 0.25)^2 - 0.25` | ✗ | 6.67 s |
| I.41.16 | `h / (2 * pi) * omega^3 / (pi^2 * c^2 * (exp(h / (2 * pi) * omega / (kb * T)) - 1))` | `0.22 * ((omega + T) / c)^2` | ✗ | 135.81 s |

### What is missing

- **Nested formulas** (Planck's law) are beyond the size that bottom-up enumeration reaches, and they do not split into a sum or a product of parts over separate inputs either. Trying to split them takes most of the time without noise (136 s).
- **Noise** hides the rational function `1 + n α / (1 - n α / 3)` at 1%, and the sum of squares in I.13.4. With noise no formula is exact, so the split into smaller searches is tried on every equation, which is why the run takes four times as long as before it existed.

Products of powers with any number of inputs, such as `n * kb * T / V`, are found directly by a weighted least-squares fit in log space before the enumeration starts, which also makes the rest of the search faster when the result is exact.

## SRBench Feynman (119 equations)

[`benchmarks/srbench/run.py`](../benchmarks/srbench/run.py) runs Regrex on all 119 Feynman equations of [SRBench](https://github.com/cavalab/srbench), taken from [PMLB](https://github.com/EpistasisLab/pmlb), next to [PySR](https://github.com/MilesCranmer/PySR) and [gplearn](https://github.com/trevorstephens/gplearn) with the same rows: 1000 rows to search on and 1000 others to check, picked with a fixed seed. Regrex runs `regrex scan --columns target --max-size 7` and falls back to `regrex fit`; PySR 2.7.3 runs with `+ - * /`, `sqrt log exp sin cos`, formulas up to size 30 and a limit of 60 s per equation, and the formula it picks as best is the one checked; gplearn runs with a population of 1000 for 20 generations. An equation is **recovered** when sympy shows the formula found is the true one up to a constant factor or offset (SRBench's "symbolic solution"), and **accurate** when R² against the noiseless target on the check rows is at least 0.999. Results per equation are in [`benchmarks/srbench/results`](../benchmarks/srbench/results).

| Method | Noise | Recovered | Accurate (R² ≥ 0.999) | Median time per equation |
|---|---|---|---|---|
| Regrex | 0 | **76 / 119 (64%)** | 84 / 119 | 36 s |
| Regrex | 1% | **57 / 119 (48%)** | 73 / 119 | 63 s |
| Regrex (before the noise estimate, 2026-12-07) | 1% | 49 / 119 (41%) | 61 / 119 | 159 s |
| Regrex (before splitting, 2026-11-30) | 0 | 47 / 119 (39%) | 52 / 119 | 46 s |
| Regrex (before splitting, 2026-11-30) | 1% | 35 / 119 (29%) | 42 / 119 | 49 s |
| PySR | 0 | 68 / 119 (57%) | **98 / 119** | 60 s |
| PySR | 1% | 49 / 119 (41%) | 94 / 119 | 60 s |
| gplearn | 0 | 13 / 119 (11%) | 19 / 119 | 6 s |

Measured on 2026-12-07 (Regrex, on GitHub's 4-core runners with the SRBench workflow, `.github/workflows/srbench.yml`), on 2026-11-30 (gplearn) on a 4-core cloud machine, and on 2026-12-01 (PySR, 8 threads) on a laptop with an AMD Ryzen 5 3500U. Without noise, 61 equations are recovered by both Regrex and PySR, 15 by Regrex only and 7 by PySR only (in the saved results, where Regrex has 76). The counts without noise were checked again on 2026-12-08 after the symbolic check stopped missing equal formulas written differently (`-log(V1 / V2)` for `log(V2 / V1)`, `d^1.5 / (sqrt(G) * sqrt(m1 + m2))` for `d^(3/2) / sqrt(G * (m1 + m2))`): 2 more for Regrex and 2 more for PySR (`python benchmarks/srbench/run.py --rescore`), none fewer. PySR finds more formulas that fit well but are not the true one; with more time than 60 s it would likely recover more, and the [SRBench paper](https://arxiv.org/abs/2107.14351) gives it and other methods a much larger budget, so compare with care. Regrex was also improved while looking at these equations, so a set it has not seen, such as SRBench's Strogatz equations, would be a fairer test.

Recovery falls with the number of variables:

| Variables | 1–2 | 3 | 4 | 5 | 6 or more |
|---|---|---|---|---|---|
| Recovered (no noise) | 14 / 16 | 24 / 37 | 20 / 32 | 10 / 20 | 6 / 14 |
| Before splitting | 14 / 16 | 17 / 37 | 11 / 32 | 4 / 20 | 1 / 14 |

Long formulas are split into smaller searches, as AI Feynman does ([#141](https://github.com/dabupr/regrex/issues/141)). When no formula of size 7 fits and there are at least 100 rows, Regrex fits a smooth model of the target (kernel ridge regression, also in log space when the target keeps one sign) and asks it questions the rows cannot answer: does the target depend on `x` and `y` only through `x - y`, `x + y`, `x * y` or `x / y`? Is it `g(some inputs) + h(the rest)`, or `g * h`? A split found this way turns one large search into two small ones, each solved the same way, and the target squared or inverted is tried too. The joined formula is refitted on the rows and only kept if it is exact, so the smooth model never decides the answer. That is how `m / 2 * (v^2 + u^2 + w^2)`, `m1 * m2 * G / ((x1 - x2)^2 + (y1 - y2)^2 + (z1 - z2)^2)` and `m_0 / sqrt(1 - v^2 / c^2)` are now found.

With noise no formula fits exactly, so Regrex estimates how much noise the target carries ([#152](https://github.com/dabupr/regrex/issues/152)): the smooth model is cross-validated on all the rows and on half of them, and the part of the error that does not shrink with more rows is the noise. A formula whose error is within that noise counts as exact, the simplest such formula wins, and the split into smaller searches stops as soon as one is found. Ranking by relative error is only used when the errors grow with the size of the target ([#153](https://github.com/dabupr/regrex/issues/153)). At 1% noise this recovers 8 more equations, such as `0.5 * k_spring * x^2` and `mom * sqrt(Bx^2 + By^2 + Bz^2)`, in less time, and changes nothing without noise.

Of the 45 misses, 12 are still accurate (R² ≥ 0.999) with a formula that is not the true one, such as `m_0 * v / cos(v / c)` for `m_0 * v / sqrt(1 - v^2 / c^2)`. The rest are nested formulas such as Planck's law, with a sum inside an exponential, and products of three or more factors that are themselves sums.

### Held-out: SRBench Strogatz (14 equations)

Regrex was improved while looking at the Feynman equations, so they flatter it. The 14 Strogatz equations of SRBench (two-state ODEs such as `20 - x - x * y / (1 + 0.5 * x^2)`, 400 rows each, split 75/25) are kept as a held-out set: the engine is never tuned on them, they are only measured. `python benchmarks/srbench/run.py --set strogatz --methods regrex`.

| Method | Noise | Recovered | Accurate (R² ≥ 0.999) | Median time per equation |
|---|---|---|---|---|
| Regrex (2026-12-18) | 0 | 8 / 14 (57%) | 9 / 14 | 15 s |
| Regrex (2026-12-18) | 1% | 4 / 14 (29%) | 6 / 14 | 21 s |
| Regrex (2026-12-09) | 0 | 7 / 14 | | |
| Regrex (2026-12-09) | 1% | 4 / 14 | | |
| PySR, 60 s (2026-12-09) | 0 | **10 / 14** | | 60 s |
| PySR, 60 s (2026-12-09) | 1% | 3 / 14 | | 60 s |
| PySR, 6 min (2026-12-09) | 0 | **12 / 14** | | 360 s |
| PySR, 6 min (2026-12-09) | 1% | 3 / 14 | | 360 s |

PySR recovers more of them without noise, and fits more of the rest closely (its accurate counts of 2026-12-09 were not kept). Regrex misses the predator-prey and shear flow equations, which nest a sum inside a product or combine trigonometric functions of two inputs (`x * (4 - x - y / (1 + x))`, `cos(x) * cot(y)`), and van der Pol's `10 * y - 10 * x^3 / 3 + 10 * x / 3`, whose `x^3` is beyond the powers its sums of terms use. With 1% noise both recover few. Results per equation are in `benchmarks/srbench/results/strogatz_regrex_*.csv`.

## AI agents with and without Regrex

[`benchmarks/agents`](../benchmarks/agents) asks a model the same question on eight files (invoices, a tax change, diamonds, three Feynman equations, tips and mpg): which columns are computed, with what formula, and which rows are wrong. It answers once with Python only and once with the Regrex MCP server, and each answer is scored against the planted relations and wrong cells. It needs an API key, so it is run by hand; results will be listed here with the model and the date.

## How to compare with other tools

The example writes a Markdown table, so it is easy to rerun after a change. To compare with tools such as [PySR](https://github.com/MilesCranmer/PySR) or [gplearn](https://github.com/trevorstephens/gplearn), use the same rows (the generator is a SplitMix64 seeded per equation) and the same recovery test. Contributions of such comparisons are welcome; please include the versions and settings used.
