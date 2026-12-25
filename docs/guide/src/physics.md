# Recover a physics law

[`benchmarks/data/feynman_I_12_4.csv`](https://github.com/dabupr/regrex/blob/main/benchmarks/data/feynman_I_12_4.csv) holds 1,000 rows of three inputs, a charge `q1`, a permittivity `epsilon` and a distance `r`, and a `target` computed from them, as in the [SRBench](https://github.com/cavalab/srbench) benchmark of symbolic regression.

```console
$ regrex scan benchmarks/data/feynman_I_12_4.csv --columns target
benchmarks/data/feynman_I_12_4.csv: 1000 rows, 4 numeric columns

  target = 1 / (4 * π) * q1 / (epsilon * r^2)   1000/1000 rows
```

That is Coulomb's law for the electric field of a point charge, with its constant `1 / (4π)` recognised.

`--columns` limits the search to the columns you name; without it every column is tried as a result of the others.

## Several candidates

`regrex fit` lists the best formulas for one column, ranked by how well they fit and how simple they are, so you can see what came close:

```sh
regrex fit benchmarks/data/feynman_I_12_4.csv --target target --results 3
```

```text
target from q1, epsilon, r (1000 rows)

  target spans several orders of magnitude: ranked by the rows within 1 %, not by R²

  complexity          R²  within 1%  formula
          10    0.999958       100%  target = 0.08 * q1 / (epsilon * r^2)
          12    1.000000       100%  target = 1 / (4 * π) * q1 / (epsilon * r^2)  (exact)
          11    0.971969         3%  target = 0.175 * q1 / (epsilon * exp(r))
```

When no formula fits within the noise, `regrex fit` also looks around the best ones it found: it changes one operator, wraps a part in a function, multiplies, divides, adds or subtracts another column, or adds a constant, and keeps what fits better. That reaches formulas a step or two longer than the search builds on its own, such as `omega * sqrt(1 - v^2 / c^2) / (1 + v * cos(theta) / c)`. `regrex scan` doesn't do this, so it doesn't add formulas that only fit by being long.

## Measured data

Real measurements are never exact. `--tolerance 0.01` lets a row match when the formula is within 1% of its value, for sensors, catalogues and lab data. How Regrex does on the 119 equations of SRBench, with and without noise, and next to PySR and gplearn, is in [docs/BENCHMARKS.md](https://github.com/dabupr/regrex/blob/main/docs/BENCHMARKS.md).
