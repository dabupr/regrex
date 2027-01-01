//! Canonical forms, used to avoid evaluating the same formula twice.
//!
//! The rules are deliberately conservative: they only rewrite expressions
//! into others that are equal for every input (or, for free parameters, that
//! describe the same family of functions).

use crate::expr::{BinaryOp, Expr, UnaryOp};

/// Returns a canonical version of `e`.
///
/// - constant subexpressions are folded,
/// - any operation whose inputs are all constants or parameters becomes a
///   single parameter (`c0 * 2 + c1` is just one free constant),
/// - `+` and `*` chains are flattened and sorted,
/// - `a - c` becomes `a + c` and `a / c` becomes `a * c` for parameters `c`,
/// - trivial identities (`x + 0`, `x * 1`, `x - x`, `x / x`, `-(-x)`) are removed.
///
/// Parameters are renumbered `c0, c1, ...` in the result.
pub fn canonicalize(e: &Expr) -> Expr {
    canon(e).number_params()
}

/// A string that is equal for two expressions iff their canonical trees are
/// equal (parameter numbers are ignored).
pub fn structural_key(e: &Expr) -> String {
    let mut s = String::new();
    write_key(e, &mut s);
    s
}

fn write_key(e: &Expr, s: &mut String) {
    // Written by hand rather than with `write!`: this runs for every
    // enumerated candidate, and the formatting machinery dominated it (#74).
    // The bytes are the same as `{:x}` and `{}` would give.
    match e {
        // The leading digit sorts terms in chains: constants, then variables,
        // then functions, then operations (`2 * m * v^2`).
        Expr::Const(c) => {
            s.push_str("0k");
            push_hex(c.to_bits(), s);
        }
        Expr::Param(_) => s.push_str("0c"),
        Expr::Var(i) => {
            s.push_str("1v");
            push_decimal(*i as u64, s);
        }
        Expr::Unary(op, a) => {
            s.push_str("2u");
            push_decimal(*op as u8 as u64, s);
            s.push('(');
            write_key(a, s);
            s.push(')');
        }
        Expr::Binary(op, a, b) => {
            s.push_str("3b");
            push_decimal(*op as u8 as u64, s);
            s.push('(');
            write_key(a, s);
            s.push(',');
            write_key(b, s);
            s.push(')');
        }
    }
}

/// Appends `v` in lower-case hexadecimal without leading zeros, as `{:x}`.
fn push_hex(v: u64, s: &mut String) {
    let digits = (64 - v.leading_zeros()).div_ceil(4).max(1);
    for i in (0..digits).rev() {
        let d = ((v >> (4 * i)) & 0xf) as u8;
        s.push(char::from(if d < 10 { b'0' + d } else { b'a' + d - 10 }));
    }
}

/// Appends `v` in decimal, as `{}`.
fn push_decimal(v: u64, s: &mut String) {
    if v >= 10 {
        push_decimal(v / 10, s);
    }
    s.push(char::from(b'0' + (v % 10) as u8));
}

/// A 128-bit hash of the canonical tree, equal for two expressions when
/// their [`structural_key`]s are equal, without building the string. Used to
/// tell enumerated candidates apart; two lanes make a collision between
/// different trees practically impossible.
pub(crate) fn structural_hash(e: &Expr) -> u128 {
    let mut h = [0x9e37_79b9_7f4a_7c15_u64, 0xc2b2_ae3d_27d4_eb4f_u64];
    hash_tree(e, &mut h);
    (u128::from(h[0]) << 64) | u128::from(h[1])
}

fn mix(h: &mut [u64; 2], v: u64) {
    h[0] = (h[0] ^ v)
        .wrapping_mul(0xff51_afd7_ed55_8ccd)
        .rotate_left(29);
    h[1] = (h[1].rotate_left(17) ^ v).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
}

fn hash_tree(e: &Expr, h: &mut [u64; 2]) {
    match e {
        Expr::Const(c) => {
            mix(h, 1);
            mix(h, c.to_bits());
        }
        Expr::Param(_) => mix(h, 2),
        Expr::Var(i) => {
            mix(h, 3);
            mix(h, *i as u64);
        }
        Expr::Unary(op, a) => {
            mix(h, 4 | (u64::from(*op as u8) << 8));
            hash_tree(a, h);
            mix(h, 5);
        }
        Expr::Binary(op, a, b) => {
            mix(h, 6 | (u64::from(*op as u8) << 8));
            hash_tree(a, h);
            mix(h, 7);
            hash_tree(b, h);
            mix(h, 8);
        }
    }
}

/// `sqrt(x^2)` written as `abs(x)`, which it is: `gap = abs(a - b)`, not
/// `sqrt((a - b)^2)` (#575).
pub fn abs_of_root_of_square(e: &Expr) -> Expr {
    match e {
        Expr::Unary(UnaryOp::Sqrt, a) => match &**a {
            Expr::Unary(UnaryOp::Square, x) => Expr::unary(UnaryOp::Abs, abs_of_root_of_square(x)),
            Expr::Binary(BinaryOp::Pow, x, k) if **k == Expr::Const(2.0) => {
                Expr::unary(UnaryOp::Abs, abs_of_root_of_square(x))
            }
            _ => Expr::unary(UnaryOp::Sqrt, abs_of_root_of_square(a)),
        },
        Expr::Unary(op, a) => Expr::unary(*op, abs_of_root_of_square(a)),
        Expr::Binary(op, a, b) => {
            Expr::binary(*op, abs_of_root_of_square(a), abs_of_root_of_square(b))
        }
        _ => e.clone(),
    }
}

/// Writes a term that a sum repeats with its count (`mavg + mavg - dn` as
/// `2 * mavg - dn`), and the constants of a product as one. Formulas with
/// neither come back unchanged.
pub fn merge_like_terms(e: &Expr) -> Expr {
    match e {
        Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(UnaryOp::Neg, _) | Expr::Binary(BinaryOp::Add | BinaryOp::Sub, _, _) => {
            let mut terms: Vec<(f64, Expr)> = Vec::new();
            signed_terms(e, 1.0, &mut terms);
            let terms: Vec<(f64, Expr)> = terms
                .into_iter()
                .map(|(sign, t)| (sign, merge_like_terms(&t)))
                .collect();
            let mut merged: Vec<(String, f64, Expr)> = Vec::new();
            let mut repeats = false;
            for (sign, t) in terms {
                let key = structural_key(&t);
                if let Some(m) = merged.iter_mut().find(|m| m.0 == key) {
                    m.1 += sign;
                    repeats = true;
                } else {
                    merged.push((key, sign, t));
                }
            }
            if !repeats {
                return rebuild_children(e);
            }
            let mut out: Option<Expr> = None;
            for (_, count, t) in merged {
                if count == 0.0 {
                    continue;
                }
                let size = count.abs();
                let term = if size == 1.0 {
                    t
                } else {
                    Expr::binary(BinaryOp::Mul, Expr::Const(size), t)
                };
                out = Some(match out {
                    None if count < 0.0 => Expr::unary(UnaryOp::Neg, term),
                    None => term,
                    Some(acc) if count < 0.0 => Expr::binary(BinaryOp::Sub, acc, term),
                    Some(acc) => Expr::binary(BinaryOp::Add, acc, term),
                });
            }
            out.unwrap_or(Expr::Const(0.0))
        }
        Expr::Binary(BinaryOp::Mul | BinaryOp::Div, _, _) => {
            let mut factors: Vec<(bool, Expr)> = Vec::new();
            factors_of(e, true, &mut factors);
            let constants = factors
                .iter()
                .filter(|(_, f)| matches!(f, Expr::Const(_)))
                .count();
            let negative = factors
                .iter()
                .filter(|(_, f)| matches!(f, Expr::Const(c) if *c < 0.0))
                .count();
            let difference = factors
                .iter()
                .position(|(_, f)| matches!(f, Expr::Binary(BinaryOp::Sub, _, _)));
            // `-60 * distance / (departure - arrival)` as `60 * distance /
            // (arrival - departure)`: the same value, with no minus sign.
            let flip = negative % 2 == 1 && difference.is_some();
            // `1 * total / units` as `total / units`.
            let one = factors
                .iter()
                .any(|(_, f)| matches!(f, Expr::Const(c) if c.abs() == 1.0));
            // `0.0166667 * speed * time` as `speed * time / 60`: a constant
            // that is one over a whole number with no short decimal.
            let reciprocal = |c: f64| {
                let r = 1.0 / c.abs();
                (c.abs() < 1.0
                    && (3.0..=1e6).contains(&r)
                    && (r - r.round()).abs() <= 1e-9 * r
                    && crate::expr::constant_complexity(c) >= 3)
                    .then(|| r.round())
            };
            let over_whole = constants == 1
                && factors
                    .iter()
                    .any(|(up, f)| *up && matches!(f, Expr::Const(c) if reciprocal(*c).is_some()));
            // `weight * height^(-2)` as `weight / height^2`.
            let inverse = factors.iter().any(|(_, f)| negative_power(f).is_some());
            if constants < 2 && !flip && !one && !over_whole && !inverse {
                return rebuild_children(e);
            }
            if let (true, Some(i)) = (flip, difference) {
                if let Expr::Binary(BinaryOp::Sub, a, b) = &factors[i].1 {
                    factors[i].1 = Expr::binary(BinaryOp::Sub, (**b).clone(), (**a).clone());
                }
                for (_, f) in &mut factors {
                    if let Expr::Const(c) = f {
                        if *c < 0.0 {
                            *c = -*c;
                            break;
                        }
                    }
                }
            }
            // `-0.00519588 * SP500 * -65040 / price` as `337.94 * SP500 / price`.
            let mut constant = 1.0;
            let (mut over, mut under) = (Vec::new(), Vec::new());
            for (up, f) in factors {
                let (up, f) = match negative_power(&f) {
                    Some(g) => (!up, g),
                    None => (up, f),
                };
                match f {
                    Expr::Const(c) if up => constant *= c,
                    Expr::Const(c) => constant /= c,
                    f if up => over.push(merge_like_terms(&f)),
                    f => under.push(merge_like_terms(&f)),
                }
            }
            if !constant.is_finite() {
                return rebuild_children(e);
            }
            // One over a whole number divides: `speed * time / 60`.
            if let (Some(r), false) = (reciprocal(constant), over.is_empty()) {
                under.insert(0, Expr::Const(r));
                constant = 1.0f64.copysign(constant);
            }
            let mut over = over.into_iter();
            let mut out = match over.next() {
                Some(f) if constant == 1.0 => f,
                Some(f) if constant == -1.0 && !one => Expr::unary(UnaryOp::Neg, f),
                Some(f) => Expr::binary(BinaryOp::Mul, Expr::Const(constant), f),
                None => Expr::Const(constant),
            };
            for f in over {
                out = Expr::binary(BinaryOp::Mul, out, f);
            }
            // One division by the product of the divisors, as written.
            let mut under = under.into_iter();
            if let Some(first) = under.next() {
                let divisor = under.fold(first, |acc, f| Expr::binary(BinaryOp::Mul, acc, f));
                out = Expr::binary(BinaryOp::Div, out, divisor);
            }
            out
        }
        _ => rebuild_children(e),
    }
}

/// `x^(-k)` as `x^k` (`x` for `k = 1`), for a whole `k`.
fn negative_power(f: &Expr) -> Option<Expr> {
    match f {
        Expr::Binary(BinaryOp::Pow, x, k) => match **k {
            Expr::Const(k) if k < 0.0 && k.fract() == 0.0 && k >= -6.0 => Some(if k == -1.0 {
                (**x).clone()
            } else {
                Expr::binary(BinaryOp::Pow, (**x).clone(), Expr::Const(-k))
            }),
            _ => None,
        },
        _ => None,
    }
}

/// `formula` solved for column `var`: with `value` standing for what the
/// formula gives, the expression of `var` in `value` and the other columns
/// (`total = qty * price` solved for `price` is `total / qty`). `None` when
/// `var` appears other than once, or under an operation that can't be
/// undone (a square, an absolute value, a rounding).
///
/// ```
/// use regrex_core::simplify::solve_for;
/// use regrex_core::{BinaryOp, Expr, UnaryOp};
///
/// // discount = 1 - total / (qty * price), solved for total (column 0).
/// let total = Expr::Var(0);
/// let sale = Expr::binary(BinaryOp::Mul, Expr::Var(1), Expr::Var(2));
/// let discount = Expr::binary(
///     BinaryOp::Sub,
///     Expr::Const(1.0),
///     Expr::binary(BinaryOp::Div, total, sale),
/// );
/// let solved = solve_for(&discount, 0, Expr::Var(3)).unwrap();
/// let row = [0.0, 4.0, 2.5, 0.1]; // qty 4, price 2.5, discount 10%
/// assert!((solved.eval_row(&row, &[]) - 9.0).abs() < 1e-12);
/// ```
pub fn solve_for(formula: &Expr, var: usize, value: Expr) -> Option<Expr> {
    fn count(e: &Expr, var: usize) -> usize {
        match e {
            Expr::Var(i) => usize::from(*i == var),
            Expr::Const(_) | Expr::Param(_) => 0,
            Expr::Unary(_, a) => count(a, var),
            Expr::Binary(_, a, b) => count(a, var) + count(b, var),
        }
    }
    // `-(a - b)` as `b - a`.
    fn neg(value: Expr) -> Expr {
        match value {
            Expr::Binary(BinaryOp::Sub, a, b) => Expr::Binary(BinaryOp::Sub, b, a),
            Expr::Unary(UnaryOp::Neg, a) => *a,
            // `-((a - b) * c)` as `(b - a) * c`.
            Expr::Binary(op @ (BinaryOp::Mul | BinaryOp::Div), a, b)
                if matches!(
                    *a,
                    Expr::Binary(BinaryOp::Sub, _, _)
                        | Expr::Binary(BinaryOp::Mul | BinaryOp::Div, _, _)
                ) =>
            {
                Expr::Binary(op, Box::new(neg(*a)), b)
            }
            v => Expr::unary(UnaryOp::Neg, v),
        }
    }
    if count(formula, var) != 1 {
        return None;
    }
    let mut e = formula;
    let mut value = value;
    loop {
        match e {
            Expr::Var(_) => return Some(merge_like_terms(&value)),
            Expr::Const(_) | Expr::Param(_) => return None,
            Expr::Unary(op, a) => {
                value = match op {
                    UnaryOp::Neg => neg(value),
                    UnaryOp::Sqrt => Expr::unary(UnaryOp::Square, value),
                    UnaryOp::Exp => Expr::unary(UnaryOp::Log, value),
                    UnaryOp::Log => Expr::unary(UnaryOp::Exp, value),
                    _ => return None,
                };
                e = a;
            }
            Expr::Binary(op, a, b) => {
                let left = count(a, var) == 1;
                let (inner, other) = if left { (a, b) } else { (b, a) };
                let other = (**other).clone();
                value = match (op, left) {
                    (BinaryOp::Add, _) => Expr::binary(BinaryOp::Sub, value, other),
                    (BinaryOp::Mul, _) if matches!(other, Expr::Const(c) if c == -1.0) => {
                        neg(value)
                    }
                    (BinaryOp::Mul, _) => Expr::binary(BinaryOp::Div, value, other),
                    (BinaryOp::Sub, true) => Expr::binary(BinaryOp::Add, value, other),
                    (BinaryOp::Sub, false) => Expr::binary(BinaryOp::Sub, other, value),
                    (BinaryOp::Div, true) => Expr::binary(BinaryOp::Mul, value, other),
                    (BinaryOp::Div, false) => Expr::binary(BinaryOp::Div, other, value),
                    // x^k with k a number, not even (x^2 = 9 leaves the
                    // sign of x open): x = value^(1/k).
                    (BinaryOp::Pow, true) if matches!(other, Expr::Const(k) if k != 0.0 && k % 2.0 != 0.0) => {
                        Expr::binary(
                            BinaryOp::Pow,
                            value,
                            Expr::binary(BinaryOp::Div, Expr::Const(1.0), other),
                        )
                    }
                    _ => return None,
                };
                e = inner;
            }
        }
    }
}

/// The factors of a product, each with whether it multiplies (or divides).
fn factors_of(e: &Expr, up: bool, out: &mut Vec<(bool, Expr)>) {
    match e {
        Expr::Binary(BinaryOp::Mul, a, b) => {
            factors_of(a, up, out);
            factors_of(b, up, out);
        }
        Expr::Binary(BinaryOp::Div, a, b) => {
            factors_of(a, up, out);
            factors_of(b, !up, out);
        }
        other => out.push((up, other.clone())),
    }
}

/// `e` with [`merge_like_terms`] applied below its top node.
fn rebuild_children(e: &Expr) -> Expr {
    match e {
        Expr::Unary(op, a) => Expr::unary(*op, merge_like_terms(a)),
        Expr::Binary(op, a, b) => Expr::binary(*op, merge_like_terms(a), merge_like_terms(b)),
        _ => e.clone(),
    }
}

/// The terms of a sum, with their signs.
fn signed_terms(e: &Expr, sign: f64, out: &mut Vec<(f64, Expr)>) {
    match e {
        Expr::Binary(BinaryOp::Add, a, b) => {
            signed_terms(a, sign, out);
            signed_terms(b, sign, out);
        }
        Expr::Binary(BinaryOp::Sub, a, b) => {
            signed_terms(a, sign, out);
            signed_terms(b, -sign, out);
        }
        Expr::Unary(UnaryOp::Neg, a) => signed_terms(a, -sign, out),
        other => out.push((sign, other.clone())),
    }
}

fn is_constant_like(e: &Expr) -> bool {
    matches!(e, Expr::Const(_) | Expr::Param(_))
}

fn canon(e: &Expr) -> Expr {
    match e {
        Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => canon_unary(*op, canon(a)),
        Expr::Binary(op, a, b) => canon_binary(*op, canon(a), canon(b)),
    }
}

fn canon_unary(op: UnaryOp, a: Expr) -> Expr {
    match (op, a) {
        (_, Expr::Const(c)) => {
            let v = op.apply(c);
            if v.is_finite() {
                Expr::Const(v)
            } else {
                Expr::unary(op, Expr::Const(c))
            }
        }
        (_, Expr::Param(_)) => Expr::Param(0),
        (UnaryOp::Neg, Expr::Unary(UnaryOp::Neg, inner)) => *inner,
        (op, a) => Expr::unary(op, a),
    }
}

fn canon_binary(op: BinaryOp, a: Expr, b: Expr) -> Expr {
    // Fold or merge constants.
    if let (Expr::Const(x), Expr::Const(y)) = (&a, &b) {
        let v = op.apply(*x, *y);
        if v.is_finite() {
            return Expr::Const(v);
        }
    }
    if is_constant_like(&a)
        && is_constant_like(&b)
        && (matches!(a, Expr::Param(_)) || matches!(b, Expr::Param(_)))
    {
        return Expr::Param(0);
    }
    match op {
        BinaryOp::Add | BinaryOp::Mul => canon_chain(op, a, b),
        BinaryOp::Sub => {
            if structural_key(&a) == structural_key(&b) {
                Expr::Const(0.0)
            } else if matches!(b, Expr::Param(_)) {
                canon_chain(BinaryOp::Add, a, b)
            } else if matches!(b, Expr::Const(0.0)) {
                a
            } else {
                Expr::binary(op, a, b)
            }
        }
        BinaryOp::Div => {
            if structural_key(&a) == structural_key(&b) {
                Expr::Const(1.0)
            } else if matches!(b, Expr::Param(_)) {
                canon_chain(BinaryOp::Mul, a, b)
            } else if matches!(b, Expr::Const(c) if c == 1.0) {
                a
            } else {
                Expr::binary(op, a, b)
            }
        }
        BinaryOp::Pow => match b {
            Expr::Const(1.0) => a,
            Expr::Const(2.0) => Expr::unary(UnaryOp::Square, a),
            Expr::Const(0.5) => Expr::unary(UnaryOp::Sqrt, a),
            b => Expr::binary(op, a, b),
        },
        BinaryOp::IntDiv | BinaryOp::Mod => Expr::binary(op, a, b),
        // Columns in a fixed order, so that `max(b, a)` is `max(a, b)`.
        BinaryOp::Max | BinaryOp::Min => {
            if structural_key(&a) <= structural_key(&b) {
                Expr::binary(op, a, b)
            } else {
                Expr::binary(op, b, a)
            }
        }
    }
}

/// In a sorted product, replaces `t * t` by `t^2` (`m * v * v` → `m * v^2`).
fn merge_squares(sorted: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    let mut out: Vec<(String, Expr)> = Vec::with_capacity(sorted.len());
    let mut iter = sorted.into_iter().peekable();
    while let Some((key, term)) = iter.next() {
        if iter.peek().is_some_and(|(next, _)| *next == key) {
            iter.next();
            let sq = Expr::unary(UnaryOp::Square, term);
            out.push((structural_key(&sq), sq));
        } else {
            out.push((key, term));
        }
    }
    out.sort_by(|x, y| x.0.cmp(&y.0));
    out
}

fn flatten(op: BinaryOp, e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::Binary(o, a, b) if o == op => {
            flatten(op, *a, out);
            flatten(op, *b, out);
        }
        other => out.push(other),
    }
}

/// `x + x` as `2 * x`: repeated terms of a sum, sorted by key, become one
/// term with a count.
fn merge_repeats(keyed: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    if keyed.windows(2).all(|w| w[0].0 != w[1].0) {
        return keyed;
    }
    let mut out: Vec<(String, Expr)> = Vec::with_capacity(keyed.len());
    let mut iter = keyed.into_iter().peekable();
    while let Some((key, term)) = iter.next() {
        let mut count = 1.0;
        while iter.peek().is_some_and(|(k, _)| *k == key) {
            iter.next();
            count += 1.0;
        }
        if count == 1.0 {
            out.push((key, term));
        } else {
            let merged = canon_chain(BinaryOp::Mul, Expr::Const(count), term);
            out.push((structural_key(&merged), merged));
        }
    }
    out.sort_by(|x, y| x.0.cmp(&y.0));
    out
}

/// Canonical form of an associative, commutative chain (`+` or `*`).
fn canon_chain(op: BinaryOp, a: Expr, b: Expr) -> Expr {
    let mut terms = Vec::new();
    flatten(op, a, &mut terms);
    flatten(op, b, &mut terms);

    let identity = if op == BinaryOp::Add { 0.0 } else { 1.0 };
    let mut constant = identity;
    let mut has_param = false;
    let mut rest = Vec::with_capacity(terms.len());
    for t in terms {
        match t {
            Expr::Const(c) => constant = op.apply(constant, c),
            Expr::Param(_) => has_param = true,
            other => rest.push(other),
        }
    }
    if op == BinaryOp::Mul && constant == 0.0 && !has_param {
        return Expr::Const(0.0);
    }

    let mut keyed: Vec<(String, Expr)> =
        rest.into_iter().map(|t| (structural_key(&t), t)).collect();
    keyed.sort_by(|x, y| x.0.cmp(&y.0));
    if op == BinaryOp::Mul {
        keyed = merge_squares(keyed);
    } else {
        keyed = merge_repeats(keyed);
    }
    // A free parameter absorbs any fixed constant in the same chain.
    let constant_term = if has_param {
        Some(Expr::Param(0))
    } else if constant != identity || keyed.is_empty() {
        Some(Expr::Const(constant))
    } else {
        None
    };
    let mut parts: Vec<Expr> = Vec::with_capacity(keyed.len() + 1);
    // Constants lead products (`2 * x`) and end sums (`x + 1`).
    if op == BinaryOp::Mul {
        parts.extend(constant_term.clone());
    }
    parts.extend(keyed.into_iter().map(|(_, t)| t));
    if op == BinaryOp::Add {
        parts.extend(constant_term);
    }

    let mut iter = parts.into_iter();
    let first = iter.next().expect("a chain has at least one term");
    iter.fold(first, |acc, t| Expr::binary(op, acc, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_of_a_square_is_an_absolute_value() {
        // #575.
        let vars = ["a", "b"];
        let names: Vec<String> = vars.iter().map(|v| v.to_string()).collect();
        let show = |t: &str| {
            let e = crate::parse::parse_template(t, &vars).expect(t).0;
            abs_of_root_of_square(&e).display_with(&names).to_string()
        };
        assert_eq!(show("sqrt((a - b)^2)"), "abs(a - b)");
        assert_eq!(show("sqrt(a^2 + b^2)"), "sqrt(a^2 + b^2)");
    }

    #[test]
    fn repeated_terms_of_a_sum_are_counted() {
        let vars = ["mavg", "dn", "x"];
        let show = |t: &str| {
            let e = crate::parse::parse_template(t, &vars).expect(t).0;
            let names: Vec<String> = vars.iter().map(|v| v.to_string()).collect();
            merge_like_terms(&e).display_with(&names).to_string()
        };
        assert_eq!(show("mavg + mavg - dn"), "2 * mavg - dn");
        assert_eq!(show("mavg + (mavg - dn)"), "2 * mavg - dn");
        assert_eq!(show("x - dn - dn"), "x - 2 * dn");
        assert_eq!(show("mavg - dn"), "mavg - dn");
        assert_eq!(show("sqrt(x + x) * dn"), "sqrt(2 * x) * dn");
        assert_eq!(show("-0.5 * x * -4 / dn"), "2 * x / dn");
        assert_eq!(show("3 * x / 2"), "1.5 * x");
        assert_eq!(show("2 * x / 2 / dn"), "x / dn");
        assert_eq!(show("0.5 * x / dn"), "0.5 * x / dn");
        assert_eq!(show("1 - 1 * x / (dn * mavg)"), "1 - x / (dn * mavg)");
        assert_eq!(show("1 / dn"), "1 / dn");
        assert_eq!(show("0.016666666666666666 * x * dn"), "x * dn / 60");
        assert_eq!(show("0.5 * x"), "0.5 * x");
        assert_eq!(show("-0.016666666666666666 * x"), "-x / 60");
        assert_eq!(show("0.25 * x / dn"), "0.25 * x / dn");
        assert_eq!(show("-1 * x / (dn * mavg) + 1"), "1 - x / (dn * mavg)");
        assert_eq!(show("-60 * dn / (x - mavg)"), "60 * dn / (mavg - x)");
        assert_eq!(show("-0.1 * x * (mavg - 10)"), "0.1 * x * (10 - mavg)");
        assert_eq!(show("-2 * x"), "-2 * x");
    }

    #[test]
    fn hand_written_key_digits_match_format() {
        for v in [
            0u64,
            1,
            9,
            10,
            15,
            16,
            255,
            4096,
            u64::MAX,
            2.5f64.to_bits(),
        ] {
            let (mut hex, mut dec) = (String::new(), String::new());
            push_hex(v, &mut hex);
            push_decimal(v, &mut dec);
            assert_eq!(hex, format!("{v:x}"));
            assert_eq!(dec, format!("{v}"));
        }
    }

    #[test]
    fn structural_hash_follows_structural_key() {
        let exprs: Vec<Expr> = [
            "x0 + x1", "x1 + x0", "x0 * x1", "x0 - x1", "x1 - x0", "c0 * x0", "c1 * x0", "2 * x0",
            "3 * x0", "sqrt(x0)", "x0^2", "x0 * x0", "x10", "x1",
        ]
        .iter()
        .map(|t| {
            let vars: Vec<String> = (0..11).map(|i| format!("x{i}")).collect();
            let vars: Vec<&str> = vars.iter().map(String::as_str).collect();
            canonicalize(&crate::parse::parse_template(t, &vars).expect(t).0)
        })
        .collect();
        for a in &exprs {
            for b in &exprs {
                assert_eq!(
                    structural_key(a) == structural_key(b),
                    structural_hash(a) == structural_hash(b),
                    "{a} vs {b}"
                );
            }
        }
    }

    fn v(i: usize) -> Expr {
        Expr::Var(i)
    }
    fn c() -> Expr {
        Expr::Param(0)
    }
    fn add(a: Expr, b: Expr) -> Expr {
        Expr::binary(BinaryOp::Add, a, b)
    }
    fn mul(a: Expr, b: Expr) -> Expr {
        Expr::binary(BinaryOp::Mul, a, b)
    }

    #[test]
    fn a_term_added_to_itself_is_counted() {
        // `n * (h + h)` reads `2 * n * h`; a free parameter stays apart.
        let e = canonicalize(&mul(v(0), add(v(1), v(1))));
        assert_eq!(
            e,
            canonicalize(&mul(Expr::Const(2.0), mul(v(0), v(1)))),
            "{e}"
        );
        let e = canonicalize(&add(add(v(0), v(1)), v(0)));
        assert_eq!(
            e,
            canonicalize(&add(mul(Expr::Const(2.0), v(0)), v(1))),
            "{e}"
        );
        let e = canonicalize(&add(c(), add(v(0), v(0))));
        assert_eq!(
            e,
            canonicalize(&add(mul(Expr::Const(2.0), v(0)), c())),
            "{e}"
        );
    }

    #[test]
    fn commutative_chains_are_sorted() {
        let a = canonicalize(&add(v(1), v(0)));
        let b = canonicalize(&add(v(0), v(1)));
        assert_eq!(a, b);
        let a = canonicalize(&mul(v(2), mul(v(0), v(1))));
        let b = canonicalize(&mul(mul(v(1), v(2)), v(0)));
        assert_eq!(a, b);
    }

    #[test]
    fn repeated_factors_become_squares() {
        let e = canonicalize(&mul(mul(v(0), v(1)), v(1)));
        assert_eq!(e.to_string(), "x0 * x1^2");
    }

    #[test]
    fn parameters_absorb_constants() {
        let e = canonicalize(&mul(Expr::Const(2.0), mul(c(), v(0))));
        assert_eq!(e, mul(Expr::Param(0), v(0)));
        let e = canonicalize(&add(add(c(), v(0)), c()));
        assert_eq!(e, add(v(0), Expr::Param(0)));
        let e = canonicalize(&Expr::unary(UnaryOp::Exp, c()));
        assert_eq!(e, Expr::Param(0));
    }

    #[test]
    fn identities_are_removed() {
        assert_eq!(
            canonicalize(&Expr::binary(BinaryOp::Sub, v(0), v(0))),
            Expr::Const(0.0)
        );
        assert_eq!(
            canonicalize(&Expr::binary(BinaryOp::Div, v(1), v(1))),
            Expr::Const(1.0)
        );
        assert_eq!(canonicalize(&add(v(0), Expr::Const(0.0))), v(0));
        assert_eq!(canonicalize(&mul(Expr::Const(1.0), v(0))), v(0));
        let neg = |e| Expr::unary(UnaryOp::Neg, e);
        assert_eq!(canonicalize(&neg(neg(v(0)))), v(0));
    }

    #[test]
    fn subtracting_or_dividing_by_a_parameter_is_the_same_family() {
        let sub = canonicalize(&Expr::binary(BinaryOp::Sub, v(0), c()));
        assert_eq!(sub, canonicalize(&add(c(), v(0))));
        let div = canonicalize(&Expr::binary(BinaryOp::Div, v(0), c()));
        assert_eq!(div, canonicalize(&mul(v(0), c())));
    }

    #[test]
    fn constants_are_folded() {
        let e = add(mul(Expr::Const(2.0), Expr::Const(3.0)), v(0));
        assert_eq!(canonicalize(&e), add(v(0), Expr::Const(6.0)));
    }

    #[test]
    fn parameters_are_renumbered() {
        let e = canonicalize(&add(mul(c(), v(0)), mul(c(), v(1))));
        assert_eq!(e.num_params(), 2);
        assert_eq!(e, add(mul(Expr::Param(0), v(0)), mul(Expr::Param(1), v(1))));
    }
}
