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
    if count(formula, x) != 1 || count(formula, target) != 0 {
        return None;
    }
    let mut rhs = Expr::Var(target);
    let mut node = formula;
    loop {
        match node {
            Expr::Var(v) if *v == x => {
                return Some(tidy(&crate::simplify::canonicalize(&tidy(&rhs))))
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
}
