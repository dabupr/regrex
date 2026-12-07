//! Splitting a formula too long for the search into smaller searches, in the
//! spirit of AI Feynman (Udrescu & Tegmark, 2020), without a neural network.
//!
//! When the search finds no exact formula, a smooth [`Surrogate`] of the
//! target is fitted. If it predicts held-out rows well, it is asked:
//!
//! - **Symmetries.** Does the target stay the same when `x_i` and `x_j` both
//!   grow by the same amount (it then depends on `x_i - x_j`), or one grows
//!   and the other shrinks (`x_i + x_j`), or both are scaled by the same
//!   factor (`x_i / x_j`), or one scaled up and the other down (`x_i * x_j`)?
//!   The two columns are replaced by one, computed exactly, and the smaller
//!   problem is solved.
//! - **Separability.** Is `f(a, b) = g(a) + h(b)` or `g(a) * h(b)` for a
//!   split of the inputs into groups `a` and `b`? Then `g` is searched on a
//!   slice of the surrogate (with `b` fixed) and `h` on the exact residual
//!   `y - g` or `y / g`, recursively.
//!
//! Every formula put together this way has its constants refitted on the
//! real rows; it only counts if it competes in the normal ranking. A wrong
//! guess costs time, never a wrong answer.

use crate::expr::{BinaryOp, Expr};
use crate::fit::affine_fit;
use crate::search::{refit, search, SearchConfig};
use crate::surrogate::Surrogate;

/// Rows the decomposition works on at most (the final formulas are refitted
/// on all of them by the caller).
const MAX_ROWS: usize = 500;
/// Fewer rows than this are too few to model the target.
pub(crate) const MIN_ROWS: usize = 100;
/// The surrogate must predict held-out rows at least this well (normalised
/// squared error; 2e-2 is R² = 0.98), or the target is not a smooth
/// function of these inputs and nothing is split.
const SURROGATE_GATE: f64 = 2e-2;
/// Random pairs of rows used by each test.
const PAIRS: usize = 160;
/// A symmetry is tried when changing both inputs together moves the target
/// less than this share of what changing each alone does.
const SYMMETRY_LIMIT: f64 = 0.1;
/// A split is tried when the cross test is below this (relative) value.
const SEPARABLE_LIMIT: f64 = 0.02;
/// Decompositions tried at each level, best first.
const TRIES_PER_LEVEL: usize = 2;
/// Searches in one decomposition at most, to bound the time.
const MAX_SEARCHES: usize = 40;
/// Within the decomposition, a formula this close counts as exact.
const NEAR_EXACT: f64 = 1e-9;
/// The largest size searched for a piece (of one or two inputs; of more,
/// one less). Larger pieces cost seconds each, and there are many.
const LARGEST_PIECE: usize = 7;
/// Sizes tried in turn by each search, up to the largest one.
const DEEPENING: [usize; 2] = [5, 6];
/// Formulas kept from each search on a slice.
const SLICE_CANDIDATES: usize = 3;
/// Splits tested: all of them up to this many inputs, otherwise only one or
/// two inputs against the rest.
const ALL_SPLITS_UP_TO: usize = 10;

/// Formulas for `target` from `inputs`, built from smaller searches. Empty
/// when the target does not look decomposable. Constants are fitted on a
/// sample of the rows; the caller refits them on all rows.
///
/// `model` is a surrogate of the same data, when the caller fitted one.
/// Pieces count as exact within the noise of
/// [`SearchConfig::noise_variance`], or, when that is `None`, within the
/// noise the surrogate measures.
pub(crate) fn decompose(
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
    model: Option<Surrogate>,
) -> Vec<Expr> {
    let n = target.len();
    if inputs.len() < 2 || n < MIN_ROWS {
        return Vec::new();
    }
    let rows: Vec<usize> = if n <= MAX_ROWS {
        (0..n).collect()
    } else {
        (0..MAX_ROWS).map(|i| i * n / MAX_ROWS).collect()
    };
    let xs: Vec<Vec<f64>> = inputs
        .iter()
        .map(|c| rows.iter().map(|&r| c[r]).collect())
        .collect();
    let ys: Vec<f64> = rows.iter().map(|&r| target[r]).collect();
    let plain = SearchConfig {
        decompose: false,
        // Pieces searched on residuals are only as exact as the piece taken
        // out; the joined formula is refitted and checked by the caller.
        exact_tolerance: config.exact_tolerance.max(NEAR_EXACT),
        relative: false,
        input_dims: None,
        target_dim: None,
        max_results: 5,
        ..config.clone()
    };
    let model = model.or_else(|| {
        if config.noise_variance.is_none() {
            Surrogate::fit_measuring_noise(&xs, &ys)
        } else {
            Surrogate::fit(&xs, &ys)
        }
    });
    let noise = config
        .noise_variance
        .unwrap_or_else(|| model.as_ref().map_or(0.0, Surrogate::noise_variance));
    let mut solver = Solver {
        config: plain,
        searches: 0,
        rng: 0x5eed_1234_abcd_0001,
        top_model: model,
    };
    // The top level was searched already by the caller: go straight to the
    // splits. Formulas that are not exact are returned too, for the caller
    // to rank (noisy data).
    solver.split(&xs, &ys, noise, inputs.len()).0
}

struct Solver {
    config: SearchConfig,
    searches: usize,
    rng: u64,
    /// The surrogate of the whole problem, used by the first split.
    top_model: Option<Surrogate>,
}

/// The mean of `f(v)` over `v`.
fn mean_of(v: &[f64], f: impl Fn(f64) -> f64) -> f64 {
    v.iter().map(|&x| f(x)).sum::<f64>() / v.len().max(1) as f64
}

/// One way to make the problem smaller.
#[derive(Debug, Clone)]
enum Step {
    /// Replace inputs `i` and `j` by `x_i op x_j`.
    Symmetry(usize, usize, BinaryOp),
    /// `f = g(a) op h(b)`, where `a` holds the inputs flagged true.
    Split(Vec<bool>, BinaryOp),
}

impl Solver {
    fn next(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// The best formulas of a plain search, the exact one only if there is
    /// one. On values read from the surrogate, `floor` is its error: formulas
    /// within it count as exact, so the simplest of them wins.
    fn search(
        &mut self,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        keep: usize,
        floor: Option<f64>,
    ) -> Vec<Expr> {
        if self.searches >= MAX_SEARCHES || self.config.stop.is_stopped() {
            return Vec::new();
        }
        self.searches += 1;
        let mut config = self.config.clone();
        config.noise_variance = Some(noise);
        if let Some(f) = floor {
            config.exact_tolerance = config.exact_tolerance.max(f);
        }
        // Growing sizes: most pieces are small, and each size costs several
        // times the one before. Size 7 only over one or two inputs.
        let largest = if inputs.len() <= 2 {
            config.max_size.min(LARGEST_PIECE)
        } else {
            config.max_size.min(LARGEST_PIECE - 1)
        };
        let mut found = Vec::new();
        for size in DEEPENING
            .iter()
            .copied()
            .filter(|&s| s < largest)
            .chain([largest])
        {
            config.max_size = size;
            let Ok(f) = search(inputs, target, &config) else {
                return Vec::new();
            };
            found = f;
            if found.iter().any(|c| c.within_noise) {
                break;
            }
        }
        if floor.is_none() && found.iter().any(|c| c.within_noise) {
            return found
                .into_iter()
                .filter(|c| c.within_noise)
                .map(|c| c.expr)
                .take(1)
                .collect();
        }
        found
            .into_iter()
            .filter(|c| c.expr.has_vars())
            .map(|c| c.expr)
            .take(keep)
            .collect()
    }

    /// Normalised squared error of `g` (with its best scale and offset).
    fn slice_error(&self, g: &Expr, inputs: &[Vec<f64>], target: &[f64]) -> f64 {
        let pred = g.eval(inputs, &[], target.len());
        let Some((a, b)) = affine_fit(&pred, target) else {
            return f64::INFINITY;
        };
        let n = target.len() as f64;
        let mean = target.iter().sum::<f64>() / n;
        let var = target.iter().map(|y| (y - mean).powi(2)).sum::<f64>() / n;
        let sse: f64 = pred
            .iter()
            .zip(target)
            .map(|(p, y)| (a * p + b - y).powi(2))
            .sum();
        if sse.is_finite() && var > 0.0 {
            sse / n / var
        } else {
            f64::INFINITY
        }
    }

    /// `e` with its constants refitted and its best scale and offset, if it
    /// is exact, or within `noise` (the variance of the noise on `target`).
    fn exact(&self, e: &Expr, inputs: &[Vec<f64>], target: &[f64], noise: f64) -> Option<Expr> {
        // `refit` leaves out the outer `a·e + b`, which is fitted here.
        let e = refit(inputs, target, &self.config, e)?;
        let pred = e.eval(inputs, &[], target.len());
        if pred.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let (a, b) = affine_fit(&pred, target)?;
        let n = target.len() as f64;
        let mean = target.iter().sum::<f64>() / n;
        let var = target.iter().map(|y| (y - mean).powi(2)).sum::<f64>() / n;
        let sse: f64 = pred
            .iter()
            .zip(target)
            .map(|(p, y)| (a * p + b - y).powi(2))
            .sum();
        let limit = (self.config.exact_tolerance * var.max(f64::MIN_POSITIVE))
            .max(crate::search::NOISE_MARGIN * noise);
        if !(sse.is_finite() && sse / n <= limit) {
            return None;
        }
        let near = |x: f64, v: f64| (x - v).abs() <= 1e-9 * v.abs().max(1.0);
        let a = if near(a, a.round()) { a.round() } else { a };
        let b = if b.abs() <= 1e-9 * var.sqrt() { 0.0 } else { b };
        let mut e = e;
        if a != 1.0 {
            e = Expr::binary(BinaryOp::Mul, Expr::Const(a), e);
        }
        if b != 0.0 {
            e = Expr::binary(BinaryOp::Add, e, Expr::Const(b));
        }
        Some(e)
    }

    /// Formulas for `target`. With two inputs or fewer a plain search comes
    /// first; with more, the splits do, since a plain search over many
    /// inputs is slow.
    fn solve(
        &mut self,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        depth: usize,
    ) -> Vec<Expr> {
        let mut found = Vec::new();
        if inputs.len() <= 2 || depth == 0 {
            found = self.search(inputs, target, noise, 2, None);
            if let Some(e) = found
                .first()
                .and_then(|e| self.exact(e, inputs, target, noise))
            {
                return vec![e];
            }
            if depth == 0 || inputs.len() < 2 {
                return found;
            }
        }
        let (split, exact) = self.split(inputs, target, noise, depth);
        if exact {
            return split;
        }
        // `sqrt(x^2 + y^2 + z^2)` does not split, but its square does; nor
        // does `1 / (1/a + 1/b)`, but its inverse does.
        if let Some(e) = self.transformed(inputs, target, noise, depth) {
            return vec![e];
        }
        if inputs.len() > 2 {
            found = self.search(inputs, target, noise, 2, None);
            if let Some(e) = found
                .first()
                .and_then(|e| self.exact(e, inputs, target, noise))
            {
                return vec![e];
            }
        }
        found.extend(split);
        found
    }

    /// An exact formula for `y^2` or `1 / y`, turned back into one for `y`.
    fn transformed(
        &mut self,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        depth: usize,
    ) -> Option<Expr> {
        let positive = target.iter().all(|&v| v > 0.0);
        let negative = target.iter().all(|&v| v < 0.0);
        if !(positive || negative) || inputs.len() < 2 {
            return None;
        }
        let sign = if positive { 1.0 } else { -1.0 };
        for square in [true, false] {
            if self.searches >= MAX_SEARCHES {
                break;
            }
            let t: Vec<f64> = target
                .iter()
                .map(|&v| if square { v * v } else { 1.0 / v })
                .collect();
            // The noise on `y` carried to `y^2` (`2y` times larger) or
            // `1 / y` (`1 / y^2` times).
            let t_noise = if square {
                noise * mean_of(target, |v| 4.0 * v * v)
            } else {
                noise * mean_of(target, |v| v.powi(-4))
            };
            let (found, exact) = self.split(inputs, &t, t_noise, depth);
            if !exact {
                continue;
            }
            let inner = found.into_iter().next()?;
            let back = if square {
                Expr::unary(crate::expr::UnaryOp::Sqrt, inner)
            } else {
                Expr::binary(BinaryOp::Div, Expr::Const(1.0), inner)
            };
            let back = if sign < 0.0 {
                Expr::unary(crate::expr::UnaryOp::Neg, back)
            } else {
                back
            };
            if let Some(e) = self.exact(&back, inputs, target, noise) {
                return Some(e);
            }
        }
        None
    }

    /// Formulas built by the most promising symmetries and splits; the first
    /// exact one ends the search.
    fn split(
        &mut self,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        depth: usize,
    ) -> (Vec<Expr>, bool) {
        if self.config.stop.is_stopped() {
            return (Vec::new(), false);
        }
        let Some(model) = self.top_model.take().or_else(|| {
            if noise > 0.0 {
                Surrogate::fit_noisy(inputs, target)
            } else {
                Surrogate::fit(inputs, target)
            }
        }) else {
            return (Vec::new(), false);
        };
        if model.holdout_nmse > SURROGATE_GATE {
            return (Vec::new(), false);
        }
        let mut steps = self.symmetries(&model, inputs);
        steps.extend(self.separations(&model, inputs, target));
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out = Vec::new();
        for (_, step) in steps.into_iter().take(TRIES_PER_LEVEL) {
            if self.searches >= MAX_SEARCHES || self.config.stop.is_stopped() {
                break;
            }
            let built = match &step {
                Step::Symmetry(i, j, op) => {
                    self.by_symmetry(inputs, target, noise, *i, *j, *op, depth)
                }
                Step::Split(a, op) => self.by_split(&model, inputs, target, noise, a, *op, depth),
            };
            for e in built {
                if let Some(e) = self.exact(&e, inputs, target, noise) {
                    return (vec![e], true);
                }
                if out.len() < 3 {
                    out.push(e);
                }
            }
        }
        (out, false)
    }

    /// Symmetries of pairs of inputs, as (score relative to its limit, step).
    fn symmetries(&mut self, model: &Surrogate, inputs: &[Vec<f64>]) -> Vec<(f64, Step)> {
        let d = inputs.len();
        if d < 3 {
            // With two inputs a symmetry leaves one: the plain search covers it.
            return Vec::new();
        }
        let n = inputs[0].len();
        let points: Vec<Vec<f64>> = (0..PAIRS)
            .map(|_| {
                let r = self.below(n);
                inputs.iter().map(|c| c[r]).collect()
            })
            .collect();
        let base: Vec<f64> = points.iter().map(|p| model.predict(p)).collect();
        let spread: Vec<f64> = inputs.iter().map(|c| std_dev(c)).collect();
        let positive: Vec<bool> = inputs.iter().map(|c| c.iter().all(|&v| v > 0.0)).collect();
        let change = |i: usize, j: usize, f: &dyn Fn(f64, f64) -> (f64, f64)| -> Vec<f64> {
            points
                .iter()
                .zip(&base)
                .map(|(p, b)| {
                    let mut q = p.clone();
                    let (a, c) = f(q[i], q[j]);
                    q[i] = a;
                    q[j] = c;
                    (model.predict(&q) - b).abs()
                })
                .collect()
        };
        let mut out = Vec::new();
        for i in 0..d {
            for j in i + 1..d {
                let h = 0.2 * spread[i].min(spread[j]);
                if h > 0.0 {
                    let alone = sum2(
                        &change(i, j, &|a, b| (a + h, b)),
                        &change(i, j, &|a, b| (a, b + h)),
                    );
                    if alone > 0.0 {
                        let minus = median(change(i, j, &|a, b| (a + h, b + h))) / alone;
                        let plus = median(change(i, j, &|a, b| (a + h, b - h))) / alone;
                        out.push((minus / SYMMETRY_LIMIT, Step::Symmetry(i, j, BinaryOp::Sub)));
                        out.push((plus / SYMMETRY_LIMIT, Step::Symmetry(i, j, BinaryOp::Add)));
                    }
                }
                if positive[i] && positive[j] {
                    let k = 1.1;
                    let alone = sum2(
                        &change(i, j, &|a, b| (a * k, b)),
                        &change(i, j, &|a, b| (a, b * k)),
                    );
                    if alone > 0.0 {
                        let ratio = median(change(i, j, &|a, b| (a * k, b * k))) / alone;
                        let product = median(change(i, j, &|a, b| (a * k, b / k))) / alone;
                        out.push((ratio / SYMMETRY_LIMIT, Step::Symmetry(i, j, BinaryOp::Div)));
                        out.push((
                            product / SYMMETRY_LIMIT,
                            Step::Symmetry(i, j, BinaryOp::Mul),
                        ));
                    }
                }
            }
        }
        out.retain(|(s, _)| *s < 1.0);
        out
    }

    /// Additive and multiplicative splits, as (score relative to its limit,
    /// step).
    fn separations(
        &mut self,
        model: &Surrogate,
        inputs: &[Vec<f64>],
        target: &[f64],
    ) -> Vec<(f64, Step)> {
        let d = inputs.len();
        let n = target.len();
        let pairs: Vec<(Vec<f64>, Vec<f64>)> = (0..PAIRS)
            .map(|_| {
                let (r, s) = (self.below(n), self.below(n));
                (
                    inputs.iter().map(|c| c[r]).collect(),
                    inputs.iter().map(|c| c[s]).collect(),
                )
            })
            .collect();
        let fp: Vec<f64> = pairs.iter().map(|(p, _)| model.predict(p)).collect();
        let fq: Vec<f64> = pairs.iter().map(|(_, q)| model.predict(q)).collect();
        let sd = std_dev(target);
        let mut out = Vec::new();
        for a in splits(d) {
            let mut add = Vec::with_capacity(PAIRS);
            let mut mul = Vec::with_capacity(PAIRS);
            for (k, (p, q)) in pairs.iter().enumerate() {
                let pq: Vec<f64> = (0..d).map(|j| if a[j] { p[j] } else { q[j] }).collect();
                let qp: Vec<f64> = (0..d).map(|j| if a[j] { q[j] } else { p[j] }).collect();
                let (fpq, fqp) = (model.predict(&pq), model.predict(&qp));
                add.push((fp[k] + fq[k] - fpq - fqp).abs() / sd);
                let scale = (fp[k] * fq[k]).abs() + (fpq * fqp).abs();
                mul.push(if scale > 0.0 {
                    (fp[k] * fq[k] - fpq * fqp).abs() / scale
                } else {
                    1.0
                });
            }
            out.push((
                median(add) / SEPARABLE_LIMIT,
                Step::Split(a.clone(), BinaryOp::Add),
            ));
            out.push((median(mul) / SEPARABLE_LIMIT, Step::Split(a, BinaryOp::Mul)));
        }
        out.retain(|(s, _)| *s < 1.0);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn by_symmetry(
        &mut self,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        i: usize,
        j: usize,
        op: BinaryOp,
        depth: usize,
    ) -> Vec<Expr> {
        let z: Vec<f64> = inputs[i]
            .iter()
            .zip(&inputs[j])
            .map(|(a, b)| op.apply(*a, *b))
            .collect();
        if z.iter().any(|v| !v.is_finite()) {
            return Vec::new();
        }
        let others: Vec<usize> = (0..inputs.len()).filter(|&k| k != i && k != j).collect();
        let mut sub: Vec<Vec<f64>> = others.iter().map(|&k| inputs[k].clone()).collect();
        sub.push(z);
        let mut map: Vec<Expr> = others.iter().map(|&k| Expr::Var(k)).collect();
        map.push(Expr::binary(op, Expr::Var(i), Expr::Var(j)));
        self.solve(&sub, target, noise, depth.saturating_sub(1))
            .iter()
            .map(|e| substitute(e, &map))
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn by_split(
        &mut self,
        model: &Surrogate,
        inputs: &[Vec<f64>],
        target: &[f64],
        noise: f64,
        a: &[bool],
        op: BinaryOp,
        depth: usize,
    ) -> Vec<Expr> {
        let d = inputs.len();
        let n = target.len();
        let ia: Vec<usize> = (0..d).filter(|&k| a[k]).collect();
        let ib: Vec<usize> = (0..d).filter(|&k| !a[k]).collect();
        // `g` is searched on a slice of the model, the rest of the inputs
        // fixed at the values of one row. For a product, a row where the
        // slice stays far from zero.
        let slice_at = |row: usize| -> Vec<f64> {
            (0..n)
                .map(|r| {
                    let x: Vec<f64> = (0..d)
                        .map(|k| if a[k] { inputs[k][r] } else { inputs[k][row] })
                        .collect();
                    model.predict(&x)
                })
                .collect()
        };
        let mut best: Option<(f64, Vec<f64>)> = None;
        for t in 0..5 {
            let row = (2 * t + 1) * n / 10;
            let s = slice_at(row);
            let rms = (s.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();
            let quality = if op == BinaryOp::Mul {
                s.iter().map(|v| v.abs()).fold(f64::INFINITY, f64::min) / rms
            } else {
                std_dev(&s)
            };
            if best.as_ref().is_none_or(|(q, _)| quality > *q) {
                best = Some((quality, s));
            }
            if op == BinaryOp::Add {
                break;
            }
        }
        let Some((_, slice)) = best else {
            return Vec::new();
        };
        let xa: Vec<Vec<f64>> = ia.iter().map(|&k| inputs[k].clone()).collect();
        let xb: Vec<Vec<f64>> = ib.iter().map(|&k| inputs[k].clone()).collect();
        let map_a: Vec<Expr> = ia.iter().map(|&k| Expr::Var(k)).collect();
        let map_b: Vec<Expr> = ib.iter().map(|&k| Expr::Var(k)).collect();
        let mut out = Vec::new();
        let floor = (10.0 * model.holdout_nmse).clamp(1e-10, 1e-3);
        // Values read from the model carry no noise, only its error.
        let gs = self.search(&xa, &slice, 0.0, SLICE_CANDIDATES, Some(floor));
        // Only formulas within the model's error: on smooth data that does
        // not split exactly (measured sizes and weights), going on with the
        // closest piece anyway costs many searches and finds nothing exact.
        let gs: Vec<Expr> = gs
            .into_iter()
            .filter(|g| self.slice_error(g, &xa, &slice) <= floor)
            .collect();
        for g in gs {
            let gv = g.eval(&xa, &[], n);
            let rms = (gv.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();
            let (rest, rest_noise): (Vec<f64>, f64) = match op {
                BinaryOp::Mul => {
                    if gv.iter().any(|v| !v.is_finite() || v.abs() <= 1e-9 * rms) {
                        continue;
                    }
                    (
                        target.iter().zip(&gv).map(|(y, g)| y / g).collect(),
                        noise * mean_of(&gv, |g| 1.0 / (g * g)),
                    )
                }
                _ => {
                    if gv.iter().any(|v| !v.is_finite()) {
                        continue;
                    }
                    (target.iter().zip(&gv).map(|(y, g)| y - g).collect(), noise)
                }
            };
            let g_full = substitute(&g, &map_a);
            for h in self.solve(&xb, &rest, rest_noise, depth.saturating_sub(1)) {
                let joined = Expr::binary(op, g_full.clone(), substitute(&h, &map_b));
                if let Some(e) = self.exact(&joined, inputs, target, noise) {
                    return vec![e];
                }
                out.push(joined);
            }
            if self.searches >= MAX_SEARCHES {
                break;
            }
        }
        out
    }
}

/// Splits of `d` inputs into a first group (flagged true) and the rest. The
/// first group is the smaller one (it is searched on an approximate slice).
fn splits(d: usize) -> Vec<Vec<bool>> {
    let mut out = Vec::new();
    if d <= ALL_SPLITS_UP_TO {
        for mask in 1u32..(1 << d) - 1 {
            let size = mask.count_ones() as usize;
            // Each split once: the smaller side first; with equal halves,
            // the one holding input 0.
            if 2 * size > d || (2 * size == d && mask & 1 == 0) {
                continue;
            }
            out.push((0..d).map(|k| mask >> k & 1 == 1).collect());
        }
    } else {
        for i in 0..d {
            out.push((0..d).map(|k| k == i).collect());
            for j in i + 1..d {
                out.push((0..d).map(|k| k == i || k == j).collect());
            }
        }
    }
    out
}

/// Replaces `Var(k)` by `map[k]`.
fn substitute(e: &Expr, map: &[Expr]) -> Expr {
    match e {
        Expr::Var(k) => map[*k].clone(),
        Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => Expr::unary(*op, substitute(a, map)),
        Expr::Binary(op, a, b) => Expr::binary(*op, substitute(a, map), substitute(b, map)),
    }
}

fn std_dev(v: &[f64]) -> f64 {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt()
}

fn sum2(a: &[f64], b: &[f64]) -> f64 {
    median(a.iter().zip(b).map(|(x, y)| x + y).collect())
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return f64::INFINITY;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{search, SearchConfig};

    /// `n` rows of `k` inputs spread over [1, 5], from a fixed seed.
    fn inputs(n: usize, k: usize) -> Vec<Vec<f64>> {
        let mut state = 7u64;
        let mut next = move || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        };
        (0..k)
            .map(|_| (0..n).map(|_| 1.0 + 4.0 * next()).collect())
            .collect()
    }

    fn found(x: &[Vec<f64>], y: &[f64], names: &[&str]) -> String {
        let config = SearchConfig {
            max_size: 6,
            ..SearchConfig::default()
        };
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let best = &search(x, y, &config).unwrap()[0];
        assert!(best.exact, "not exact: {}", best.expr.display_with(&names));
        best.expr.display_with(&names).to_string()
    }

    #[test]
    fn splits_a_product_of_pieces() {
        // m * r * v * sin(theta): size 7, beyond a size-6 search.
        let x = inputs(300, 4);
        let y: Vec<f64> = (0..300)
            .map(|i| x[0][i] * x[1][i] * x[2][i] * x[3][i].sin())
            .collect();
        let f = found(&x, &y, &["m", "r", "v", "theta"]);
        assert!(
            f.contains("sin(theta)") && f.contains('m') && f.contains('v'),
            "{f}"
        );
    }

    #[test]
    fn splits_a_sum_of_squares() {
        // m * (u^2 + v^2 + w^2) / 2
        let x = inputs(300, 4);
        let y: Vec<f64> = (0..300)
            .map(|i| 0.5 * x[0][i] * (x[1][i].powi(2) + x[2][i].powi(2) + x[3][i].powi(2)))
            .collect();
        let f = found(&x, &y, &["m", "u", "v", "w"]);
        assert!(f.contains("u^2") && f.contains("w^2"), "{f}");
    }

    #[test]
    fn finds_a_difference_of_inputs() {
        // sqrt((x2 - x1)^2 + (y2 - y1)^2)
        let x = inputs(400, 4);
        let y: Vec<f64> = (0..400)
            .map(|i| ((x[1][i] - x[0][i]).powi(2) + (x[3][i] - x[2][i]).powi(2)).sqrt())
            .collect();
        let f = found(&x, &y, &["x1", "x2", "y1", "y2"]);
        assert!(f.contains("x1 - x2") || f.contains("x2 - x1"), "{f}");
    }

    #[test]
    fn leaves_noise_alone() {
        // No relation: nothing to split, and quickly.
        let x = inputs(300, 3);
        let y = inputs(300, 4).pop().unwrap();
        let config = SearchConfig {
            max_size: 5,
            ..SearchConfig::default()
        };
        assert!(decompose(&x, &y, &config, None).is_empty());
    }

    #[test]
    fn splits_are_listed_once() {
        assert_eq!(splits(3).len(), 3);
        assert_eq!(splits(4).len(), 7);
        assert!(splits(12)
            .iter()
            .all(|a| a.iter().filter(|&&b| b).count() <= 2));
    }
}
