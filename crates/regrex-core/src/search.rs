//! The search: enumerate, fit, score and rank candidate formulas.

use crate::enumerate::{enumerate, Grammar};
use crate::error::Error;
use crate::expr::{constant_complexity, BinaryOp, Expr, UnaryOp};
use crate::fit::{affine_fit, fit_with, levenberg_marquardt, nice_values, FitOptions};
use crate::simplify::canonicalize;
use crate::units::{dimension_of, Dim, Dimension};

/// Search settings. [`SearchConfig::default`] is a good starting point.
#[derive(Debug, Clone)]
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
    /// simpler formulas.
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
    /// multiplicative separability (see [`crate::decompose`]). Needs at
    /// least 100 rows and two inputs.
    pub decompose: bool,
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
            stop: crate::Stop::default(),
        }
    }
}

/// A formula found by the search, with its quality measures.
#[derive(Debug, Clone)]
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
    /// Ranking score, lower is better: `ln(max(nmse, exact_tolerance)) + parsimony * complexity`.
    pub score: f64,
    /// Whether `nmse` is below the exact tolerance.
    pub exact: bool,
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
    let ctx = Context::new(inputs, target, config);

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
    let mut front = Front::new(config.exact_tolerance);
    // The constant model, as a baseline.
    let mean = target.iter().sum::<f64>() / target.len() as f64;
    let constant = ctx.snap(mean, |v| ctx.sse_of(&vec![v; target.len()]));
    candidates.extend(ctx.candidate(Expr::Const(constant)));

    // A product of powers (`n * T / V`, `q / r^2`) is found directly by a
    // linear fit in log space, however many inputs it uses.
    if let Some(g) = power_law(&ctx.fit_inputs, &ctx.fit_target).map(|g| canonicalize(&g)) {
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
        .filter(|c| c.exact)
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
    for (i, e) in plain.into_iter().enumerate() {
        if i % 256 == 0 && stop.is_stopped() {
            break;
        }
        candidates.extend(ctx.affine_variants(e, &mut front));
    }
    // Once a formula this simple is exact, nothing more complex can beat it.
    let to_fit: Vec<&Expr> = with_params
        .into_iter()
        .filter(|e| !front.is_dominated(e.complexity(), 0.0))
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
        && !candidates.iter().any(|c| c.exact)
    {
        for e in crate::decompose::decompose(inputs, target, config) {
            if let Some(e) = ctx.refit(&e) {
                candidates.extend(ctx.affine_variants(&e, &mut front));
            }
        }
    }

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
        front.sort_by(|a, b| {
            b.within_1pct
                .total_cmp(&a.within_1pct)
                .then(a.complexity.cmp(&b.complexity))
                .then(a.score.total_cmp(&b.score))
        });
    }
    front.truncate(config.max_results);
    Ok(front)
}

/// Only the split into smaller searches of [`search`] (see
/// [`crate::decompose`]), without the plain search over every formula: for
/// callers that already ran one. Returns the Pareto front, best first; empty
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
    let mut front = Front::new(config.exact_tolerance);
    let mut candidates = Vec::new();
    for e in crate::decompose::decompose(inputs, target, config) {
        if let Some(e) = ctx.refit(&e) {
            candidates.extend(ctx.affine_variants(&e, &mut front));
        }
    }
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
fn power_law(inputs: &[Vec<f64>], target: &[f64]) -> Option<Expr> {
    let n = target.len();
    let k = inputs.len();
    if k < 2 || n < 2 * (k + 1) {
        return None;
    }
    let same_sign = |v: &[f64]| v.iter().all(|&x| x > 0.0) || v.iter().all(|&x| x < 0.0);
    if !same_sign(target) || !inputs.iter().all(|c| same_sign(c)) {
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
    if total <= 0.0 || residual > 1e-3 * total {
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
    product_of_powers(&exponents)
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
pub(crate) fn factor_scale(e: &Expr) -> (f64, Expr) {
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-4 * a.abs().max(b.abs());
    let scaled = |s: f64, x: Expr| {
        if s == 1.0 {
            x
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(s), x)
        }
    };
    match e {
        Expr::Unary(UnaryOp::Neg, a) => {
            let (s, x) = factor_scale(a);
            (-s, x)
        }
        Expr::Binary(BinaryOp::Mul, a, b) => match (&**a, &**b) {
            (Expr::Const(c), x) | (x, Expr::Const(c)) => {
                let (s, x) = factor_scale(x);
                (c * s, x)
            }
            _ => {
                let ((sa, a), (sb, b)) = (factor_scale(a), factor_scale(b));
                (sa * sb, Expr::binary(BinaryOp::Mul, a, b))
            }
        },
        Expr::Binary(BinaryOp::Div, a, b) => match (&**a, &**b) {
            (x, Expr::Const(c)) if *c != 0.0 => {
                let (s, x) = factor_scale(x);
                (s / c, x)
            }
            (Expr::Const(c), x) => {
                let (s, x) = factor_scale(x);
                (c / s, Expr::binary(BinaryOp::Div, Expr::Const(1.0), x))
            }
            _ => {
                let ((sa, a), (sb, b)) = (factor_scale(a), factor_scale(b));
                (sa / sb, Expr::binary(BinaryOp::Div, a, b))
            }
        },
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => {
            let ((sa, a), (sb, b)) = (factor_scale(a), factor_scale(b));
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
            let (s, x) = factor_scale(a);
            if s > 0.0 {
                (s.sqrt(), Expr::unary(UnaryOp::Sqrt, x))
            } else {
                (1.0, Expr::unary(UnaryOp::Sqrt, scaled(s, x)))
            }
        }
        Expr::Unary(UnaryOp::Square, a) => {
            let (s, x) = factor_scale(a);
            (s * s, Expr::unary(UnaryOp::Square, x))
        }
        Expr::Unary(op, a) => {
            let (s, x) = factor_scale(a);
            (1.0, Expr::unary(*op, scaled(s, x)))
        }
        Expr::Binary(op, a, b) => {
            let ((sa, a), (sb, b)) = (factor_scale(a), factor_scale(b));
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
}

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
        }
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
        for v in nice_values(x) {
            if self.snap_ok(sse(v), fitted) {
                return v;
            }
        }
        x
    }

    /// Residuals of `y - (a·g + b)` with the best `a`, `b` for given values `g`.
    fn projected_residuals(g: &[f64], y: &[f64]) -> Option<Vec<f64>> {
        if g.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let (a, b) = affine_fit(g, y).unwrap_or((0.0, y.iter().sum::<f64>() / y.len() as f64));
        Some(g.iter().zip(y).map(|(g, y)| a * g + b - y).collect())
    }

    /// Fits the inner parameters of `e` (for example `k` in `exp(k·x)`),
    /// assuming an outer `a·e + b`, and returns `e` with them substituted.
    fn fit_inner(&self, e: &Expr) -> Option<Expr> {
        let m = e.num_params();
        if m == 0 {
            return Some(e.clone());
        }
        let (mut params, sub_sse) = fit_with(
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
            let (p, s) = levenberg_marquardt(
                residuals_for(e, self.inputs, self.target),
                params,
                self.fit_opts.max_iterations,
            )?;
            params = p;
            sse = s;
        }
        let full = residuals_for(e, self.inputs, self.target);
        let sse_at = |p: &[f64]| full(p).map_or(f64::INFINITY, |r| r.iter().map(|x| x * x).sum());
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
        Some(canonicalize(&e.substitute_params(&params)))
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
        let (mut params, mut sse) = levenberg_marquardt(&residuals, start, 50)?;
        let sse_at =
            |p: &[f64]| residuals(p).map_or(f64::INFINITY, |r| r.iter().map(|x| x * x).sum());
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
        let g = g_expr.eval(self.inputs, &[], self.n());
        let Some(stats) = AffineStats::new(&g, self.target) else {
            return Vec::new();
        };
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
            if let Some(mut c) = self.score(build(g_expr, a, b), &g, a, b) {
                if unit_cost > 0 {
                    c.complexity += unit_cost;
                    c.score += self.config.parsimony * unit_cost as f64;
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
            expr,
            complexity,
            mse,
            nmse,
            r2: 1.0 - nmse,
            max_abs_error: max_abs,
            score: nmse.max(tol).ln() + self.config.parsimony * complexity as f64,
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

    fn insert(&mut self, complexity: usize, nmse: f64) {
        let err = nmse.max(self.tolerance);
        let entry = self.best.entry(complexity).or_insert(f64::INFINITY);
        if err < *entry {
            *entry = err;
        }
    }
}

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
) -> impl Fn(&[f64]) -> Option<Vec<f64>> + 'e {
    let program = crate::program::Program::compile(e);
    move |p: &[f64]| Context::projected_residuals(&program.eval(cols, p, y.len()), y)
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
    fn sample_rows_is_spread_out() {
        assert_eq!(sample_rows(5, 10), vec![0, 1, 2, 3, 4]);
        assert_eq!(sample_rows(10, 5), vec![0, 2, 4, 6, 8]);
    }
}
