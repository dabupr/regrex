//! Solving a formula for one of its inputs.
//!
//! The scan explains each column on its own, and sometimes only finds a
//! relation from the wrong side: `Descuento = 100 - 100 * Importe /
//! (Unidades * Precio)` for a discount with three values, while the amount
//! is the computed column (#436). [`solve_for`] turns `target = f(…, x, …)`
//! into `x = g(…, target, …)` when `x` appears once in `f`.

use crate::expr::{BinaryOp, Expr, UnaryOp};

/// `x = g(…)` from `target = formula`, where `formula` reads column `x`
/// exactly once through operations that can be undone. `None` otherwise.
pub(crate) fn solve_for(formula: &Expr, target: usize, x: usize) -> Option<Expr> {
    if count(formula, target) != 0 {
        return None;
    }
    if count(formula, x) > 1 {
        return solve_linear(formula, target, x);
    }
    if count(formula, x) != 1 {
        return None;
    }
    let mut rhs = Expr::Var(target);
    let mut node = formula;
    loop {
        match node {
            Expr::Var(v) if *v == x => {
                let solved = tidy(&crate::simplify::canonicalize(&tidy(&rhs)));
                return Some(weighted_sum(&solved).unwrap_or(solved));
            }
            Expr::Unary(op, a) => {
                rhs = match op {
                    UnaryOp::Neg => Expr::unary(UnaryOp::Neg, rhs),
                    UnaryOp::Sqrt => Expr::unary(UnaryOp::Square, rhs),
                    UnaryOp::Square => Expr::unary(UnaryOp::Sqrt, rhs),
                    UnaryOp::Exp => Expr::unary(UnaryOp::Log, rhs),
                    UnaryOp::Log => Expr::unary(UnaryOp::Exp, rhs),
                    _ => return None,
                };
                node = a;
            }
            Expr::Binary(op, a, b) => {
                let left = count(a, x) == 1;
                let next: &Expr = if left { a } else { b };
                let (a, b) = (a.as_ref().clone(), b.as_ref().clone());
                rhs = match (op, left) {
                    (BinaryOp::Add, true) => Expr::binary(BinaryOp::Sub, rhs, b),
                    (BinaryOp::Add, false) => Expr::binary(BinaryOp::Sub, rhs, a),
                    (BinaryOp::Sub, true) => Expr::binary(BinaryOp::Add, rhs, b),
                    (BinaryOp::Sub, false) => Expr::binary(BinaryOp::Sub, a, rhs),
                    (BinaryOp::Mul, true) => Expr::binary(BinaryOp::Div, rhs, b),
                    (BinaryOp::Mul, false) => Expr::binary(BinaryOp::Div, rhs, a),
                    (BinaryOp::Div, true) => Expr::binary(BinaryOp::Mul, rhs, b),
                    (BinaryOp::Div, false) => Expr::binary(BinaryOp::Div, a, rhs),
                    (BinaryOp::Pow, true) => match b {
                        Expr::Const(k) if k != 0.0 => {
                            Expr::binary(BinaryOp::Pow, rhs, Expr::Const(1.0 / k))
                        }
                        _ => return None,
                    },
                    _ => return None,
                };
                node = next;
            }
            _ => return None,
        }
    }
}

/// `x = (target - b) / a` from `target = formula` where `formula` is
/// `a * x + b`, reading `x` in more than one term: `net = price - price *
/// discount` gives `price = net / (1 - discount)` (#691).
fn solve_linear(formula: &Expr, target: usize, x: usize) -> Option<Expr> {
    let (a, b) = linear_in(formula, x)?;
    let a = a?;
    let top = match b {
        Some(b) => Expr::binary(BinaryOp::Sub, Expr::Var(target), b),
        None => Expr::Var(target),
    };
    let solved = tidy(&crate::simplify::canonicalize(&Expr::binary(
        BinaryOp::Div,
        top,
        crate::simplify::canonicalize(&a),
    )));
    // `net / (1 + rate)`, as people write it, not `net / (rate + 1)`.
    Some(match solved {
        Expr::Binary(BinaryOp::Div, top, bottom) => match *bottom {
            Expr::Binary(BinaryOp::Add, x, k) if matches!(*k, Expr::Const(_)) => {
                Expr::binary(BinaryOp::Div, *top, Expr::Binary(BinaryOp::Add, k, x))
            }
            bottom => Expr::Binary(BinaryOp::Div, top, Box::new(bottom)),
        },
        solved => solved,
    })
}

/// `e` as `a * x + b`, with `a` and `b` free of `x` (`None` for 0).
#[allow(clippy::type_complexity)]
fn linear_in(e: &Expr, x: usize) -> Option<(Option<Expr>, Option<Expr>)> {
    if count(e, x) == 0 {
        return Some((None, Some(e.clone())));
    }
    let scaled =
        |p: Option<Expr>, op: BinaryOp, k: &Expr| p.map(|p| Expr::binary(op, p, k.clone()));
    let joined = |p: Option<Expr>, q: Option<Expr>, op: BinaryOp| match (p, q) {
        (None, None) => None,
        (Some(p), None) => Some(p),
        (None, Some(q)) if op == BinaryOp::Sub => Some(Expr::unary(UnaryOp::Neg, q)),
        (None, Some(q)) => Some(q),
        (Some(p), Some(q)) => Some(Expr::binary(op, p, q)),
    };
    match e {
        Expr::Var(v) if *v == x => Some((Some(Expr::Const(1.0)), None)),
        Expr::Unary(UnaryOp::Neg, a) => {
            let (p, q) = linear_in(a, x)?;
            let neg = |e: Option<Expr>| e.map(|e| Expr::unary(UnaryOp::Neg, e));
            Some((neg(p), neg(q)))
        }
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => {
            let (pa, qa) = linear_in(a, x)?;
            let (pb, qb) = linear_in(b, x)?;
            Some((joined(pa, pb, *op), joined(qa, qb, *op)))
        }
        Expr::Binary(BinaryOp::Mul, a, b) if count(b, x) == 0 => {
            let (p, q) = linear_in(a, x)?;
            Some((scaled(p, BinaryOp::Mul, b), scaled(q, BinaryOp::Mul, b)))
        }
        Expr::Binary(BinaryOp::Mul, a, b) if count(a, x) == 0 => {
            let (p, q) = linear_in(b, x)?;
            Some((scaled(p, BinaryOp::Mul, a), scaled(q, BinaryOp::Mul, a)))
        }
        Expr::Binary(BinaryOp::Div, a, b) if count(b, x) == 0 => {
            let (p, q) = linear_in(a, x)?;
            Some((scaled(p, BinaryOp::Div, b), scaled(q, BinaryOp::Div, b)))
        }
        _ => None,
    }
}

/// Reads better: `a / -100` as `-0.01 * a`, and a negative factor of a
/// difference turned into the difference the other way round (`-0.01 *
/// (d - 100)` as `0.01 * (100 - d)`).
fn tidy(e: &Expr) -> Expr {
    match e {
        Expr::Unary(op, a) => Expr::unary(*op, tidy(a)),
        Expr::Binary(BinaryOp::Div, a, b) => match (tidy(a), tidy(b)) {
            (a, Expr::Const(k)) if k != 0.0 && crate::expr::constant_complexity(1.0 / k) == 1 => {
                tidy(&Expr::binary(BinaryOp::Mul, Expr::Const(1.0 / k), a))
            }
            // `p / (0.01 * b)` as `100 * p / b` (#527).
            (p, Expr::Binary(BinaryOp::Mul, k, b))
                if matches!(*k, Expr::Const(k) if k != 0.0
                    && crate::expr::constant_complexity(1.0 / k) == 1) =>
            {
                let Expr::Const(k) = *k else { unreachable!() };
                Expr::binary(
                    BinaryOp::Mul,
                    Expr::Const(1.0 / k),
                    Expr::binary(BinaryOp::Div, p, *b),
                )
            }
            // `p / (a / b)` as `p * b / a`.
            (p, Expr::Binary(BinaryOp::Div, a, b)) => {
                Expr::binary(BinaryOp::Div, Expr::binary(BinaryOp::Mul, p, *b), *a)
            }
            (a, b) => Expr::binary(BinaryOp::Div, a, b),
        },
        Expr::Binary(BinaryOp::Mul, a, b) => {
            let (a, b) = (tidy(a), tidy(b));
            let flip = |c: f64, other: &Expr| match other {
                Expr::Binary(BinaryOp::Sub, p, q) if c < 0.0 => Some(Expr::binary(
                    BinaryOp::Mul,
                    Expr::Const(-c),
                    Expr::binary(BinaryOp::Sub, (**q).clone(), (**p).clone()),
                )),
                _ => None,
            };
            match (&a, &b) {
                (Expr::Const(c), other) | (other, Expr::Const(c)) => {
                    flip(*c, other).unwrap_or(Expr::binary(BinaryOp::Mul, a.clone(), b.clone()))
                }
                _ => {
                    // A negative constant deeper in a product: `(-0.01 * u)
                    // * (d - 100)`.
                    if let (Expr::Binary(BinaryOp::Mul, c, u), Expr::Binary(BinaryOp::Sub, p, q)) =
                        (&a, &b)
                    {
                        if let Expr::Const(k) = **c {
                            if k < 0.0 {
                                return Expr::binary(
                                    BinaryOp::Mul,
                                    Expr::binary(BinaryOp::Mul, Expr::Const(-k), (**u).clone()),
                                    Expr::binary(BinaryOp::Sub, (**q).clone(), (**p).clone()),
                                );
                            }
                        }
                    }
                    Expr::binary(BinaryOp::Mul, a, b)
                }
            }
        }
        Expr::Binary(op, a, b) => Expr::binary(*op, tidy(a), tidy(b)),
        e => e.clone(),
    }
}

/// A line in a few columns with short weights, written as a weighted sum:
/// `0.2 * hw + 0.3 * midterm + 0.5 * final`, not `0.5 * final + 0.2 * (hw
/// + 1.5 * midterm)`.
pub(crate) fn weighted_sum(e: &Expr) -> Option<Expr> {
    let (mut terms, c) = linear(e)?;
    // `0.2 * 1.5` is 0.30000000000000004.
    let round = |k: f64| (k * 1e12).round() / 1e12;
    let c = round(c);
    terms.sort_by_key(|t| t.0);
    terms.dedup_by(|b, a| {
        if a.0 == b.0 {
            a.1 += b.1;
            true
        } else {
            false
        }
    });
    for t in &mut terms {
        t.1 = round(t.1);
    }
    let short = |k: f64| crate::expr::constant_complexity(k) == 1;
    if terms.len() < 2
        || terms.iter().any(|&(_, k)| k == 0.0 || !short(k.abs()))
        || c != 0.0 && !short(c.abs())
    {
        return None;
    }
    let term = |&(v, k): &(usize, f64)| {
        if k.abs() == 1.0 {
            Expr::Var(v)
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(k.abs()), Expr::Var(v))
        }
    };
    // A term added first: `0.5 * perimeter - length`, not `-length + 0.5 *
    // perimeter` (#527).
    if let Some(p) = terms.iter().position(|t| t.1 > 0.0) {
        let t = terms.remove(p);
        terms.insert(0, t);
    }
    let first = &terms[0];
    let mut sum = if first.1 < 0.0 {
        Expr::unary(UnaryOp::Neg, term(first))
    } else {
        term(first)
    };
    for t in &terms[1..] {
        let op = if t.1 < 0.0 {
            BinaryOp::Sub
        } else {
            BinaryOp::Add
        };
        sum = Expr::binary(op, sum, term(t));
    }
    if c != 0.0 {
        let op = if c < 0.0 {
            BinaryOp::Sub
        } else {
            BinaryOp::Add
        };
        sum = Expr::binary(op, sum, Expr::Const(c.abs()));
    }
    Some(sum)
}

/// The weights and the constant of a line in columns, if `e` is one.
fn linear(e: &Expr) -> Option<(Vec<(usize, f64)>, f64)> {
    let scale = |(t, c): (Vec<(usize, f64)>, f64), k: f64| {
        (t.into_iter().map(|(v, w)| (v, w * k)).collect(), c * k)
    };
    match e {
        Expr::Var(v) => Some((vec![(*v, 1.0)], 0.0)),
        Expr::Const(k) => Some((Vec::new(), *k)),
        Expr::Unary(UnaryOp::Neg, a) => Some(scale(linear(a)?, -1.0)),
        Expr::Binary(op @ (BinaryOp::Add | BinaryOp::Sub), a, b) => {
            let (mut ta, ca) = linear(a)?;
            let sign = if *op == BinaryOp::Sub { -1.0 } else { 1.0 };
            let (tb, cb) = scale(linear(b)?, sign);
            ta.extend(tb);
            Some((ta, ca + cb))
        }
        Expr::Binary(BinaryOp::Mul, a, b) => match (a.as_ref(), b.as_ref()) {
            (Expr::Const(k), x) | (x, Expr::Const(k)) => Some(scale(linear(x)?, *k)),
            _ => None,
        },
        Expr::Binary(BinaryOp::Div, a, b) => match b.as_ref() {
            Expr::Const(k) if *k != 0.0 => Some(scale(linear(a)?, 1.0 / k)),
            _ => None,
        },
        _ => None,
    }
}

/// [`weighted_sum`] of a formula whose weights are not all the same:
/// `0.2 * (hw + 1.5 * midterm + 2.5 * final)` is written `0.2 * hw + 0.3 *
/// midterm + 0.5 * final`, but `0.5 * (a + b)` stays.
pub(crate) fn uneven_weighted_sum(e: &Expr) -> Option<Expr> {
    let (terms, _) = linear(e)?;
    let first = terms.first()?.1;
    if terms.len() < 3
        || terms
            .iter()
            .all(|t| (t.1 - first).abs() <= 1e-9 * first.abs())
    {
        return None;
    }
    // Already a plain sum of terms.
    if matches!(e, Expr::Binary(BinaryOp::Add | BinaryOp::Sub, _, _)) && !has_factored_sum(e) {
        return None;
    }
    weighted_sum(e)
}

/// Whether a constant multiplies a sum somewhere in `e`.
fn has_factored_sum(e: &Expr) -> bool {
    match e {
        Expr::Binary(BinaryOp::Mul, a, b) => {
            let sum = |x: &Expr| matches!(x, Expr::Binary(BinaryOp::Add | BinaryOp::Sub, _, _));
            sum(a) || sum(b) || has_factored_sum(a) || has_factored_sum(b)
        }
        Expr::Binary(_, a, b) => has_factored_sum(a) || has_factored_sum(b),
        Expr::Unary(_, a) => has_factored_sum(a),
        _ => false,
    }
}

/// How many times the formula reads column `x`.
fn count(e: &Expr, x: usize) -> usize {
    match e {
        Expr::Var(v) => usize::from(*v == x),
        Expr::Const(_) | Expr::Param(_) => 0,
        Expr::Unary(_, a) => count(a, x),
        Expr::Binary(_, a, b) => count(a, x) + count(b, x),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_expr;

    #[test]
    fn a_line_solved_for_a_column_is_a_weighted_sum() {
        // hw = (grade - 0.3 * midterm - 0.5 * final) / 0.2, for grade.
        let (hw, midterm, last, grade) = (0, 1, 2, 3);
        let v = Expr::Var;
        let f = Expr::binary(
            BinaryOp::Div,
            Expr::binary(
                BinaryOp::Sub,
                Expr::binary(
                    BinaryOp::Sub,
                    v(grade),
                    Expr::binary(BinaryOp::Mul, Expr::Const(0.3), v(midterm)),
                ),
                Expr::binary(BinaryOp::Mul, Expr::Const(0.5), v(last)),
            ),
            Expr::Const(0.2),
        );
        let solved = solve_for(&f, hw, grade).expect("solved");
        let names = ["hw", "midterm", "final", "grade"];
        assert_eq!(
            solved.display_with(&names.map(String::from)).to_string(),
            "0.2 * hw + 0.3 * midterm + 0.5 * final"
        );
    }

    #[test]
    fn a_discount_solved_for_the_amount() {
        let names = ["u", "p", "d", "i"];
        let f = parse_expr("100 - 100 * i / (u * p)", &names).unwrap();
        let g = solve_for(&f, 2, 3).unwrap();
        // i = u * p * (1 - d / 100)
        let row = [4.0, 2.5, 10.0, 0.0];
        assert!((g.eval_row(&row, &[]) - 9.0).abs() < 1e-9);
        let shown = g.display_with(&names.map(String::from)).to_string();
        assert_eq!(shown, "0.01 * u * p * (100 - d)");
        assert!(solve_for(&parse_expr("i * i + u", &names).unwrap(), 2, 3).is_none());
    }

    #[test]
    fn other_forms_read_plainly() {
        // tip = 0.01 * bill * pct for pct, perimeter = 2 * (w + l) for w
        // (#527).
        let names = ["tip", "bill", "pct", "w", "l", "perimeter"].map(String::from);
        let text = |f: &str, target: usize, x: usize| {
            let f = parse_expr(f, &names.each_ref().map(String::as_str)).unwrap();
            let g = solve_for(&f, target, x).unwrap();
            g.display_with(&names).to_string()
        };
        assert_eq!(text("0.01 * bill * pct", 0, 2), "100 * tip / bill");
        assert_eq!(text("2 * (w + l)", 5, 3), "0.5 * perimeter - l");
    }

    #[test]
    fn a_column_read_twice_is_solved_when_the_formula_is_a_line_in_it() {
        // net = price - price * discount for price (#691).
        let names = ["net", "price", "discount"].map(String::from);
        let f = parse_expr("price - price * discount", &["net", "price", "discount"]).unwrap();
        let g = solve_for(&f, 0, 1).unwrap();
        let row = [90.0, 0.0, 0.1];
        assert!((g.eval_row(&row, &[]) - 100.0).abs() < 1e-9);
        assert_eq!(g.display_with(&names).to_string(), "net / (1 - discount)");
        let f = parse_expr("price + price * discount", &["net", "price", "discount"]).unwrap();
        let g = solve_for(&f, 0, 1).unwrap();
        assert_eq!(g.display_with(&names).to_string(), "net / (1 + discount)");
        let f = parse_expr("price * price - discount", &["net", "price", "discount"]).unwrap();
        assert!(solve_for(&f, 0, 1).is_none());
    }
}
