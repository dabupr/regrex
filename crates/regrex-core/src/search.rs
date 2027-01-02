//! The search: enumerate, fit, score and rank candidate formulas.

use crate::enumerate::{enumerate, Grammar};
use crate::error::Error;
use crate::expr::{constant_complexity, BinaryOp, Expr, UnaryOp};
use crate::fit::{
    affine_fit, fit_with_into, levenberg_marquardt_into, nice_values, nice_values_inline,
    FitOptions,
};
use crate::simplify::canonicalize;
use crate::units::{dimension_of, Dim, Dimension};

/// Search settings. [`SearchConfig::default`] is a good starting point.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SearchConfig {
    /// Maximum formula size (number of nodes).
    pub max_size: usize,
    /// Maximum number of fitted constants inside a formula, such as `k` in
    /// `exp(k * x)`. Outer scale factors and offsets are always fitted and
    /// do not count.
    pub max_params: usize,
    /// Allowed unary operators.
    pub unary_ops: Vec<UnaryOp>,
    /// Allowed binary operators.
    pub binary_ops: Vec<BinaryOp>,
    /// Maximum number of candidates returned.
    pub max_results: usize,
    /// Cost of one extra node, in units of `ln(error)`. Higher values prefer
    /// simpler formulas. On data with measured noise (see
    /// [`SearchConfig::noise_variance`]) it is scaled down by `50 / rows`
    /// when there are more than 50 rows.
    pub parsimony: f64,
    /// Normalised error below which a formula counts as exact.
    pub exact_tolerance: f64,
    /// Constants are fitted on at most this many rows, then refined on all.
    pub fit_rows: usize,
    /// Upper bound on the number of formulas enumerated.
    pub max_expressions: usize,
    /// Dimension of each input, if known (see [`crate::units`]). Formulas
    /// that mix incompatible units are skipped.
    pub input_dims: Option<Vec<Dim>>,
    /// Dimension of the target, if known. Formulas whose dimension differs
    /// need an outer constant with units (like `g` in `g * t^2`), which costs
    /// [`SearchConfig::unit_constant_cost`] extra complexity.
    pub target_dim: Option<Dim>,
    /// Extra complexity for an outer constant that must carry units.
    pub unit_constant_cost: usize,
    /// Rank formulas by the share of rows they reproduce within 1 % instead
    /// of by squared error, and also try a power law fitted robustly in log
    /// space. Meant for measured, positive values that span several orders
    /// of magnitude (see [`spans_orders_of_magnitude`]), where the squared
    /// error is decided by the few largest values and by outliers.
    pub relative: bool,
    /// When no exact formula is found, try to split the problem into
    /// smaller searches: symmetries between pairs of inputs and additive or
    /// multiplicative separability. Needs at
    /// least 100 rows and two inputs.
    pub decompose: bool,
    /// Variance of the noise on the target, when known; `Some(0.0)` for
    /// exact data. With `None` (the default) it is measured on the data
    /// with a smooth model when
    /// [`SearchConfig::decompose`] is on, there are at least 100 rows and
    /// no formula without inner constants is exact. Formulas within the
    /// noise then rank by simplicity alone, and the search stops looking
    /// for more complex ones.
    pub noise_variance: Option<f64>,
    /// When no formula is within the noise, look around the best ones
    /// found: change one operator, wrap a part in a function, multiply or
    /// add another input, and so on. It finds
    /// formulas one or two steps longer than the enumeration reaches, at
    /// the cost of a few hundred extra fits. Also run the scan's sparse
    /// searches (sums, quotients and waves of several terms), with rows
    /// matching within a few percent of the target's spread, which finds
    /// such formulas on noisy data. Off by default; `regrex fit` turns it
    /// on.
    pub local_search: bool,
    /// Stops the search early and returns the formulas found so far; a scan
    /// with this configuration also leaves out the columns not started yet.
    /// Never, by default.
    pub stop: crate::Stop,
}

impl Default for SearchConfig {
    fn default() -> Self {
        SearchConfig {
            max_size: 7,
            max_params: 1,
            unary_ops: UnaryOp::ALL.to_vec(),
            binary_ops: BinaryOp::ALL.to_vec(),
            max_results: 10,
            parsimony: 0.5,
            exact_tolerance: 1e-12,
            fit_rows: 64,
            max_expressions: 500_000,
            input_dims: None,
            target_dim: None,
            unit_constant_cost: 2,
            relative: false,
            decompose: true,
            noise_variance: None,
            local_search: false,
            stop: crate::Stop::default(),
        }
    }
}

/// A formula found by the search, with its quality measures.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Candidate {
    /// The formula, with fitted constants substituted.
    pub expr: Expr,
    /// Weighted size of `expr`, see [`Expr::complexity`].
    pub complexity: usize,
    /// Mean squared error.
    pub mse: f64,
    /// Mean squared error divided by the variance of the target
    /// (0 = perfect, 1 = no better than predicting the mean).
    pub nmse: f64,
    /// Coefficient of determination, `1 - nmse`.
    pub r2: f64,
    /// Largest absolute error over all rows.
    pub max_abs_error: f64,
    /// Ranking score, lower is better: `ln(max(nmse, floor)) +
    /// parsimony * complexity`, where the floor is the exact tolerance or,
    /// on noisy data, the noise.
    pub score: f64,
    /// Whether `nmse` is below the exact tolerance.
    pub exact: bool,
    /// Whether the error is no larger than the noise measured on the target
    /// (see [`SearchConfig::noise_variance`]); true when `exact` is.
    pub within_noise: bool,
    /// Share of rows (0 to 1) the formula reproduces within 1 %.
    pub within_1pct: f64,
}

/// Searches formulas `target ≈ f(inputs)`.
///
/// `inputs[i]` is the column of values of variable `i`. Returns the Pareto
/// front of accuracy versus complexity, best score first.
///
/// Every enumerated formula `g` is also tried as `a·g`, `g + b` and
/// `a·g + b` with the best `a` and `b` computed in closed form, so outer
/// scale factors and offsets never need to be enumerated.
///
/// # Errors
///
/// Returns an [`Error`] if the data is empty, the columns have different
/// lengths or contain NaN or infinite values.
pub fn search(
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
) -> Result<Vec<Candidate>, Error> {
    validate(inputs, target)?;
    let mut ctx = Context::new(inputs, target, config);

    let mut grammar = Grammar {
        n_vars: inputs.len(),
        unary: config.unary_ops.clone(),
        binary: config.binary_ops.clone(),
        max_size: config.max_size,
        max_params: config.max_params,
        max_expressions: config.max_expressions,
        var_dims: config.input_dims.clone(),
    };
    let fingerprint_inputs: Vec<Vec<f64>> = ctx
        .fit_inputs
        .iter()
        .map(|c| c.iter().take(16).copied().collect())
        .collect();

    let mut candidates = Vec::new();
    let mut front = Front::new(ctx.tol);
    // The constant model, as a baseline.
    let mean = target.iter().sum::<f64>() / target.len() as f64;
    let constant = ctx.snap(mean, |v| ctx.sse_of(&vec![v; target.len()]));
    candidates.extend(ctx.candidate(Expr::Const(constant)));

    // A product of powers (`n * T / V`, `q / r^2`) is found directly by a
    // linear fit in log space, however many inputs it uses.
    if let Some(g) =
        power_law(&ctx.fit_inputs, &ctx.fit_target, config.local_search).map(|g| canonicalize(&g))
    {
        if config.input_dims.is_none()
            || crate::units::dimension_of(&g, config.input_dims.as_deref().unwrap_or(&[]))
                != crate::units::Dimension::Invalid
        {
            candidates.extend(ctx.affine_variants(&g, &mut front));
        }
    }

    // An exact formula found already bounds the size of anything better:
    // every node adds to the complexity.
    if let Some(best) = candidates
        .iter()
        .filter(|c| c.within_noise)
        .map(|c| c.expr.size())
        .min()
    {
        grammar.max_size = grammar.max_size.min(best);
    }
    let stop = &config.stop;
    let exprs = if stop.is_stopped() {
        Vec::new()
    } else {
        enumerate(&grammar, &fingerprint_inputs)
    };

    // Formulas without inner constants are cheap: try them all first, so that
    // an exact one found among them lets us skip expensive fits below.
    let (plain, with_params): (Vec<&Expr>, Vec<&Expr>) = exprs
        .iter()
        .filter(|e| e.has_vars() && !covered_by_affine(e))
        .partition(|e| e.num_params() == 0);
    // On many rows, the values of a batch of them are worked out side by
    // side, then taken in order as one by one.
    let batch = if target.len() >= PARALLEL_PLAIN_ROWS {
        256
    } else {
        1
    };
    for chunk in plain.chunks(batch) {
        if stop.is_stopped() {
            break;
        }
        let values = ctx.values_of(chunk, &front);
        for (e, v) in chunk.iter().zip(values) {
            // Once a formula this simple is exact, nothing more complex can
            // beat it.
            if front.exact_below(e.complexity()) {
                continue;
            }
            // `None`: beaten when the batch began (so still now), or no
            // values to fit.
            if let Some((g, stats)) = v {
                candidates.extend(ctx.affine_variants_of(e, &g, &stats, &mut front));
            }
        }
    }
    // Before the expensive fits, measure the noise: a formula within it is
    // as good as exact, and bounds what is worth fitting.
    let mut model = None;
    if config.noise_variance.is_none()
        && config.decompose
        && !stop.is_stopped()
        && target.len() >= crate::decompose::MIN_ROWS
        && !candidates.iter().any(|c| c.exact)
    {
        model = crate::surrogate::Surrogate::fit_measuring_noise(inputs, target);
        let noise = model.as_ref().map_or(0.0, |m| m.noise_variance());
        if noise > 0.0 {
            ctx.set_noise(noise);
            for c in &mut candidates {
                ctx.rescore(c);
            }
            front = Front::new(ctx.tol);
            for c in &candidates {
                front.insert(c.complexity, c.nmse);
            }
        }
    }
    // Once a formula this simple is exact, nothing more complex can beat it.
    let to_fit: Vec<&Expr> = with_params
        .into_iter()
        .filter(|e| !front.is_dominated(e.complexity(), 0.0) && !front.exact_below(e.complexity()))
        .collect();
    for g_expr in fit_all(&ctx, &to_fit, stop).into_iter().flatten() {
        candidates.extend(ctx.affine_variants(&g_expr, &mut front));
    }

    // Formulas too long for the enumeration may be put together from
    // smaller searches.
    if config.decompose
        && !stop.is_stopped()
        && inputs.len() >= 2
        && target.len() >= crate::decompose::MIN_ROWS
        && !candidates.iter().any(|c| c.within_noise)
    {
        let mut sub = config.clone();
        sub.noise_variance = Some(ctx.noise);
        for e in crate::decompose::decompose(inputs, target, &sub, model) {
            if let Some(e) = ctx.refit(&e) {
                candidates.extend(ctx.affine_variants(&e, &mut front));
            }
        }
    }

    // A target near a power law may be one but for a piece of one or two
    // inputs.
    if config.decompose && !stop.is_stopped() && !candidates.iter().any(|c| c.within_noise) {
        for e in near_power_law_pieces(inputs, target, config) {
            if let Some(e) = ctx.refit(&e) {
                candidates.extend(ctx.affine_variants(&e, &mut front));
            }
        }
    }

    // With units on every column, the relation is one between fewer
    // dimensionless groups (Buckingham π): search those.
    if let (Some(dims), Some(target_dim)) = (&config.input_dims, config.target_dim) {
        if !stop.is_stopped() && !candidates.iter().any(|c| c.within_noise) {
            let found = pi_search(&ctx, dims, target_dim, &mut front);
            candidates.extend(found);
        }
    }

    if config.local_search && !stop.is_stopped() && !candidates.iter().any(|c| c.within_noise) {
        let found = local_search(&ctx, &candidates, &mut front, stop);
        candidates.extend(found);
    }

    // The scan's sparse searches (sums, quotients and waves of many terms)
    // need rows that match; on noisy data, let them match within a few
    // percent of the target's spread, and rank what they find here.
    if config.local_search && !stop.is_stopped() && !candidates.iter().any(|c| c.within_noise) {
        for e in sparse_candidates(inputs, target) {
            if let Some(e) = ctx.refit(&e) {
                candidates.extend(ctx.affine_variants(&e, &mut front));
            }
        }
    }

    // A function kept in its near-linear range (`sin(1e-8 * q)` for `q`)
    // fits as well as the simple term it stands in for: offer that term.
    if !stop.is_stopped() {
        let near_linear = near_linear_variants(&ctx, &candidates, &mut front);
        candidates.extend(near_linear);
    }

    Ok(finish(&mut ctx, candidates, inputs, target, config))
}

/// The best of `candidates`, scored in `ctx` on `inputs` and `target`, as
/// [`search`] returns them.
fn finish(
    ctx: &mut Context<'_>,
    mut candidates: Vec<Candidate>,
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
) -> Vec<Candidate> {
    // Noise the smooth model could not measure (it fits the target no
    // better than a formula does) still makes every formula miss a little,
    // and the cost per node of exact data would then rank a constant first
    // (#225). A formula this close is taken to miss by the noise alone.
    if config.local_search && ctx.noise == 0.0 && !candidates.iter().any(|c| c.exact) {
        let best = candidates
            .iter()
            .map(|c| c.nmse)
            .filter(|&e| e > 0.0 && e <= NOISE_FROM_BEST)
            .fold(f64::INFINITY, f64::min);
        if best.is_finite() {
            ctx.set_noise(best * ctx.scale / NOISE_MARGIN);
            for c in &mut candidates {
                ctx.rescore(c);
            }
        }
    }
    // A scale outside a sum that has constants of its own is one constant
    // too many: `-0.272479 * subtotal * (0.0367 * discount_pct - 3.67)` is
    // `subtotal * (1 - 0.01 * discount_pct)`.
    let mut candidates: Vec<Candidate> = candidates
        .into_iter()
        .map(|c| shifts_dropped(ctx, &c).unwrap_or(c))
        .map(|c| scale_folded(ctx, &c).unwrap_or(c))
        .collect();
    candidates.sort_by(|a, b| {
        a.complexity
            .cmp(&b.complexity)
            .then(a.score.total_cmp(&b.score))
    });
    let mut seen: Vec<String> = Vec::new();
    candidates.retain(|c| {
        let text = c.expr.to_string();
        let new = !seen.contains(&text);
        if new {
            seen.push(text);
        }
        new
    });
    let mut front = pareto_front(candidates, config.exact_tolerance);
    front.sort_by(|a, b| {
        a.score
            .total_cmp(&b.score)
            .then(a.complexity.cmp(&b.complexity))
    });
    if config.relative {
        // The robust power law is added after the Pareto front: its squared
        // error, decided by the largest values and the outliers, would drop
        // it there.
        if let Some(e) = robust_power_law(inputs, target).map(|e| canonicalize(&e)) {
            if !front.iter().any(|c| c.expr == e) {
                front.extend(ctx.candidate(e));
            }
        }
        // Shares of rows within 1 % are only worth ranking by when the
        // errors grow with the values (relative noise). With additive
        // noise, small values are off by much more than 1 % whatever the
        // formula, and the share is mostly chance: the score decides.
        let errors_grow = front
            .first()
            .is_none_or(|best| errors_grow_with_values(&best.expr, inputs, target));
        if errors_grow {
            sort_by_share_within_1pct(&mut front, target.len());
        }
    }
    front.truncate(config.max_results);
    front
}

/// [`search`] on at most `max_rows` rows, evenly spread, with the formulas
/// it finds scored again on all rows: on many rows, a search costs in
/// proportion to them, and a few thousand rows already show the formula.
///
/// # Errors
///
/// As [`search`].
pub fn search_on_sample(
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
    max_rows: usize,
) -> Result<Vec<Candidate>, Error> {
    if target.len() <= max_rows.max(1) {
        return search(inputs, target, config);
    }
    validate(inputs, target)?;
    let rows = sample_rows(target.len(), max_rows);
    let sample_inputs: Vec<Vec<f64>> = inputs
        .iter()
        .map(|c| rows.iter().map(|&i| c[i]).collect())
        .collect();
    let sample_target: Vec<f64> = rows.iter().map(|&i| target[i]).collect();
    // More than asked for: some may rank lower on all rows.
    let mut wider = config.clone();
    wider.max_results = config.max_results.max(SAMPLE_RESULTS);
    let found = search(&sample_inputs, &sample_target, &wider)?;
    let mut ctx = Context::new(inputs, target, config);
    let candidates = found
        .into_iter()
        .filter_map(|c| ctx.candidate(c.expr))
        .collect();
    Ok(finish(&mut ctx, candidates, inputs, target, config))
}

/// Formulas [`search_on_sample`] keeps from the sample, at least.
const SAMPLE_RESULTS: usize = 50;

/// Sorts by the share of rows within 1 %, best first. Shares closer to the
/// best than twice its sampling error (`sqrt(p (1 - p) / n)`) count as
/// equal, so the simplest of them comes first.
fn sort_by_share_within_1pct(front: &mut [Candidate], n: usize) {
    let best = front.iter().map(|c| c.within_1pct).fold(0.0, f64::max);
    let n = n.max(1) as f64;
    let error = (best * (1.0 - best)).max(1.0 / n).sqrt() / n.sqrt();
    let tied = |c: &Candidate| c.within_1pct >= best - 2.0 * error;
    front.sort_by(|a, b| {
        tied(b)
            .cmp(&tied(a))
            .then_with(|| {
                if tied(a) {
                    std::cmp::Ordering::Equal
                } else {
                    b.within_1pct.total_cmp(&a.within_1pct)
                }
            })
            .then(a.complexity.cmp(&b.complexity))
            .then(a.score.total_cmp(&b.score))
    });
}

/// Whether the errors of `e` grow with the size of the target, as relative
/// (multiplicative) noise makes them: the median error on the larger half of
/// the values, against the smaller half, grows at least as the square root
/// of the ratio of their median sizes. Additive noise keeps it near 1. Also
/// true when `e` has no error to judge.
fn errors_grow_with_values(e: &Expr, inputs: &[Vec<f64>], target: &[f64]) -> bool {
    let pred = e.eval(inputs, &[], target.len());
    let mut rows: Vec<usize> = (0..target.len()).collect();
    rows.sort_by(|&a, &b| target[a].abs().total_cmp(&target[b].abs()));
    let half = rows.len() / 2;
    if half == 0 {
        return true;
    }
    let (low, high) = rows.split_at(half);
    let med = |rows: &[usize], f: &dyn Fn(usize) -> f64| {
        median(&mut rows.iter().map(|&r| f(r)).collect::<Vec<_>>())
    };
    let err = |r: usize| (pred[r] - target[r]).abs();
    let size = |r: usize| target[r].abs();
    let (err_low, err_high) = (med(low, &err), med(high, &err));
    let (size_low, size_high) = (med(low, &size), med(high, &size));
    if !(err_low > 0.0 && err_high.is_finite() && size_low > 0.0) {
        return true;
    }
    err_high / err_low >= (size_high / size_low).sqrt()
}

/// Only the split into smaller searches of [`search`] (see
/// [`SearchConfig::decompose`]), without the plain search over every
/// formula: for callers that already ran one. Returns the Pareto front, best first; empty
/// when the problem does not split.
pub fn decompose_search(
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
) -> Vec<Candidate> {
    if validate(inputs, target).is_err() {
        return Vec::new();
    }
    let ctx = Context::new(inputs, target, config);
    let mut front = Front::new(ctx.tol);
    let mut candidates = Vec::new();
    for e in crate::decompose::decompose(inputs, target, config, None) {
        if let Some(e) = ctx.refit(&e) {
            candidates.extend(ctx.affine_variants(&e, &mut front));
        }
    }
    let near_linear = near_linear_variants(&ctx, &candidates, &mut front);
    candidates.extend(near_linear);
    let mut out = pareto_front(candidates, config.exact_tolerance);
    out.sort_by(|a, b| {
        a.score
            .total_cmp(&b.score)
            .then(a.complexity.cmp(&b.complexity))
    });
    out.truncate(config.max_results);
    out
}

/// Whether `target` holds positive values spanning at least two orders of
/// magnitude (the largest is 100 times the smallest or more). On such
/// columns a formula is better judged by its relative error: see
/// [`SearchConfig::relative`].
pub fn spans_orders_of_magnitude(target: &[f64]) -> bool {
    let (lo, hi) = target
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &y| {
            (lo.min(y), hi.max(y))
        });
    lo > 0.0 && hi.is_finite() && hi >= 100.0 * lo
}

/// Share of rows where `pred` is within 1 % of `target`.
fn share_within_1pct(pred: &[f64], target: &[f64]) -> f64 {
    if target.is_empty() {
        return 0.0;
    }
    let hits = pred
        .iter()
        .zip(target)
        .filter(|(p, y)| (*p - *y).abs() <= 0.01 * y.abs())
        .count();
    hits as f64 / target.len() as f64
}

/// The median of `v` (which is reordered); `NaN` when empty.
fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len().is_multiple_of(2) {
        0.5 * (v[m - 1] + v[m])
    } else {
        v[m]
    }
}

/// Looks for `y = c · Π x_i^a_i` in measured data with outliers.
///
/// The exponents come from a least-squares fit of `ln y` on the `ln x_i`
/// that is repeated without the rows far from the fit (more than three
/// robust standard deviations), so a few catalogue errors do not move it;
/// they are then rounded to halves or thirds. The constant `c` is the
/// median of `y / Π x_i^a_i`, rounded to a simpler value when that keeps as
/// many rows within 1 %. Returns `None` when a value is not positive, when
/// an exponent is not close to a simple fraction, or when the law is off by
/// more than 5 % on half of the rows.
pub fn robust_power_law(inputs: &[Vec<f64>], target: &[f64]) -> Option<Expr> {
    let n = target.len();
    let k = inputs.len();
    if k == 0 || n < 4 * (k + 1) {
        return None;
    }
    let positive = |v: &[f64]| v.iter().all(|&x| x > 0.0 && x.is_finite());
    if !positive(target) || !inputs.iter().all(|c| positive(c)) {
        return None;
    }
    let logs: Vec<Vec<f64>> = inputs
        .iter()
        .map(|c| c.iter().map(|x| x.ln()).collect())
        .collect();
    let ly: Vec<f64> = target.iter().map(|y| y.ln()).collect();
    let column = |j: usize, r: usize| if j == 0 { 1.0 } else { logs[j - 1][r] };
    let fit = |rows: &[usize]| -> Option<Vec<f64>> {
        let mut ata = vec![vec![0.0; k + 1]; k + 1];
        let mut aty = vec![0.0; k + 1];
        for &r in rows {
            for (i, (row, rhs)) in ata.iter_mut().zip(aty.iter_mut()).enumerate() {
                let ci = column(i, r);
                *rhs += ci * ly[r];
                for (j, cell) in row.iter_mut().enumerate() {
                    *cell += ci * column(j, r);
                }
            }
        }
        crate::fit::solve(ata, aty)
    };
    let mut rows: Vec<usize> = (0..n).collect();
    let mut coef = fit(&rows)?;
    for _ in 0..3 {
        let residual = |r: usize| ly[r] - (0..=k).map(|j| coef[j] * column(j, r)).sum::<f64>();
        let all: Vec<f64> = (0..n).map(residual).collect();
        let centre = median(&mut all.clone());
        let mut deviations: Vec<f64> = all.iter().map(|r| (r - centre).abs()).collect();
        let spread = 1.4826 * median(&mut deviations);
        let limit = (3.0 * spread).max(1e-9);
        let kept: Vec<usize> = (0..n)
            .filter(|&r| (all[r] - centre).abs() <= limit)
            .collect();
        if kept.len() * 2 < n || kept.len() == rows.len() {
            break;
        }
        rows = kept;
        coef = fit(&rows)?;
    }
    let mut exponents = Vec::with_capacity(k);
    for &a in &coef[1..] {
        let snapped = [2.0, 3.0]
            .iter()
            .map(|d| (a * d).round() / d)
            .min_by(|x, y| (a - x).abs().total_cmp(&(a - y).abs()))?;
        if (a - snapped).abs() > 0.1 || snapped.abs() > 5.0 {
            return None;
        }
        exponents.push(snapped);
    }
    let shape = product_of_powers(&exponents)?;
    let g = shape.eval(inputs, &[], n);
    let mut ratios: Vec<f64> = g.iter().zip(target).map(|(g, y)| (y / g).ln()).collect();
    let c = median(&mut ratios).exp();
    if !c.is_finite() || c == 0.0 {
        return None;
    }
    let scaled = |c: f64| -> Vec<f64> { g.iter().map(|g| c * g).collect() };
    let best = share_within_1pct(&scaled(c), target);
    let c = nice_values(c)
        .into_iter()
        .filter(|v| *v > 0.0 && (v - c).abs() <= 0.01 * c)
        .find(|&v| share_within_1pct(&scaled(v), target) >= best)
        .unwrap_or(c);
    let mut errors: Vec<f64> = scaled(c)
        .iter()
        .zip(target)
        .map(|(p, y)| ((p - y) / y).abs())
        .collect();
    if median(&mut errors) > 0.05 {
        return None;
    }
    Some(if c == 1.0 {
        shape
    } else {
        Expr::binary(BinaryOp::Mul, Expr::Const(c), shape)
    })
}

/// `Π x_i^e_i` written as a fraction, or `None` when every exponent is 0.
fn product_of_powers(exponents: &[f64]) -> Option<Expr> {
    let mut numerator = Vec::new();
    let mut denominator = Vec::new();
    for (i, &p) in exponents.iter().enumerate() {
        let power = |p: f64| {
            let x = Expr::Var(i);
            match p {
                1.0 => x,
                2.0 => Expr::unary(UnaryOp::Square, x),
                0.5 => Expr::unary(UnaryOp::Sqrt, x),
                _ => Expr::binary(BinaryOp::Pow, x, Expr::Const(p)),
            }
        };
        if p > 0.0 {
            numerator.push(power(p));
        } else if p < 0.0 {
            denominator.push(power(-p));
        }
    }
    let product = |factors: Vec<Expr>| {
        factors
            .into_iter()
            .reduce(|a, b| Expr::binary(BinaryOp::Mul, a, b))
    };
    match (product(numerator), product(denominator)) {
        (Some(num), Some(den)) => Some(Expr::binary(BinaryOp::Div, num, den)),
        (Some(num), None) => Some(num),
        (None, Some(den)) => Some(Expr::binary(BinaryOp::Div, Expr::Const(1.0), den)),
        (None, None) => None,
    }
}

/// Looks for `y = c · Π x_i^a_i` with simple exponents (halves and whole
/// numbers up to ±5), by least squares on `ln |y| = ln c + Σ a_i ln x_i`. Returns the
/// product without the constant, for the affine fit to scale; `None` if the
/// data has zeros or mixed signs, or does not follow a power law closely.
/// The rows of `target` with the sign of most of them, when the others are
/// few (at most 10 %) and small (at most 5 % of the largest value): noise
/// around zero, not a column that changes sign.
fn rows_of_one_sign(target: &[f64]) -> Option<Vec<usize>> {
    let positive = target.iter().filter(|&&y| y > 0.0).count();
    let sign = if 2 * positive >= target.len() {
        1.0
    } else {
        -1.0
    };
    let largest = target.iter().fold(0.0f64, |m, y| m.max(y.abs()));
    let (kept, dropped): (Vec<usize>, Vec<usize>) =
        (0..target.len()).partition(|&r| target[r] * sign > 0.0);
    let few = dropped.len() * 10 <= target.len();
    let small = dropped.iter().all(|&r| target[r].abs() <= 0.05 * largest);
    (few && small && !dropped.is_empty()).then_some(kept)
}

/// The exponents (halves and whole numbers up to ±5) of the power law
/// `y = c · Π x_i^a_i` fitted by least squares on `ln |y| = ln c + Σ a_i
/// ln x_i`, and the share of the variance of `ln |y|` it leaves; `None` if
/// the data has zeros or mixed signs, or an exponent is not a simple one.
fn power_law_exponents(
    inputs: &[Vec<f64>],
    target: &[f64],
    noisy_zeros: bool,
) -> Option<(Vec<f64>, f64)> {
    let k = inputs.len();
    let same_sign = |v: &[f64]| v.iter().all(|&x| x > 0.0) || v.iter().all(|&x| x < 0.0);
    if !inputs.iter().all(|c| same_sign(c)) {
        return None;
    }
    if !same_sign(target) {
        // Noise added to a product of powers can push its smallest values
        // across zero. Those rows weigh almost nothing in the fit below:
        // leave them out.
        let rows = noisy_zeros.then(|| rows_of_one_sign(target)).flatten()?;
        let inputs: Vec<Vec<f64>> = inputs
            .iter()
            .map(|c| rows.iter().map(|&r| c[r]).collect())
            .collect();
        let target: Vec<f64> = rows.iter().map(|&r| target[r]).collect();
        return power_law_exponents(&inputs, &target, false);
    }
    let n = target.len();
    if k < 2 || n < 2 * (k + 1) {
        return None;
    }
    // Design matrix: [1, ln|x_1|, …, ln|x_k|].
    let logs: Vec<Vec<f64>> = inputs
        .iter()
        .map(|c| c.iter().map(|x| x.abs().ln()).collect())
        .collect();
    let ly: Vec<f64> = target.iter().map(|y| y.abs().ln()).collect();
    let column = |j: usize, r: usize| if j == 0 { 1.0 } else { logs[j - 1][r] };
    // Additive noise of size σ moves ln|y| by about σ/|y|, so rows are
    // weighted by y² to make small values count less.
    let max_y2 = target.iter().map(|y| y * y).fold(0.0, f64::max);
    let w: Vec<f64> = target.iter().map(|y| y * y / max_y2).collect();
    let mut ata = vec![vec![0.0; k + 1]; k + 1];
    let mut aty = vec![0.0; k + 1];
    for r in 0..n {
        for (i, (row, rhs)) in ata.iter_mut().zip(aty.iter_mut()).enumerate() {
            let wi = w[r] * column(i, r);
            *rhs += wi * ly[r];
            for (j, cell) in row.iter_mut().enumerate() {
                *cell += wi * column(j, r);
            }
        }
    }
    let coef = crate::fit::solve(ata, aty)?;
    // Require a near-perfect fit in log space; the affine fit checks the rest.
    let wsum: f64 = w.iter().sum();
    let mean = (0..n).map(|r| w[r] * ly[r]).sum::<f64>() / wsum;
    let total: f64 = (0..n).map(|r| w[r] * (ly[r] - mean).powi(2)).sum();
    let residual: f64 = (0..n)
        .map(|r| {
            let pred: f64 = (0..=k).map(|j| coef[j] * column(j, r)).sum();
            w[r] * (ly[r] - pred).powi(2)
        })
        .sum();
    if total <= 0.0 {
        return None;
    }
    let mut exponents = Vec::with_capacity(k);
    for &a in &coef[1..] {
        let snapped = (a * 2.0).round() / 2.0;
        if (a - snapped).abs() > 0.1 || snapped.abs() > 5.0 {
            return None;
        }
        exponents.push(snapped);
    }
    Some((exponents, residual / total))
}

/// Looks for `y = c · Π x_i^a_i` with simple exponents: see
/// [`power_law_exponents`]. Returns the product without the constant, for
/// the affine fit to scale; `None` if the data has zeros or mixed signs, or
/// does not follow a power law closely.
fn power_law(inputs: &[Vec<f64>], target: &[f64], noisy_zeros: bool) -> Option<Expr> {
    let (exponents, left) = power_law_exponents(inputs, target, noisy_zeros)?;
    if left > POWER_LAW_LEFT {
        return None;
    }
    product_of_powers(&exponents)
}

/// Share of the (weighted) variance of `ln |y|` a power law may leave.
const POWER_LAW_LEFT: f64 = 1e-3;

/// A power law that leaves at most this share is near one: some inputs
/// enter as a product of powers, the rest in a piece of their own.
const NEAR_POWER_LAW_LEFT: f64 = 1e-2;

/// Inputs searched for the piece that is not a power law, at most.
const PIECE_INPUTS: usize = 2;

/// The piece is searched on this fraction (one in so many) of the rows,
/// where the product of powers is largest.
const PIECE_SHARE: usize = 10;

/// The largest size searched for that piece.
const PIECE_SIZE: usize = 7;

/// Formulas `c · Π x_i^a_i · g(rest)` for a target near a power law
/// (`p_d * z * sqrt(x^2 + y^2) / (epsilon * r^5)`): for each choice of one
/// or two inputs as the rest, the target is divided by the product of
/// powers of the others and `g` searched on the rows where that product is
/// largest, where noise added to the target moves the quotient least.
fn near_power_law_pieces(inputs: &[Vec<f64>], target: &[f64], config: &SearchConfig) -> Vec<Expr> {
    let k = inputs.len();
    if k < PIECE_INPUTS + 1 {
        return Vec::new();
    }
    let Some((exponents, left)) = power_law_exponents(inputs, target, true) else {
        return Vec::new();
    };
    if left <= POWER_LAW_LEFT || left > NEAR_POWER_LAW_LEFT {
        return Vec::new();
    }
    let n = target.len();
    let mut rests: Vec<Vec<usize>> = (0..k).map(|i| vec![i]).collect();
    for i in 0..k {
        for j in i + 1..k {
            rests.push(vec![i, j]);
        }
    }
    let sub = SearchConfig {
        max_size: config.max_size.min(PIECE_SIZE),
        decompose: false,
        local_search: false,
        relative: false,
        input_dims: None,
        target_dim: None,
        max_results: 3,
        noise_variance: None,
        ..config.clone()
    };
    let mut out = Vec::new();
    for rest in rests {
        if config.stop.is_stopped() {
            break;
        }
        let powers: Vec<f64> = (0..k)
            .map(|i| if rest.contains(&i) { 0.0 } else { exponents[i] })
            .collect();
        let Some(factor) = product_of_powers(&powers) else {
            continue;
        };
        let f = factor.eval(inputs, &[], n);
        let mut rows: Vec<usize> = (0..n)
            .filter(|&r| f[r].is_finite() && f[r] != 0.0)
            .collect();
        rows.sort_by(|&a, &b| f[b].abs().total_cmp(&f[a].abs()));
        rows.truncate(
            (n / PIECE_SHARE)
                .max(crate::decompose::MIN_ROWS)
                .min(rows.len()),
        );
        if rows.len() < crate::decompose::MIN_ROWS {
            continue;
        }
        let xs: Vec<Vec<f64>> = rest
            .iter()
            .map(|&i| rows.iter().map(|&r| inputs[i][r]).collect())
            .collect();
        let ys: Vec<f64> = rows.iter().map(|&r| target[r] / f[r]).collect();
        let Ok(found) = search(&xs, &ys, &sub) else {
            continue;
        };
        for c in found.into_iter().take(sub.max_results) {
            let map: Vec<Expr> = rest.iter().map(|&i| Expr::Var(i)).collect();
            let piece = substitute_vars(&c.expr, &map);
            out.push(Expr::binary(BinaryOp::Mul, factor.clone(), piece));
        }
    }
    out
}

/// Share of the target's standard deviation within which a row matches
/// in [`sparse_candidates`].
const SPARSE_MATCH: f64 = 0.03;

/// Constants of terms this close (relative) are tried as one factor in
/// [`sparse_candidates`].
const SPARSE_SAME_FACTOR: f64 = 0.02;

/// Formulas the scan's sparse searches find for `target`, with rows matching
/// within [`SPARSE_MATCH`] of its spread rather than within its rounding.
fn sparse_candidates(inputs: &[Vec<f64>], target: &[f64]) -> Vec<Expr> {
    let n = target.len();
    if n < 40 || inputs.is_empty() {
        return Vec::new();
    }
    let mean = target.iter().sum::<f64>() / n as f64;
    let sd = (target.iter().map(|y| (y - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
    if !(sd > 0.0 && sd.is_finite()) {
        return Vec::new();
    }
    // Scaled so that the rounding of whole numbers, half a unit, is the
    // tolerance wanted.
    let unit = 2.0 * SPARSE_MATCH * sd;
    let mut columns = inputs.to_vec();
    columns.push(target.iter().map(|y| y / unit).collect());
    let k = inputs.len();
    let mut decimals = vec![None; k];
    decimals.push(Some(0));
    let table = crate::scan::Table {
        names: (0..=k).map(|i| format!("x{i}")).collect(),
        columns,
        decimals,
        ..crate::scan::Table::default()
    };
    let config = crate::scan::ScanConfig {
        min_match: 0.8,
        ..crate::scan::ScanConfig::default()
    };
    let rows = sample_rows(n, 500);
    let cols: Vec<usize> = (0..k).collect();
    let found = [
        crate::sums::sparse_sum(&table, &cols, k, &rows, &config),
        crate::sums::sparse_quotient(&table, &cols, k, &rows, &config),
        crate::sums::sparse_function_of_sum_gated(&table, &cols, k, &rows, &config, false),
        crate::sums::sparse_waves_gated(&table, &cols, k, &rows, &config, false),
    ];
    found
        .into_iter()
        .flatten()
        .flat_map(|(e, _)| {
            // Rounded on noisy rows, the terms' constants differ a little
            // where the formula has one (`6.64 * U - 6.6 * U * cos(k * d)`):
            // also try them as one.
            let merged = factor_scale_within(&e, SPARSE_SAME_FACTOR).1;
            let mut out = vec![canonicalize(&e)];
            let merged = canonicalize(&merged);
            if !out.contains(&merged) {
                out.push(merged);
            }
            out
        })
        .collect()
}

/// The largest argument (or distance from 1, for `log`) for which a
/// function counts as near-linear. Its first Taylor terms are then within
/// about 0.2 % of it, and the refit absorbs most of the rest.
const NEAR_LINEAR: f64 = 0.1;

/// How many of the best formulas with a function are checked for one in
/// its near-linear range.
const NEAR_LINEAR_CANDIDATES: usize = 8;

/// The best formulas whose `sin`, `cos`, `exp` or `log` stays in its
/// near-linear range on every row, with those functions replaced by the
/// first terms of their Taylor series and refitted (see [`near_linear`]).
fn near_linear_variants(
    ctx: &Context<'_>,
    candidates: &[Candidate],
    front: &mut Front,
) -> Vec<Candidate> {
    let mut with_functions: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| has_smooth_function(&c.expr))
        .collect();
    with_functions.sort_by(|a, b| a.score.total_cmp(&b.score));
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for c in with_functions.into_iter().take(NEAR_LINEAR_CANDIDATES) {
        let Some(e) = near_linear(&c.expr, ctx.inputs, ctx.n()) else {
            continue;
        };
        if let Some(e) = ctx.refit(&e) {
            if !seen.contains(&e) {
                out.extend(ctx.affine_variants(&e, front));
                seen.push(e);
            }
        }
    }
    out
}

pub(crate) fn has_smooth_function(e: &Expr) -> bool {
    match e {
        Expr::Unary(op, a) => {
            matches!(
                op,
                UnaryOp::Sin | UnaryOp::Cos | UnaryOp::Exp | UnaryOp::Log
            ) || has_smooth_function(a)
        }
        Expr::Binary(_, a, b) => has_smooth_function(a) || has_smooth_function(b),
        _ => false,
    }
}

/// `e` with each function whose argument stays in its near-linear range on
/// these rows replaced by the first terms of its Taylor series: `sin(u)` by
/// `u`, `exp(u)` by `1 + u`, `cos(u)` by `1 - u^2 / 2` and `log(u)` by
/// `u - 1`. Inner functions are replaced first, so `log(cos(u))` becomes
/// `-u^2 / 2`. `None` when no function is in that range.
pub(crate) fn near_linear(e: &Expr, inputs: &[Vec<f64>], n: usize) -> Option<Expr> {
    fn go(e: &Expr, inputs: &[Vec<f64>], n: usize, changed: &mut bool) -> Expr {
        match e {
            Expr::Unary(op, a) => {
                let a = go(a, inputs, n, changed);
                let within = |centre: f64| {
                    a.eval(inputs, &[], n)
                        .iter()
                        .all(|u| (u - centre).abs() <= NEAR_LINEAR)
                };
                let one = || Expr::Const(1.0);
                let replaced = match op {
                    UnaryOp::Sin if within(0.0) => Some(a.clone()),
                    UnaryOp::Exp if within(0.0) => {
                        Some(Expr::binary(BinaryOp::Add, one(), a.clone()))
                    }
                    UnaryOp::Cos if within(0.0) => Some(Expr::binary(
                        BinaryOp::Sub,
                        one(),
                        Expr::binary(
                            BinaryOp::Mul,
                            Expr::Const(0.5),
                            Expr::unary(UnaryOp::Square, a.clone()),
                        ),
                    )),
                    UnaryOp::Log if within(1.0) => {
                        Some(Expr::binary(BinaryOp::Sub, a.clone(), one()))
                    }
                    _ => None,
                };
                match replaced {
                    Some(r) => {
                        *changed = true;
                        r
                    }
                    None => Expr::unary(*op, a),
                }
            }
            Expr::Binary(op, a, b) => {
                Expr::binary(*op, go(a, inputs, n, changed), go(b, inputs, n, changed))
            }
            _ => e.clone(),
        }
    }
    let mut changed = false;
    let out = go(e, inputs, n, &mut changed);
    changed.then(|| canonicalize(&out))
}

/// `e` with its constants refitted on these rows (see `Context::refit`).
pub(crate) fn refit(
    inputs: &[Vec<f64>],
    target: &[f64],
    config: &SearchConfig,
    e: &Expr,
) -> Option<Expr> {
    Context::new(inputs, target, config).refit(e)
}

/// Quotients written the way a person would: `a * (1 / b)` as `a / b`,
/// `1 / (a / b)` as `b / a` and `x^-2` as `1 / x^2`. Formulas put together
/// from pieces have many of them.
fn tidy(e: &Expr) -> Expr {
    let one = |x: &Expr| matches!(x, Expr::Const(c) if *c == 1.0);
    match e {
        Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => Expr::unary(*op, tidy(a)),
        Expr::Binary(op, a, b) => {
            let (a, b) = (tidy(a), tidy(b));
            match (op, &a, &b) {
                (BinaryOp::Pow, x, Expr::Const(k)) if *k < 0.0 => {
                    let den = if *k == -1.0 {
                        x.clone()
                    } else {
                        Expr::binary(BinaryOp::Pow, x.clone(), Expr::Const(-k))
                    };
                    Expr::binary(BinaryOp::Div, Expr::Const(1.0), den)
                }
                (BinaryOp::Div, c, Expr::Binary(BinaryOp::Div, p, q)) if one(c) => {
                    Expr::binary(BinaryOp::Div, (**q).clone(), (**p).clone())
                }
                (BinaryOp::Mul, x, Expr::Binary(BinaryOp::Div, c, q))
                | (BinaryOp::Mul, Expr::Binary(BinaryOp::Div, c, q), x)
                    if one(c) =>
                {
                    tidy(&Expr::binary(BinaryOp::Div, x.clone(), (**q).clone()))
                }
                (BinaryOp::Div, Expr::Binary(BinaryOp::Div, p, q), r) => tidy(&Expr::binary(
                    BinaryOp::Div,
                    (**p).clone(),
                    Expr::binary(BinaryOp::Mul, (**q).clone(), r.clone()),
                )),
                _ => Expr::binary(*op, a, b),
            }
        }
    }
}

/// `e` without the numbers added at its top level (`g + 3` is `g`).
fn strip_offset(e: &Expr) -> Expr {
    match e {
        Expr::Binary(BinaryOp::Add, a, b) => match (&**a, &**b) {
            (Expr::Const(_), x) | (x, Expr::Const(_)) => strip_offset(x),
            _ => Expr::binary(BinaryOp::Add, strip_offset(a), strip_offset(b)),
        },
        Expr::Binary(BinaryOp::Sub, a, b) => match (&**a, &**b) {
            (x, Expr::Const(_)) => strip_offset(x),
            (Expr::Const(_), x) => Expr::unary(UnaryOp::Neg, strip_offset(x)),
            _ => Expr::binary(BinaryOp::Sub, strip_offset(a), strip_offset(b)),
        },
        _ => e.clone(),
    }
}

/// `e` as `s * core`, with the constant factors of products, quotients and
/// sums whose terms share a factor (`0.07 * u^2 + 0.07 * v^2`) gathered into
/// `s`. Formulas put together from pieces carry one scale per piece; merged,
/// they can be fitted and snapped (`0.5 * m * (u^2 + v^2)`).
/// `c` with its outer scale multiplied into a sum of constants among its
/// factors, and the constants of that sum then written with as few digits
/// as fit as well: `None` when there is no such sum or it fits worse.
fn scale_folded(ctx: &Context<'_>, c: &Candidate) -> Option<Candidate> {
    let (scale, rest) = factor_scale(&c.expr);
    // A scaled sum alone is left to the linear fits, which write it
    // term by term already.
    if scale == 1.0
        || !scale.is_finite()
        || matches!(rest, Expr::Binary(BinaryOp::Add | BinaryOp::Sub, ..))
    {
        return None;
    }
    let folded = into_sum(scale, &rest)?;
    let mut best = ctx.candidate(folded)?;
    let as_good =
        |n: &Candidate| n.nmse <= c.nmse * 1.001 + 1e-15 && n.within_1pct >= c.within_1pct;
    if !as_good(&best) {
        return None;
    }
    // The fewest digits for each constant in turn.
    let mut e = best.expr.clone();
    for i in 0..constants(&e).len() {
        let k = constants(&e)[i];
        if k == 0.0 || !k.is_finite() {
            continue;
        }
        for digits in 1..=6 {
            let m = 10f64.powi(digits - 1 - k.abs().log10().floor() as i32);
            let short = (k * m).round() / m;
            if short == k {
                break;
            }
            let tried = with_constant(&e, i, short);
            if let Some(n) = ctx.candidate(tried.clone()).filter(as_good) {
                e = tried;
                best = n;
                break;
            }
        }
    }
    let best = ctx.candidate(e).filter(as_good).unwrap_or(best);
    (best.complexity < c.complexity).then_some(best)
}

/// `c` without the small constants added to its terms or to itself
/// (`0.01 * (subtotal - 0.02) * (100 - discount_pct) + 0.019`), which a
/// fit on rounded values leaves: `None` when it has none or fits worse
/// without them.
fn shifts_dropped(ctx: &Context<'_>, c: &Candidate) -> Option<Candidate> {
    let scale = ctx.target.iter().map(|y| y.abs()).fold(0.0, f64::max);
    let small = |k: f64| k.abs() <= SMALL_SHIFT * scale;
    fn strip(e: &Expr, small: &dyn Fn(f64) -> bool) -> Expr {
        match e {
            Expr::Binary(BinaryOp::Add | BinaryOp::Sub, x, k) if matches!(**k, Expr::Const(v) if small(v)) => {
                strip(x, small)
            }
            Expr::Binary(BinaryOp::Add, k, x) if matches!(**k, Expr::Const(v) if small(v)) => {
                strip(x, small)
            }
            Expr::Binary(op, a, b) => Expr::binary(*op, strip(a, small), strip(b, small)),
            Expr::Unary(op, a) => Expr::unary(*op, strip(a, small)),
            x => x.clone(),
        }
    }
    let stripped = strip(&c.expr, &small);
    if stripped == c.expr || matches!(stripped, Expr::Const(_)) {
        return None;
    }
    ctx.candidate(stripped).filter(|n| {
        n.nmse <= c.nmse * SHIFT_LOSS + 1e-15
            && n.within_1pct >= c.within_1pct
            && n.complexity < c.complexity
    })
}

/// Constants below this share of the largest target value are shifts a
/// fit may leave: see [`shifts_dropped`].
const SMALL_SHIFT: f64 = 1e-4;
/// How much worse, in mean squared error, a formula without its shifts
/// may fit.
const SHIFT_LOSS: f64 = 1.5;

/// `s * e` with `s` multiplied into the terms of the first sum with a
/// constant among the factors of `e`.
fn into_sum(s: f64, e: &Expr) -> Option<Expr> {
    fn has_const(e: &Expr) -> bool {
        match e {
            Expr::Binary(BinaryOp::Add | BinaryOp::Sub, a, b) => has_const(a) || has_const(b),
            Expr::Const(_) => true,
            Expr::Binary(BinaryOp::Mul, a, _) => matches!(**a, Expr::Const(_)),
            _ => false,
        }
    }
    fn distribute(s: f64, e: &Expr) -> Expr {
        match e {
            Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => {
                Expr::binary(*op, distribute(s, a), distribute(s, b))
            }
            Expr::Const(c) => Expr::Const(s * c),
            Expr::Binary(BinaryOp::Mul, a, x) if matches!(**a, Expr::Const(_)) => {
                let Expr::Const(c) = **a else { unreachable!() };
                Expr::binary(BinaryOp::Mul, Expr::Const(s * c), (**x).clone())
            }
            Expr::Unary(UnaryOp::Neg, a) => Expr::unary(UnaryOp::Neg, distribute(s, a)),
            x => Expr::binary(BinaryOp::Mul, Expr::Const(s), x.clone()),
        }
    }
    match e {
        Expr::Binary(BinaryOp::Add | BinaryOp::Sub, ..) if has_const(e) => Some(distribute(s, e)),
        Expr::Binary(BinaryOp::Mul, a, b) => into_sum(s, a)
            .map(|a| Expr::binary(BinaryOp::Mul, a, (**b).clone()))
            .or_else(|| into_sum(s, b).map(|b| Expr::binary(BinaryOp::Mul, (**a).clone(), b))),
        Expr::Binary(BinaryOp::Div, a, b) => {
            into_sum(s, a).map(|a| Expr::binary(BinaryOp::Div, a, (**b).clone()))
        }
        _ => None,
    }
}

/// The constants of `e`, in order.
fn constants(e: &Expr) -> Vec<f64> {
    fn walk(e: &Expr, out: &mut Vec<f64>) {
        match e {
            Expr::Const(c) => out.push(*c),
            Expr::Unary(_, a) => walk(a, out),
            Expr::Binary(_, a, b) => {
                walk(a, out);
                walk(b, out);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(e, &mut out);
    out
}

/// `e` with its `i`-th constant set to `v`.
fn with_constant(e: &Expr, i: usize, v: f64) -> Expr {
    fn walk(e: &Expr, i: usize, v: f64, seen: &mut usize) -> Expr {
        match e {
            Expr::Const(c) => {
                *seen += 1;
                Expr::Const(if *seen == i + 1 { v } else { *c })
            }
            Expr::Unary(op, a) => Expr::unary(*op, walk(a, i, v, seen)),
            Expr::Binary(op, a, b) => {
                let a = walk(a, i, v, seen);
                Expr::binary(*op, a, walk(b, i, v, seen))
            }
            x => x.clone(),
        }
    }
    walk(e, i, v, &mut 0)
}

pub(crate) fn factor_scale(e: &Expr) -> (f64, Expr) {
    factor_scale_within(e, 1e-4)
}

/// [`factor_scale`], with factors counted as the same within `tolerance`
/// (relative).
fn factor_scale_within(e: &Expr, tolerance: f64) -> (f64, Expr) {
    let same = |a: f64, b: f64| (a - b).abs() <= tolerance * a.abs().max(b.abs());
    let scaled = |s: f64, x: Expr| {
        if s == 1.0 {
            x
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(s), x)
        }
    };
    match e {
        Expr::Unary(UnaryOp::Neg, a) => {
            let (s, x) = factor_scale_within(a, tolerance);
            (-s, x)
        }
        Expr::Binary(BinaryOp::Mul, a, b) => match (&**a, &**b) {
            (Expr::Const(c), x) | (x, Expr::Const(c)) => {
                let (s, x) = factor_scale_within(x, tolerance);
                (c * s, x)
            }
            _ => {
                let ((sa, a), (sb, b)) = (
                    factor_scale_within(a, tolerance),
                    factor_scale_within(b, tolerance),
                );
                (sa * sb, Expr::binary(BinaryOp::Mul, a, b))
            }
        },
        Expr::Binary(BinaryOp::Div, a, b) => match (&**a, &**b) {
            (x, Expr::Const(c)) if *c != 0.0 => {
                let (s, x) = factor_scale_within(x, tolerance);
                (s / c, x)
            }
            (Expr::Const(c), x) => {
                let (s, x) = factor_scale_within(x, tolerance);
                (c / s, Expr::binary(BinaryOp::Div, Expr::Const(1.0), x))
            }
            _ => {
                let ((sa, a), (sb, b)) = (
                    factor_scale_within(a, tolerance),
                    factor_scale_within(b, tolerance),
                );
                (sa / sb, Expr::binary(BinaryOp::Div, a, b))
            }
        },
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => {
            let ((sa, a), (sb, b)) = (
                factor_scale_within(a, tolerance),
                factor_scale_within(b, tolerance),
            );
            if a.has_vars() && b.has_vars() && same(sa, sb) {
                (sa, Expr::binary(*op, a, b))
            } else if a.has_vars() && b.has_vars() && same(sa, -sb) {
                let flipped = if *op == BinaryOp::Add {
                    BinaryOp::Sub
                } else {
                    BinaryOp::Add
                };
                (sa, Expr::binary(flipped, a, b))
            } else {
                (1.0, Expr::binary(*op, scaled(sa, a), scaled(sb, b)))
            }
        }
        Expr::Unary(UnaryOp::Sqrt, a) => {
            let (s, x) = factor_scale_within(a, tolerance);
            if s > 0.0 {
                (s.sqrt(), Expr::unary(UnaryOp::Sqrt, x))
            } else {
                (1.0, Expr::unary(UnaryOp::Sqrt, scaled(s, x)))
            }
        }
        Expr::Unary(UnaryOp::Square, a) => {
            let (s, x) = factor_scale_within(a, tolerance);
            (s * s, Expr::unary(UnaryOp::Square, x))
        }
        Expr::Unary(op, a) => {
            let (s, x) = factor_scale_within(a, tolerance);
            (1.0, Expr::unary(*op, scaled(s, x)))
        }
        Expr::Binary(op, a, b) => {
            let ((sa, a), (sb, b)) = (
                factor_scale_within(a, tolerance),
                factor_scale_within(b, tolerance),
            );
            (1.0, Expr::binary(*op, scaled(sa, a), scaled(sb, b)))
        }
        Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => (1.0, e.clone()),
    }
}

/// `e` with each constant that looks fitted turned into a parameter, and the
/// constants' values in parameter order. Whole and half exponents and whole
/// numbers up to 10 define the shape and stay.
fn constants_as_params(e: &Expr) -> (Expr, Vec<f64>) {
    fn go(e: &Expr, values: &mut Vec<f64>) -> Expr {
        match e {
            Expr::Const(c) if c.fract() != 0.0 || c.abs() > 10.0 => {
                values.push(*c);
                Expr::Param(values.len() - 1)
            }
            Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
            Expr::Unary(op, a) => Expr::unary(*op, go(a, values)),
            Expr::Binary(BinaryOp::Pow, a, b) => {
                let exponent = match **b {
                    Expr::Const(c) if (2.0 * c).fract() != 0.0 => {
                        values.push(c);
                        Expr::Param(values.len() - 1)
                    }
                    _ => (**b).clone(),
                };
                Expr::binary(BinaryOp::Pow, go(a, values), exponent)
            }
            Expr::Binary(op, a, b) => {
                let a = go(a, values);
                let b = go(b, values);
                Expr::binary(*op, a, b)
            }
        }
    }
    let mut values = Vec::new();
    let shape = go(e, &mut values);
    (shape, values)
}

/// Fits the inner constants of every expression, in parallel when the
/// `parallel` feature is enabled.
fn fit_all(ctx: &Context<'_>, exprs: &[&Expr], stop: &crate::Stop) -> Vec<Option<Expr>> {
    let fit = |e: &&Expr| {
        if stop.is_stopped() {
            None
        } else {
            ctx.fit_inner(e)
        }
    };
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        exprs.par_iter().map(fit).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        exprs.iter().map(fit).collect()
    }
}

/// `c + g` and `c * g` are already tried as affine variants of `g`.
fn covered_by_affine(e: &Expr) -> bool {
    match e {
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Mul), _, _) => {
            let mut terms = Vec::new();
            chain_terms(*op, e, &mut terms);
            terms.iter().any(|t| matches!(t, Expr::Param(_)))
        }
        _ => false,
    }
}

fn chain_terms<'a>(op: BinaryOp, e: &'a Expr, out: &mut Vec<&'a Expr>) {
    match e {
        Expr::Binary(o, a, b) if *o == op => {
            chain_terms(op, a, out);
            chain_terms(op, b, out);
        }
        other => out.push(other),
    }
}

/// Data shared by every step of one search.
struct Context<'a> {
    inputs: &'a [Vec<f64>],
    target: &'a [f64],
    config: &'a SearchConfig,
    fit_inputs: Vec<Vec<f64>>,
    fit_target: Vec<f64>,
    /// Variance of the target (1 if the target is constant).
    scale: f64,
    /// Sums of squares below this are treated as zero.
    floor: f64,
    fit_opts: FitOptions,
    /// Variance of the noise on the target (0 when exact or unknown).
    noise: f64,
    /// Normalised error below which a formula is as good as exact: the
    /// exact tolerance, or the noise.
    tol: f64,
    /// Cost of one node in the score (see `set_noise`).
    parsimony: f64,
    /// Sum of the squares of the target's values.
    sum_of_squares: f64,
    /// On more than [`REFINE_ROWS`] rows, the rows the inner constants are
    /// refined on (empty: all of them).
    refine_inputs: Vec<Vec<f64>>,
    refine_target: Vec<f64>,
}

/// Rows the inner constants of a formula are refined on, at most: on more,
/// an evenly spread sample of them, which gives the same constants but for
/// digits the snapping to nice values drops.
const REFINE_ROWS: usize = 2000;

impl<'a> Context<'a> {
    fn new(inputs: &'a [Vec<f64>], target: &'a [f64], config: &'a SearchConfig) -> Self {
        let n = target.len();
        let mean = target.iter().sum::<f64>() / n as f64;
        let variance = target.iter().map(|y| (y - mean).powi(2)).sum::<f64>() / n as f64;
        let scale = if variance > 0.0 { variance } else { 1.0 };
        let rows = sample_rows(n, config.fit_rows);
        let fit_inputs = inputs
            .iter()
            .map(|c| rows.iter().map(|&i| c[i]).collect())
            .collect();
        let fit_target: Vec<f64> = rows.iter().map(|&i| target[i]).collect();
        let (refine_inputs, refine_target) = if n > REFINE_ROWS {
            let rows = sample_rows(n, REFINE_ROWS);
            (
                inputs
                    .iter()
                    .map(|c| rows.iter().map(|&i| c[i]).collect())
                    .collect(),
                rows.iter().map(|&i| target[i]).collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let fit_opts = FitOptions {
            good_enough: config.exact_tolerance * scale * fit_target.len() as f64,
            ..FitOptions::default()
        };
        Context {
            inputs,
            target,
            config,
            fit_inputs,
            fit_target,
            scale,
            floor: config.exact_tolerance * scale * n as f64,
            fit_opts,
            noise: 0.0,
            tol: config.exact_tolerance,
            parsimony: config.parsimony,
            sum_of_squares: target.iter().map(|y| y * y).sum(),
            refine_inputs,
            refine_target,
        }
        .with_noise(config.noise_variance.unwrap_or(0.0))
    }

    fn with_noise(mut self, noise: f64) -> Self {
        self.set_noise(noise);
        self
    }

    /// Takes `noise` as the variance of the noise on the target.
    fn set_noise(&mut self, noise: f64) {
        self.noise = noise.max(0.0);
        self.tol = self
            .config
            .exact_tolerance
            .max(NOISE_MARGIN * self.noise / self.scale);
        // Without noise, a formula that is not exact is an approximation,
        // and a fixed cost per node keeps approximations short. On noisy
        // data the error stops at the noise (the floor above), so smaller
        // gains in error are real and worth more nodes, the more rows
        // there are to show them, as in the Bayesian information criterion.
        self.parsimony = if self.noise > 0.0 {
            self.config.parsimony * (NOISY_ROWS / self.n() as f64).min(1.0)
        } else {
            self.config.parsimony
        };
    }

    /// Scores `c` again after the noise changed.
    fn rescore(&self, c: &mut Candidate) {
        c.score = c.nmse.max(self.tol).ln() + self.parsimony * c.complexity as f64;
        c.within_noise = c.nmse <= self.tol;
    }

    fn n(&self) -> usize {
        self.target.len()
    }

    fn sse_of(&self, pred: &[f64]) -> f64 {
        let mut s = 0.0;
        for (p, y) in pred.iter().zip(self.target) {
            let r = p - y;
            if !r.is_finite() {
                return f64::INFINITY;
            }
            s += r * r;
        }
        s
    }

    /// Whether replacing a fitted value (error `fitted`) by a rounder one
    /// (error `snapped`) is worth it. Uses the Bayesian information
    /// criterion: one fewer free number is worth `ln(n)` of log-likelihood.
    fn snap_ok(&self, snapped: f64, fitted: f64) -> bool {
        let n = self.n() as f64;
        let ratio = (snapped + self.floor) / (fitted + self.floor);
        ratio.is_finite() && n * ratio.ln() <= n.ln().max(1.0)
    }

    /// Returns the simplest nice value close to `x` that keeps the error
    /// (computed by `sse`) acceptable, or `x` itself.
    fn snap(&self, x: f64, sse: impl Fn(f64) -> f64) -> f64 {
        let fitted = sse(x);
        for v in nice_values_inline(x) {
            if self.snap_ok(sse(v), fitted) {
                return v;
            }
        }
        x
    }

    /// Residuals of `y - (a·g + b)` with the best `a`, `b` for given values `g`.
    /// Written into `out`; `false` when a value is not finite.
    fn projected_residuals(g: &[f64], y: &[f64], out: &mut Vec<f64>) -> bool {
        if g.iter().any(|v| !v.is_finite()) {
            return false;
        }
        let (a, b) = affine_fit(g, y).unwrap_or((0.0, y.iter().sum::<f64>() / y.len() as f64));
        out.clear();
        out.extend(g.iter().zip(y).map(|(g, y)| a * g + b - y));
        true
    }

    /// Fits the inner parameters of `e` (for example `k` in `exp(k·x)`),
    /// assuming an outer `a·e + b`, and returns `e` with them substituted.
    fn fit_inner(&self, e: &Expr) -> Option<Expr> {
        let m = e.num_params();
        if m == 0 {
            return Some(e.clone());
        }
        let (mut params, sub_sse) = fit_with_into(
            residuals_for(e, &self.fit_inputs, &self.fit_target),
            m,
            &self.fit_opts,
        )?;
        let mut sse = sub_sse;
        if self.fit_target.len() != self.n() {
            // Refine on all rows only if the formula looks promising.
            if sub_sse / self.fit_target.len() as f64 / self.scale > 0.5 {
                return None;
            }
            let full = self.refine_inputs.is_empty();
            let (inputs, target) = if full {
                (self.inputs, self.target)
            } else {
                (&self.refine_inputs[..], &self.refine_target[..])
            };
            let (p, s) = levenberg_marquardt_into(
                residuals_for(e, inputs, target),
                params,
                self.fit_opts.max_iterations,
            )?;
            params = p;
            sse = if full {
                s
            } else {
                sum_of_squares(&residuals_for(e, self.inputs, self.target), &params)
            };
        }
        let full = residuals_for(e, self.inputs, self.target);
        let sse_at = |p: &[f64]| sum_of_squares(&full, p);
        for i in 0..params.len() {
            for v in nice_values(params[i]) {
                let mut trial = params.clone();
                trial[i] = v;
                let s = sse_at(&trial);
                if self.snap_ok(s, sse) {
                    params = trial;
                    sse = s;
                    break;
                }
            }
        }
        // A constant that only scales the formula (`p` in `x / (p * c)`) is
        // the outer scale fitted again: nothing holds it, and it drifts to
        // any value (`34698 * x / (34728 * c)`). The outer scale is fitted
        // by `affine_variants`; leave it out here.
        let (_, core) = factor_scale(&e.substitute_params(&params));
        Some(canonicalize(&core))
    }

    /// Refits every fitted-looking constant of `e` (not exponents or small
    /// whole numbers) on all rows, starting from its current value, and
    /// snaps the results to nice values when that costs nothing.
    fn refit(&self, e: &Expr) -> Option<Expr> {
        // The outer scale and offset are fitted by `affine_variants`; inner
        // scales that multiply each other are merged into one.
        let (_, e) = factor_scale(&strip_offset(e));
        let (shape, start) = constants_as_params(&e);
        if start.is_empty() {
            return Some(canonicalize(&tidy(&e)));
        }
        let residuals = residuals_for(&shape, self.inputs, self.target);
        let (mut params, mut sse) = levenberg_marquardt_into(&residuals, start, 50)?;
        let sse_at = |p: &[f64]| sum_of_squares(&residuals, p);
        for i in 0..params.len() {
            for v in nice_values(params[i]) {
                let mut trial = params.clone();
                trial[i] = v;
                let s = sse_at(&trial);
                if self.snap_ok(s, sse) {
                    params = trial;
                    sse = s;
                    break;
                }
            }
        }
        Some(canonicalize(&tidy(&shape.substitute_params(&params))))
    }

    /// Candidates `g`, `a·g`, `g + b` and `a·g + b`, with `a` and `b` snapped.
    fn affine_variants(&self, g_expr: &Expr, front: &mut Front) -> Vec<Candidate> {
        match self.affine_values(g_expr) {
            Some((g, stats)) => self.affine_variants_of(g_expr, &g, &stats, front),
            None => Vec::new(),
        }
    }

    /// The values of `g_expr` on every row, with their [`AffineStats`].
    fn affine_values(&self, g_expr: &Expr) -> Option<(Vec<f64>, AffineStats)> {
        let g = g_expr.eval(self.inputs, &[], self.n());
        let stats = AffineStats::new(&g, self.target)?;
        Some((g, stats))
    }

    /// [`Context::affine_values`], or `None` as soon as the rows so far show
    /// that every variant `a·g + b` of `g_expr` is beaten by `front`, as
    /// [`Context::affine_variants_of`] would find on all rows: the best
    /// line through the first rows already misses by more than a simpler
    /// formula does on all of them.
    fn affine_values_unless_beaten(
        &self,
        g_expr: &Expr,
        front: &Front,
    ) -> Option<(Vec<f64>, AffineStats)> {
        let n = self.n();
        let program = crate::program::Program::compile(g_expr);
        let mut g = vec![0.0; n];
        let complexity = g_expr.complexity();
        // Slack for the rounding of the sums on all rows, which can make
        // their error look smaller than it is.
        let slack = 1e-12 * self.sum_of_squares;
        let bound = n as f64 * self.scale;
        // Co-moments of g and y on the rows so far (Welford).
        let (mut m, mut mg, mut my, mut cgg, mut cgy, mut cyy) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let mut start = 0;
        while start < n {
            let end = (start + PROBE_ROWS).min(n);
            program.eval_from(self.inputs, &[], start, &mut g[start..end]);
            for (&gv, &yv) in g[start..end].iter().zip(&self.target[start..end]) {
                if !gv.is_finite() {
                    // The sums on all rows are not finite either.
                    return None;
                }
                m += 1.0;
                let dg = gv - mg;
                mg += dg / m;
                let dy = yv - my;
                my += dy / m;
                cgg += dg * (gv - mg);
                cyy += dy * (yv - my);
                cgy += dg * (yv - my);
            }
            let least = if cgg > 0.0 {
                cyy - cgy * cgy / cgg
            } else {
                cyy
            };
            let nmse = (least * (1.0 - 1e-9) - slack).max(0.0) / bound;
            if end < n && front.is_dominated(complexity, nmse) {
                return None;
            }
            start = end;
        }
        let stats = AffineStats::new(&g, self.target)?;
        Some((g, stats))
    }

    /// [`Context::affine_values`] of each of `exprs` not yet beaten by an
    /// exact formula of `front`, on all cores when there are several; the
    /// others are `None`.
    #[allow(clippy::type_complexity)]
    fn values_of(&self, exprs: &[&Expr], front: &Front) -> Vec<Option<(Vec<f64>, AffineStats)>> {
        let one = |e: &&Expr| {
            if front.exact_below(e.complexity()) {
                None
            } else if exprs.len() > 1 {
                self.affine_values_unless_beaten(e, front)
            } else {
                self.affine_values(e)
            }
        };
        #[cfg(feature = "parallel")]
        if exprs.len() > 1 {
            use rayon::prelude::*;
            return exprs.par_iter().map(one).collect();
        }
        exprs.iter().map(one).collect()
    }

    /// [`Context::affine_variants`] given the values `g` of `g_expr`.
    fn affine_variants_of(
        &self,
        g_expr: &Expr,
        g: &[f64],
        stats: &AffineStats,
        front: &mut Front,
    ) -> Vec<Candidate> {
        let mut params = vec![(1.0, 0.0)];
        if let Some(a) = stats.best_scale() {
            params.push((self.snap(a, |a| stats.sse(a, 0.0)), 0.0));
        }
        let b = self.snap(stats.best_offset(1.0), |b| stats.sse(1.0, b));
        params.push((1.0, b));
        if let Some((a, _)) = stats.best_affine() {
            let a = self.snap(a, |a| stats.sse(a, stats.best_offset(a)));
            let b = self.snap(stats.best_offset(a), |b| stats.sse(a, b));
            params.push((a, b));
        }
        let base = g_expr.complexity();
        // With known units, `g` alone or `g + b` must already have the
        // target's dimension; otherwise the scale `a` carries the units.
        let dims_match = match (&self.config.input_dims, self.config.target_dim) {
            (Some(vars), Some(target)) => match dimension_of(g_expr, vars) {
                Dimension::Known(d) => Some(d == target),
                Dimension::Any => None,
                Dimension::Invalid => return Vec::new(),
            },
            _ => None,
        };
        let mut out = Vec::new();
        for (a, b) in params {
            let unit_cost = match dims_match {
                Some(false) if a == 1.0 => continue,
                Some(false) => self.config.unit_constant_cost,
                _ => 0,
            };
            // Cheap upper bound on the complexity of `a·g + b`, used to skip
            // building formulas that a simpler, better one already beats.
            let mut complexity = base + unit_cost;
            if a != 1.0 {
                complexity += 1 + constant_complexity(a);
            }
            if b != 0.0 {
                complexity += 1 + constant_complexity(b);
            }
            let nmse = stats.sse(a, b) / self.n() as f64 / self.scale;
            if front.is_dominated(complexity, nmse) {
                continue;
            }
            if let Some(mut c) = self.score(build(g_expr, a, b), g, a, b) {
                if unit_cost > 0 {
                    c.complexity += unit_cost;
                    c.score += self.parsimony * unit_cost as f64;
                }
                front.insert(c.complexity, c.nmse);
                out.push(c);
            }
        }
        out
    }

    /// Scores `a·g + b` given the values `g` of the inner formula.
    fn score(&self, expr: Expr, g: &[f64], a: f64, b: f64) -> Option<Candidate> {
        let mut sum_sq = 0.0;
        let mut max_abs = 0.0f64;
        let mut within = 0usize;
        for (g, y) in g.iter().zip(self.target) {
            let r = a * g + b - y;
            sum_sq += r * r;
            max_abs = max_abs.max(r.abs());
            within += usize::from(r.abs() <= 0.01 * y.abs());
        }
        if !sum_sq.is_finite() {
            return None;
        }
        Some(self.make_candidate(expr, sum_sq, max_abs, within))
    }

    fn make_candidate(&self, expr: Expr, sum_sq: f64, max_abs: f64, within: usize) -> Candidate {
        let mse = sum_sq / self.n() as f64;
        let nmse = mse / self.scale;
        let complexity = expr.complexity();
        let tol = self.config.exact_tolerance;
        Candidate {
            within_noise: nmse <= self.tol,
            expr,
            complexity,
            mse,
            nmse,
            r2: 1.0 - nmse,
            max_abs_error: max_abs,
            score: nmse.max(self.tol).ln() + self.parsimony * complexity as f64,
            exact: nmse <= tol,
            within_1pct: within as f64 / self.n() as f64,
        }
    }

    /// Scores a parameter-free formula on all rows.
    fn candidate(&self, expr: Expr) -> Option<Candidate> {
        let pred = expr.eval(self.inputs, &[], self.n());
        let mut sum_sq = 0.0;
        let mut max_abs = 0.0f64;
        let mut within = 0usize;
        for (p, y) in pred.iter().zip(self.target) {
            let r = p - y;
            sum_sq += r * r;
            max_abs = max_abs.max(r.abs());
            within += usize::from(r.abs() <= 0.01 * y.abs());
        }
        sum_sq
            .is_finite()
            .then(|| self.make_candidate(expr, sum_sq, max_abs, within))
    }
}

/// A formula whose mean squared error is within this factor of the noise
/// variance is as good as exact: the noise measured is the sum of the noise
/// and part of the model's error, and is measured on 500 rows at most.
pub(crate) const NOISE_MARGIN: f64 = 1.25;
/// When the noise was not measured, a formula left with at most this share
/// of the target's variance is taken to miss by the noise (see
/// [`search`]).
const NOISE_FROM_BEST: f64 = 1e-2;
/// On noisy data, the cost of a node is the usual one times this many rows
/// over the number of rows (when there are more).
const NOISY_ROWS: f64 = 50.0;

/// Best error seen so far for each complexity, to discard dominated
/// candidates early.
struct Front {
    best: std::collections::BTreeMap<usize, f64>,
    tolerance: f64,
}

impl Front {
    fn new(tolerance: f64) -> Self {
        Front {
            best: std::collections::BTreeMap::new(),
            tolerance,
        }
    }

    /// Whether some formula at most this complex is at least this accurate.
    fn is_dominated(&self, complexity: usize, nmse: f64) -> bool {
        let err = nmse.max(self.tolerance);
        self.best
            .range(..=complexity)
            .any(|(_, &best)| best <= err * (1.0 - 1e-9))
    }

    /// Whether a formula simpler than `complexity` is already within the
    /// noise: nothing of this complexity can beat it.
    fn exact_below(&self, complexity: usize) -> bool {
        self.best
            .range(..complexity)
            .any(|(_, &best)| best <= self.tolerance)
    }

    fn insert(&mut self, complexity: usize, nmse: f64) {
        let err = nmse.max(self.tolerance);
        let entry = self.best.entry(complexity).or_insert(f64::INFINITY);
        if err < *entry {
            *entry = err;
        }
    }
}

/// Rows from which the formulas without inner constants are evaluated a
/// batch at a time on all cores.
const PARALLEL_PLAIN_ROWS: usize = 1000;

/// Rows evaluated at a time before checking that a formula can still beat
/// the simpler ones found.
const PROBE_ROWS: usize = 256;

/// Sums that give the error of `a·g + b` for any `a`, `b` in constant time.
struct AffineStats {
    n: f64,
    sg: f64,
    sy: f64,
    sgg: f64,
    sgy: f64,
    syy: f64,
}

impl AffineStats {
    fn new(g: &[f64], y: &[f64]) -> Option<Self> {
        let mut s = AffineStats {
            n: g.len() as f64,
            sg: 0.0,
            sy: 0.0,
            sgg: 0.0,
            sgy: 0.0,
            syy: 0.0,
        };
        for (g, y) in g.iter().zip(y) {
            s.sg += g;
            s.sy += y;
            s.sgg += g * g;
            s.sgy += g * y;
            s.syy += y * y;
        }
        [s.sg, s.sgg, s.sgy]
            .iter()
            .all(|v| v.is_finite())
            .then_some(s)
    }

    /// Sum of squared residuals of `a·g + b`. Clamped at 0 because the
    /// expanded formula can go slightly negative through rounding.
    fn sse(&self, a: f64, b: f64) -> f64 {
        let v = self.syy - 2.0 * a * self.sgy - 2.0 * b * self.sy
            + a * a * self.sgg
            + 2.0 * a * b * self.sg
            + self.n * b * b;
        v.max(0.0)
    }

    fn best_scale(&self) -> Option<f64> {
        let a = self.sgy / self.sgg;
        (self.sgg > 0.0 && a.is_finite()).then_some(a)
    }

    fn best_offset(&self, a: f64) -> f64 {
        (self.sy - a * self.sg) / self.n
    }

    fn best_affine(&self) -> Option<(f64, f64)> {
        let var_g = self.sgg - self.sg * self.sg / self.n;
        if var_g.is_nan() || var_g <= 1e-12 * self.sgg.abs() {
            return None;
        }
        let a = (self.sgy - self.sg * self.sy / self.n) / var_g;
        a.is_finite().then(|| (a, self.best_offset(a)))
    }
}

/// Residual function for fitting the inner parameters of `e` on `cols`, `y`.
fn residuals_for<'e>(
    e: &'e Expr,
    cols: &'e [Vec<f64>],
    y: &'e [f64],
) -> impl Fn(&[f64], &mut Vec<f64>) -> bool + 'e {
    let program = crate::program::Program::compile(e);
    let values = std::cell::RefCell::new(Vec::new());
    move |p: &[f64], out: &mut Vec<f64>| {
        let mut values = values.borrow_mut();
        program.eval_reusing(cols, p, y.len(), &mut values);
        Context::projected_residuals(&values, y, out)
    }
}

/// The sum of squares of `residuals` at `p`, infinite when they can't be
/// computed.
fn sum_of_squares(residuals: &impl Fn(&[f64], &mut Vec<f64>) -> bool, p: &[f64]) -> f64 {
    let mut r = Vec::new();
    if residuals(p, &mut r) {
        r.iter().map(|x| x * x).sum()
    } else {
        f64::INFINITY
    }
}

/// The search over the dimensionless groups of the inputs and the target
/// (see [`crate::units::dimensionless_groups`]), its formulas written back
/// in the columns: `target = f(π_1, …) / Π x_i^e_i` (#69). Only when there
/// are fewer groups than inputs, and at least one.
fn pi_search(
    ctx: &Context<'_>,
    dims: &[Dim],
    target_dim: Dim,
    front: &mut Front,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    let Some(groups) = crate::units::dimensionless_groups(dims, target_dim) else {
        return out;
    };
    let m = groups.groups.len();
    if m == 0 || m >= ctx.inputs.len() {
        return out;
    }
    let n = ctx.n();
    let group_exprs: Vec<Expr> = groups.groups.iter().map(|g| monomial(g)).collect();
    let target_scale = monomial(&groups.target_exponents);
    let columns: Vec<Vec<f64>> = group_exprs
        .iter()
        .map(|g| g.eval(ctx.inputs, &[], n))
        .collect();
    let scale = target_scale.eval(ctx.inputs, &[], n);
    let pi_target: Vec<f64> = ctx.target.iter().zip(&scale).map(|(y, s)| y * s).collect();
    if columns
        .iter()
        .chain([&pi_target])
        .any(|c| c.iter().any(|v| !v.is_finite()))
    {
        return out;
    }
    let mut sub = ctx.config.clone();
    sub.input_dims = None;
    sub.target_dim = None;
    sub.relative = spans_orders_of_magnitude(&pi_target);
    let Ok(found) = search(&columns, &pi_target, &sub) else {
        return out;
    };
    for c in found {
        let in_columns = Expr::binary(
            BinaryOp::Div,
            substitute_vars(&c.expr, &group_exprs),
            target_scale.clone(),
        );
        let e = canonicalize(&tidy(&in_columns));
        if let Some(e) = ctx.refit(&e) {
            out.extend(ctx.affine_variants(&e, front));
        }
    }
    out
}

/// `Π x_i^exponents[i]`, as a quotient of the inputs with positive and
/// negative exponents.
fn monomial(exponents: &[f64]) -> Expr {
    let power = |i: usize, e: f64| {
        if e == 1.0 {
            Expr::Var(i)
        } else if e == 0.5 {
            Expr::unary(UnaryOp::Sqrt, Expr::Var(i))
        } else if e == 2.0 {
            Expr::unary(UnaryOp::Square, Expr::Var(i))
        } else {
            Expr::binary(BinaryOp::Pow, Expr::Var(i), Expr::Const(e))
        }
    };
    let product = |sign: f64| {
        exponents
            .iter()
            .enumerate()
            .filter(|(_, &e)| e * sign > 0.0)
            .map(|(i, &e)| power(i, e * sign))
            .reduce(|a, b| Expr::binary(BinaryOp::Mul, a, b))
    };
    match (product(1.0), product(-1.0)) {
        (Some(num), Some(den)) => Expr::binary(BinaryOp::Div, num, den),
        (Some(num), None) => num,
        (None, Some(den)) => Expr::binary(BinaryOp::Div, Expr::Const(1.0), den),
        (None, None) => Expr::Const(1.0),
    }
}

/// `e` with each variable `j` replaced by `with[j]`.
fn substitute_vars(e: &Expr, with: &[Expr]) -> Expr {
    match e {
        Expr::Var(j) => with[*j].clone(),
        Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => Expr::unary(*op, substitute_vars(a, with)),
        Expr::Binary(op, a, b) => {
            Expr::binary(*op, substitute_vars(a, with), substitute_vars(b, with))
        }
    }
}

/// Formulas the local search starts from, the best scored first.
const LOCAL_SEEDS: usize = 4;
/// Rounds of the local search: the best formulas of one round are the
/// starting points of the next.
const LOCAL_ROUNDS: usize = 3;
/// Fits the local search may do in all (each on the fit rows).
const LOCAL_FITS: usize = 4000;
/// The largest formula (in nodes) the local search builds.
const LOCAL_MAX_SIZE: usize = 17;
/// The most fitted constants inside a formula of the local search.
const LOCAL_MAX_PARAMS: usize = 4;

/// Iterated local search around the best formulas found (#182).
///
/// The enumeration stops at `max_size` nodes, so a formula a step or two
/// longer than the best one found (`exp(-x^2 / 2) / s` when
/// `exp(-x^2 / 2)` is found) is never tried. This takes the best
/// candidates, builds every formula one change away from each:
///
/// - another operator in place of one (`sin` for `cos`, `/` for `*`),
/// - a part wrapped in a function, or a function dropped,
/// - a part multiplied, divided, added to or taken from an input,
/// - a part times, plus or to the power of a new constant,
/// - one input in place of another,
///
/// fits their constants on the fit rows (starting from the values they
/// had), and refits on all rows those that beat where they started. The
/// best of a round are the starting points of the next. Deterministic:
/// the neighbours come in a fixed order and the work is counted in fits,
/// not seconds.
fn local_search(
    ctx: &Context<'_>,
    candidates: &[Candidate],
    front: &mut Front,
    stop: &crate::Stop,
) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut seeds: Vec<&Candidate> = candidates.iter().filter(|c| c.expr.has_vars()).collect();
    seeds.sort_by(|a, b| {
        a.score
            .total_cmp(&b.score)
            .then(a.complexity.cmp(&b.complexity))
    });
    let mut seen: std::collections::HashSet<u128> = std::collections::HashSet::new();
    let mut starts: Vec<Expr> = Vec::new();
    for c in seeds {
        let (_, inner) = factor_scale(&strip_offset(&c.expr));
        if seen.insert(crate::simplify::structural_hash(&canonicalize(&inner))) {
            starts.push(inner);
        }
        if starts.len() >= LOCAL_SEEDS {
            break;
        }
    }
    let Some(best_start) = candidates.iter().map(|c| c.score).min_by(f64::total_cmp) else {
        return found;
    };
    let mut best_score = best_start;
    let mut fits = 0usize;
    let n_vars = ctx.inputs.len();
    let unary = &ctx.config.unary_ops;
    let binary: Vec<BinaryOp> = ctx
        .config
        .binary_ops
        .iter()
        .copied()
        .filter(|op| BinaryOp::ALL.contains(op))
        .collect();
    let fit_n = ctx.fit_target.len() as f64;
    for _ in 0..LOCAL_ROUNDS {
        let mut improved: Vec<(f64, Expr)> = Vec::new();
        for start in &starts {
            let (shape, values) = constants_as_params(start);
            for (neighbour, extra) in neighbours(&shape, values.len(), n_vars, unary, &binary) {
                if fits >= LOCAL_FITS || stop.is_stopped() {
                    break;
                }
                if neighbour.size() > LOCAL_MAX_SIZE
                    || neighbour.num_params() > LOCAL_MAX_PARAMS
                    || !neighbour.has_vars()
                {
                    continue;
                }
                if let Some(dims) = &ctx.config.input_dims {
                    if dimension_of(&neighbour, dims) == Dimension::Invalid {
                        continue;
                    }
                }
                if !seen.insert(crate::simplify::structural_hash(&canonicalize(&neighbour))) {
                    continue;
                }
                let mut p = values.clone();
                p.extend(std::iter::repeat_n(1.0, extra));
                fits += 1;
                let residuals = residuals_for(&neighbour, &ctx.fit_inputs, &ctx.fit_target);
                let Some((p, sse)) = levenberg_marquardt_into(&residuals, p, 30) else {
                    continue;
                };
                // Worth all rows only if it would beat the best score so
                // far on the fit rows, before paying for its length.
                let nmse = sse / fit_n / ctx.scale;
                let complexity = neighbour.complexity();
                let rough = nmse.max(ctx.tol).ln() + ctx.parsimony * complexity as f64;
                if rough.is_nan() || rough >= best_score {
                    continue;
                }
                let Some(e) = ctx.refit(&neighbour.substitute_params(&p)) else {
                    continue;
                };
                for c in ctx.affine_variants(&e, front) {
                    if c.score < best_score {
                        best_score = c.score;
                    }
                    improved.push((c.score, e.clone()));
                    found.push(c);
                }
            }
        }
        if found.iter().any(|c| c.within_noise) || improved.is_empty() {
            break;
        }
        improved.sort_by(|a, b| a.0.total_cmp(&b.0));
        starts.clear();
        for (_, e) in improved {
            let (_, inner) = factor_scale(&strip_offset(&e));
            if !starts.contains(&inner) {
                starts.push(inner);
            }
            if starts.len() >= LOCAL_SEEDS {
                break;
            }
        }
    }
    found
}

/// The formulas one change away from `shape` (see [`local_search`]), each
/// with how many new constants it adds; they are numbered after the
/// `params` that `shape` has.
fn neighbours(
    shape: &Expr,
    params: usize,
    n_vars: usize,
    unary: &[UnaryOp],
    binary: &[BinaryOp],
) -> Vec<(Expr, usize)> {
    let mut out = Vec::new();
    let mut at = |path: &[usize], node: &Expr| {
        let mut put = |replacement: Expr, extra: usize| {
            out.push((replace_at(shape, path, replacement), extra));
        };
        let new_param = Expr::Param(params);
        // Another operator, or none.
        match node {
            Expr::Unary(op, child) => {
                put((**child).clone(), 0);
                for &u in unary {
                    if u != *op {
                        put(Expr::unary(u, (**child).clone()), 0);
                    }
                }
            }
            Expr::Binary(op, a, b) => {
                for &o in binary {
                    if o != *op
                        && (o != BinaryOp::Pow || matches!(**b, Expr::Param(_) | Expr::Const(_)))
                    {
                        put(Expr::binary(o, (**a).clone(), (**b).clone()), 0);
                    }
                }
            }
            Expr::Var(i) => {
                for j in (0..n_vars).filter(|j| j != i) {
                    put(Expr::Var(j), 0);
                }
            }
            Expr::Const(_) | Expr::Param(_) => {}
        }
        // Wrapped in a function.
        for &u in unary {
            put(Expr::unary(u, node.clone()), 0);
        }
        // Combined with an input.
        for j in 0..n_vars {
            for op in [BinaryOp::Mul, BinaryOp::Div, BinaryOp::Add, BinaryOp::Sub] {
                if binary.contains(&op) {
                    put(Expr::binary(op, node.clone(), Expr::Var(j)), 0);
                    if !op.is_commutative() {
                        put(Expr::binary(op, Expr::Var(j), node.clone()), 0);
                    }
                }
            }
        }
        // Combined with a new constant.
        if !matches!(node, Expr::Const(_) | Expr::Param(_)) {
            for op in [BinaryOp::Mul, BinaryOp::Add, BinaryOp::Pow] {
                if binary.contains(&op) {
                    put(Expr::binary(op, node.clone(), new_param.clone()), 1);
                }
            }
        }
    };
    visit(shape, &mut Vec::new(), &mut at);
    out
}

/// Calls `f` on every node of `e` with its path (the child taken at each
/// level: 0 for the only or left child, 1 for the right).
fn visit(e: &Expr, path: &mut Vec<usize>, f: &mut impl FnMut(&[usize], &Expr)) {
    f(path, e);
    match e {
        Expr::Unary(_, a) => {
            path.push(0);
            visit(a, path, f);
            path.pop();
        }
        Expr::Binary(_, a, b) => {
            path.push(0);
            visit(a, path, f);
            path.pop();
            path.push(1);
            visit(b, path, f);
            path.pop();
        }
        _ => {}
    }
}

/// `e` with the node at `path` replaced by `with`.
fn replace_at(e: &Expr, path: &[usize], with: Expr) -> Expr {
    let Some((&first, rest)) = path.split_first() else {
        return with;
    };
    match e {
        Expr::Unary(op, a) => Expr::unary(*op, replace_at(a, rest, with)),
        Expr::Binary(op, a, b) if first == 0 => {
            Expr::binary(*op, replace_at(a, rest, with), (**b).clone())
        }
        Expr::Binary(op, a, b) => Expr::binary(*op, (**a).clone(), replace_at(b, rest, with)),
        _ => with,
    }
}

/// `a·g + b`, leaving out `a` when it is 1 and `b` when it is 0.
fn build(g: &Expr, a: f64, b: f64) -> Expr {
    let mut e = g.clone();
    if a != 1.0 {
        e = Expr::binary(BinaryOp::Mul, Expr::Const(a), e);
    }
    if b != 0.0 {
        e = Expr::binary(BinaryOp::Add, e, Expr::Const(b));
    }
    canonicalize(&e)
}

fn validate(inputs: &[Vec<f64>], target: &[f64]) -> Result<(), Error> {
    if target.is_empty() {
        return Err(Error::EmptyData);
    }
    if inputs.is_empty() {
        return Err(Error::NoInputs);
    }
    for (column, c) in inputs.iter().enumerate() {
        if c.len() != target.len() {
            return Err(Error::LengthMismatch {
                column,
                expected: target.len(),
                found: c.len(),
            });
        }
        if let Some(row) = c.iter().position(|v| !v.is_finite()) {
            return Err(Error::NonFinite {
                column: Some(column),
                row,
            });
        }
    }
    if let Some(row) = target.iter().position(|v| !v.is_finite()) {
        return Err(Error::NonFinite { column: None, row });
    }
    Ok(())
}

/// Evenly spaced row indices, at most `max` of them.
fn sample_rows(n: usize, max: usize) -> Vec<usize> {
    if n <= max || max == 0 {
        return (0..n).collect();
    }
    (0..max).map(|i| i * n / max).collect()
}

/// Keeps, for each complexity, the most accurate formula, and drops any
/// formula that is not more accurate than a simpler one. Errors below
/// `tolerance` count as equal, so nothing more complex than the simplest
/// exact formula survives.
fn pareto_front(mut candidates: Vec<Candidate>, tolerance: f64) -> Vec<Candidate> {
    candidates.sort_by(|a, b| {
        a.complexity
            .cmp(&b.complexity)
            .then(a.nmse.total_cmp(&b.nmse))
    });
    let mut front = Vec::new();
    let mut best = f64::INFINITY;
    for c in candidates {
        let err = c.nmse.max(tolerance);
        if err < best * (1.0 - 1e-9) {
            best = err;
            front.push(c);
        }
    }
    front
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kepler's third law on made-up planets: `period = 365.25 * a^1.5 /
    /// sqrt(m)` measured within 0.5 %, with periods from days to centuries
    /// and one row in ten a catalogue error (off by a factor of 2 to 10).
    fn kepler() -> (Vec<Vec<f64>>, Vec<f64>) {
        let mut state = 12345u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let (mut a, mut m, mut p) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..300 {
            let axis = 10f64.powf(-2.0 + 3.5 * next());
            let mass = 0.2 + 2.0 * next();
            let noise = 1.0 + 0.01 * (next() - 0.5);
            let mut period = 365.25 * axis.powf(1.5) / mass.sqrt() * noise;
            if i % 10 == 3 {
                period *= 2.0 + 8.0 * next();
            }
            a.push(axis);
            m.push(mass);
            p.push(period);
        }
        (vec![a, m], p)
    }

    #[test]
    fn robust_power_law_ignores_outliers() {
        let (x, y) = kepler();
        let e = robust_power_law(&x, &y).expect("a power law");
        let names = ["a".to_string(), "m".to_string()];
        let text = e.display_with(&names).to_string();
        assert!(text.ends_with("* a^1.5 / sqrt(m)"), "{text}");
        let pred = e.eval(&x, &[], y.len());
        assert!(share_within_1pct(&pred, &y) >= 0.85, "{text}");
    }

    #[test]
    fn local_search_reaches_a_formula_one_step_past_the_enumeration() {
        // `x0 * exp(-x1)` has 5 nodes; with formulas of 3 at most the
        // enumeration stops at `exp(-x1)`.
        let x0: Vec<f64> = (0..60).map(|i| 1.0 + f64::from((i * 7) % 13)).collect();
        let x1: Vec<f64> = (0..60).map(|i| 0.05 * f64::from(i)).collect();
        let y: Vec<f64> = x0.iter().zip(&x1).map(|(a, b)| a * (-b).exp()).collect();
        let inputs = vec![x0, x1];
        let config = SearchConfig {
            max_size: 3,
            max_params: 0,
            decompose: false,
            ..SearchConfig::default()
        };
        let plain = search(&inputs, &y, &config).unwrap();
        assert!(!plain.iter().any(|c| c.exact), "{}", plain[0].expr);
        let local = SearchConfig {
            local_search: true,
            ..config
        };
        let found = search(&inputs, &y, &local).unwrap();
        let shown: Vec<String> = found.iter().map(|c| c.expr.to_string()).collect();
        assert!(found[0].exact, "{shown:?}");
        assert_eq!(found[0].expr.vars(), vec![0, 1], "{shown:?}");
    }

    #[test]
    fn noisy_waves_are_found_by_the_sparse_searches() {
        // y = 2 * U * (1 - cos(k * d)) plus noise of 1 % of its RMS: the
        // noise is too small for the smooth model to measure, and the
        // rows never match within their rounding.
        let n = 400;
        let u: Vec<f64> = (0..n)
            .map(|i| 1.0 + 0.01 * f64::from((i * 37) % 400))
            .collect();
        let k: Vec<f64> = (0..n)
            .map(|i| 1.0 + 0.01 * f64::from((i * 53) % 397))
            .collect();
        let d: Vec<f64> = (0..n)
            .map(|i| 1.0 + 0.01 * f64::from((i * 29) % 389))
            .collect();
        let clean: Vec<f64> = (0..n as usize)
            .map(|i| 2.0 * u[i] * (1.0 - (k[i] * d[i]).cos()))
            .collect();
        let rms = (clean.iter().map(|y| y * y).sum::<f64>() / f64::from(n)).sqrt();
        let y: Vec<f64> = clean
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.01 * rms * (((i * 7919) % 1000) as f64 / 500.0 - 1.0))
            .collect();
        let inputs = vec![u, k, d];
        let config = SearchConfig {
            max_size: 5,
            local_search: true,
            ..SearchConfig::default()
        };
        let found = search(&inputs, &y, &config).unwrap();
        let shown: Vec<String> = found.iter().map(|c| c.expr.to_string()).collect();
        assert!(found[0].r2 > 0.999, "{shown:?}");
        assert_eq!(found[0].expr.vars(), vec![0, 1, 2], "{shown:?}");
    }

    #[test]
    fn a_wave_of_unknown_frequency_with_noise_comes_first() {
        // y = sin(2 * π * e * t / h)^2 plus noise of 1 % of its RMS
        // (SRBench III_8_54, #225): the frequency 4 * π of the wave is
        // found by a scan of frequencies, and the noise the smooth model
        // can't measure no longer puts a constant first.
        let n = 400usize;
        let at = |i: usize, k: usize, lo: f64, hi: f64| {
            lo + (hi - lo) * (((i * k) % 997) as f64 / 997.0)
        };
        let e: Vec<f64> = (0..n).map(|i| at(i, 37, 1.0, 2.0)).collect();
        let t: Vec<f64> = (0..n).map(|i| at(i, 53, 1.0, 2.0)).collect();
        let h: Vec<f64> = (0..n).map(|i| at(i, 29, 1.0, 4.0)).collect();
        let clean: Vec<f64> = (0..n)
            .map(|i| {
                (2.0 * std::f64::consts::PI * e[i] * t[i] / h[i])
                    .sin()
                    .powi(2)
            })
            .collect();
        let rms = (clean.iter().map(|y| y * y).sum::<f64>() / n as f64).sqrt();
        let y: Vec<f64> = clean
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.01 * rms * (((i * 7919) % 1000) as f64 / 500.0 - 1.0))
            .collect();
        let inputs = vec![e, t, h];
        let config = SearchConfig {
            max_size: 5,
            local_search: true,
            ..SearchConfig::default()
        };
        let found = search(&inputs, &y, &config).unwrap();
        let shown: Vec<String> = found.iter().map(|c| c.expr.to_string()).collect();
        assert!(found[0].r2 > 0.999, "{shown:?}");
        assert_eq!(found[0].expr.vars(), vec![0, 1, 2], "{shown:?}");
    }

    #[test]
    fn a_product_of_powers_with_noise_across_zero() {
        // y = q^2 * a^2 / c^3 / 20 plus noise of 1 % of its RMS: the
        // smallest values turn negative, which a fit in log space can't
        // take.
        let n = 400usize;
        let at = |i: usize, k: usize| 1.0 + 4.0 * (((i * k) % 997) as f64 / 997.0);
        let q: Vec<f64> = (0..n).map(|i| at(i, 37)).collect();
        let a: Vec<f64> = (0..n).map(|i| at(i, 53)).collect();
        let c: Vec<f64> = (0..n).map(|i| at(i, 29)).collect();
        let clean: Vec<f64> = (0..n)
            .map(|i| q[i].powi(2) * a[i].powi(2) / c[i].powi(3) / 20.0)
            .collect();
        let rms = (clean.iter().map(|y| y * y).sum::<f64>() / n as f64).sqrt();
        let y: Vec<f64> = clean
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.01 * rms * (((i * 7919) % 1000) as f64 / 500.0 - 1.0))
            .collect();
        assert!(y.iter().any(|&v| v < 0.0));
        let inputs = vec![q, a, c];
        assert!(power_law(&inputs, &y, false).is_none());
        let found = power_law(&inputs, &y, true).expect("a product of powers");
        assert_eq!(found.vars(), vec![0, 1, 2], "{found}");
        assert_eq!(found.to_string(), "x0^2 * x1^2 / x2^3", "{found}");
    }

    #[test]
    fn a_constant_that_only_scales_is_left_to_the_outer_scale() {
        // y = x0 / x1, measured to 0.5 %. In `p0 * x0 / (p1 * x1)` only
        // the ratio of the two constants is held by the data, and fitted
        // together they drift to any size (`34698 * x0 / (34728 * x1)`).
        let n = 200usize;
        let x0: Vec<f64> = (0..n)
            .map(|i| 1.0 + ((i * 37) % 97) as f64 / 10.0)
            .collect();
        let x1: Vec<f64> = (0..n)
            .map(|i| 1.0 + ((i * 53) % 89) as f64 / 10.0)
            .collect();
        let y: Vec<f64> = (0..n)
            .map(|i| x0[i] / x1[i] * (1.0 + 0.005 * (((i * 7919) % 1000) as f64 / 500.0 - 1.0)))
            .collect();
        let inputs = [x0, x1];
        let config = SearchConfig::default();
        let ctx = Context::new(&inputs, &y, &config);
        let times = |a, b| Expr::binary(BinaryOp::Mul, a, b);
        let shape = Expr::binary(
            BinaryOp::Div,
            times(Expr::Param(0), Expr::Var(0)),
            times(Expr::Param(1), Expr::Var(1)),
        );
        let fitted = ctx.fit_inner(&shape).unwrap();
        let (scale, _) = factor_scale(&fitted);
        assert_eq!(scale, 1.0, "{fitted}");
    }

    #[test]
    fn units_reduce_the_search_to_dimensionless_groups() {
        // A pendulum's period: T = 2 * pi * sqrt(L / g) * (1 + theta^2 / 16),
        // with a mass that plays no part. Four inputs, but one group
        // (theta) besides T * sqrt(g / L): too long to enumerate, short in
        // the groups.
        use crate::units::Dim;
        let n = 120;
        let l: Vec<f64> = (0..n)
            .map(|i| 0.1 + 0.04 * f64::from((i * 37) % 120))
            .collect();
        let g: Vec<f64> = (0..n)
            .map(|i| 1.0 + 0.2 * f64::from((i * 53) % 113))
            .collect();
        let theta: Vec<f64> = (0..n)
            .map(|i| 0.05 + 0.008 * f64::from((i * 29) % 119))
            .collect();
        let mass: Vec<f64> = (0..n)
            .map(|i| 0.1 + 0.1 * f64::from((i * 17) % 97))
            .collect();
        let t: Vec<f64> = (0..n as usize)
            .map(|i| {
                2.0 * std::f64::consts::PI
                    * (l[i] / g[i]).sqrt()
                    * (1.0 + theta[i] * theta[i] / 16.0)
            })
            .collect();
        let (metre, kg, second) = (Dim::base(0), Dim::base(1), Dim::base(2));
        let config = SearchConfig {
            input_dims: Some(vec![metre, metre / second.powi(2), Dim::NONE, kg]),
            target_dim: Some(second),
            ..SearchConfig::default()
        };
        let found = search(&[l, g, theta, mass], &t, &config).unwrap();
        let shown: Vec<String> = found.iter().map(|c| c.expr.to_string()).collect();
        assert!(found[0].exact, "{shown:?}");
        assert!(!found[0].expr.vars().contains(&3), "{shown:?}");
    }

    #[test]
    fn neighbours_change_one_thing() {
        let e = Expr::binary(
            BinaryOp::Mul,
            Expr::Var(0),
            Expr::unary(UnaryOp::Sin, Expr::Var(1)),
        );
        let all = neighbours(&e, 0, 2, &[UnaryOp::Sin, UnaryOp::Cos], &BinaryOp::ALL);
        let texts: Vec<String> = all.iter().map(|(n, _)| n.to_string()).collect();
        // Another function, another operator, another input, one more factor.
        for want in [
            "x0 * cos(x1)",
            "x0 + sin(x1)",
            "x1 * sin(x1)",
            "x0 * sin(x1) / x0",
        ] {
            assert!(texts.iter().any(|t| t == want), "{want} not in {texts:?}");
        }
        // A new constant is numbered after the existing ones.
        assert!(all
            .iter()
            .any(|(n, extra)| *extra == 1 && n.num_params() == 1));
    }

    #[test]
    fn robust_power_law_needs_positive_values_and_a_power_law() {
        let x: Vec<f64> = (1..=40).map(f64::from).collect();
        let sine: Vec<f64> = x.iter().map(|v| 2.0 + v.sin()).collect();
        assert!(robust_power_law(std::slice::from_ref(&x), &sine).is_none());
        let negative: Vec<f64> = x.iter().map(|v| -v).collect();
        assert!(robust_power_law(&[x], &negative).is_none());
    }

    #[test]
    fn values_spanning_orders_of_magnitude_are_ranked_by_relative_error() {
        let (x, y) = kepler();
        assert!(spans_orders_of_magnitude(&y));
        assert!(!spans_orders_of_magnitude(&[1.0, 50.0]));
        assert!(!spans_orders_of_magnitude(&[-1.0, 500.0]));
        let config = SearchConfig {
            max_size: 5,
            relative: true,
            ..SearchConfig::default()
        };
        let found = search(&x, &y, &config).unwrap();
        let names = ["a".to_string(), "m".to_string()];
        let best = found[0].expr.display_with(&names).to_string();
        assert!(best.ends_with("* a^1.5 / sqrt(m)"), "{best}");
        assert!(found[0].within_1pct >= 0.85);
        assert!(found
            .windows(2)
            .all(|w| w[0].within_1pct >= w[1].within_1pct));
    }

    /// `n` uniform numbers in [lo, hi] and `n` standard normal ones, from a
    /// fixed seed.
    fn uniform_and_normal(n: usize, lo: f64, hi: f64, seed: u64) -> (Vec<f64>, Vec<f64>) {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let u = (0..n).map(|_| lo + (hi - lo) * next()).collect();
        let g = (0..n)
            .map(|_| (-2.0 * next().ln()).sqrt() * (std::f64::consts::TAU * next()).cos())
            .collect();
        (u, g)
    }

    #[test]
    fn additive_noise_is_not_ranked_by_relative_error() {
        // 0.5 * k * x^2 spans four orders of magnitude, with noise of 1 % of
        // its RMS added: small values are far off in relative terms
        // whatever the formula, so the share within 1 % must not decide.
        let n = 400;
        let (k, _) = uniform_and_normal(n, 1.0, 5.0, 1);
        let (x, noise) = uniform_and_normal(n, 0.05, 5.0, 2);
        let clean: Vec<f64> = k.iter().zip(&x).map(|(k, x)| 0.5 * k * x * x).collect();
        let rms = (clean.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();
        let y: Vec<f64> = clean
            .iter()
            .zip(&noise)
            .map(|(v, e)| (v + 0.01 * rms * e).abs())
            .collect();
        assert!(spans_orders_of_magnitude(&y));
        let config = SearchConfig {
            max_size: 7,
            relative: true,
            ..SearchConfig::default()
        };
        let best = &search(&[k, x], &y, &config).unwrap()[0];
        let names = ["k".to_string(), "x".to_string()];
        let text = best.expr.display_with(&names).to_string();
        assert_eq!(text, "0.5 * k * x^2");
        assert!(best.within_noise && !best.exact);
    }

    #[test]
    fn noise_is_measured_and_the_simplest_formula_within_it_wins() {
        // y = x * sin(z) with noise: the formula is within the noise, and
        // the measured noise is close to the one added.
        let n = 500;
        let (x, _) = uniform_and_normal(n, 1.0, 5.0, 3);
        let (z, noise) = uniform_and_normal(n, 0.0, 3.0, 4);
        let sigma = 0.02;
        let y: Vec<f64> = (0..n)
            .map(|i| x[i] * z[i].sin() + sigma * noise[i])
            .collect();
        let model =
            crate::surrogate::Surrogate::fit_measuring_noise(&[x.clone(), z.clone()], &y).unwrap();
        let measured = model.noise_variance();
        assert!(
            measured > 0.5 * sigma * sigma && measured < 2.0 * sigma * sigma,
            "{measured}"
        );
        let best = &search(&[x, z], &y, &SearchConfig::default()).unwrap()[0];
        let names = ["x".to_string(), "z".to_string()];
        assert_eq!(best.expr.display_with(&names).to_string(), "x * sin(z)");
        assert!(best.within_noise);
    }

    #[test]
    fn exact_data_has_no_noise() {
        let n = 500;
        let (x, _) = uniform_and_normal(n, 1.0, 5.0, 5);
        let (z, _) = uniform_and_normal(n, 0.0, 3.0, 6);
        let y: Vec<f64> = (0..n).map(|i| x[i] * z[i].sin() + 0.3 * x[i]).collect();
        let model = crate::surrogate::Surrogate::fit_measuring_noise(&[x, z], &y).unwrap();
        assert_eq!(model.noise_variance(), 0.0);
    }

    #[test]
    fn rejects_bad_input() {
        let cfg = SearchConfig::default();
        assert_eq!(search(&[vec![]], &[], &cfg).unwrap_err(), Error::EmptyData);
        assert_eq!(search(&[], &[1.0], &cfg).unwrap_err(), Error::NoInputs);
        assert!(matches!(
            search(&[vec![1.0]], &[1.0, 2.0], &cfg).unwrap_err(),
            Error::LengthMismatch { .. }
        ));
        assert!(matches!(
            search(&[vec![f64::NAN]], &[1.0], &cfg).unwrap_err(),
            Error::NonFinite {
                column: Some(0),
                row: 0
            }
        ));
    }

    #[test]
    fn functions_in_their_near_linear_range_become_simple_terms() {
        let x: Vec<f64> = (1..=20).map(|i| i as f64).collect();
        let k: Vec<f64> = (1..=20).map(|i| 1.0 + (i % 7) as f64).collect();
        let inputs = [x, k];
        let names = ["x", "k"];
        let p = |t: &str| crate::parse::parse_expr(t, &names).unwrap();
        let shown = |e: &Expr| {
            let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
            e.display_with(&names).to_string()
        };
        // sin(e x) is e x, log(cos(e x)) is -(e x)^2 / 2, exp(e x) is 1 + e x.
        let e = near_linear(&p("67704805 * sin(1.477e-8 * x) * k"), &inputs, 20).unwrap();
        assert!(!has_smooth_function(&e), "{}", shown(&e));
        let e = near_linear(&p("-25008196 * k * log(cos(0.0002 * x))"), &inputs, 20).unwrap();
        assert!(!has_smooth_function(&e), "{}", shown(&e));
        let e = near_linear(&p("21486 * exp(2.3e-5 * k * x^2) - 21486"), &inputs, 20).unwrap();
        assert!(!has_smooth_function(&e), "{}", shown(&e));
        // Out of that range, nothing changes.
        assert!(near_linear(&p("sin(0.5 * x) * k"), &inputs, 20).is_none());
        assert!(near_linear(&p("log(x) + k"), &inputs, 20).is_none());
    }

    #[test]
    fn a_search_on_a_sample_scores_on_all_rows() {
        // 20,000 rows of y = a * b, but for a last row off by 1: searched
        // on 500 of them, the formula is found, and its error counts the
        // row the sample left out.
        let n = 20_000;
        let a: Vec<f64> = (0..n).map(|i| 1.0 + (i % 97) as f64).collect();
        let b: Vec<f64> = (0..n).map(|i| 2.0 + (i % 89) as f64 * 0.5).collect();
        let mut y: Vec<f64> = a.iter().zip(&b).map(|(a, b)| a * b).collect();
        y[n - 1] += 1.0;
        let found = search_on_sample(&[a, b], &y, &SearchConfig::default(), 500).unwrap();
        let best = found.iter().find(|c| c.expr.to_string() == "x0 * x1");
        let best = best.expect("a * b");
        assert!(
            (best.max_abs_error - 1.0).abs() < 1e-9,
            "{}",
            best.max_abs_error
        );
    }

    #[test]
    fn sample_rows_is_spread_out() {
        assert_eq!(sample_rows(5, 10), vec![0, 1, 2, 3, 4]);
        assert_eq!(sample_rows(10, 5), vec![0, 2, 4, 6, 8]);
    }
}
