//! Expression trees: construction, evaluation and display.

use std::fmt;

/// Operators that take one argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum UnaryOp {
    /// `-x`
    Neg,
    /// `x^2`
    Square,
    /// `sqrt(x)`
    Sqrt,
    /// `exp(x)`
    Exp,
    /// Natural logarithm, `log(x)`
    Log,
    /// `sin(x)`
    Sin,
    /// `cos(x)`
    Cos,
    /// `abs(x)`. Not in [`UnaryOp::ALL`]: the scan only tries it around a
    /// difference of two inputs, as in `gap = abs(a - b)`.
    Abs,
}

impl UnaryOp {
    /// Every unary operator.
    pub const ALL: [UnaryOp; 7] = [
        UnaryOp::Neg,
        UnaryOp::Square,
        UnaryOp::Sqrt,
        UnaryOp::Exp,
        UnaryOp::Log,
        UnaryOp::Sin,
        UnaryOp::Cos,
    ];

    /// Applies the operator to a value.
    #[inline]
    pub fn apply(self, x: f64) -> f64 {
        match self {
            UnaryOp::Neg => -x,
            UnaryOp::Square => x * x,
            UnaryOp::Sqrt => x.sqrt(),
            UnaryOp::Exp => x.exp(),
            UnaryOp::Log => x.ln(),
            UnaryOp::Sin => x.sin(),
            UnaryOp::Cos => x.cos(),
            UnaryOp::Abs => x.abs(),
        }
    }

    /// Name used when the operator is displayed as a function.
    pub fn name(self) -> &'static str {
        match self {
            UnaryOp::Neg => "neg",
            UnaryOp::Square => "square",
            UnaryOp::Sqrt => "sqrt",
            UnaryOp::Exp => "exp",
            UnaryOp::Log => "log",
            UnaryOp::Sin => "sin",
            UnaryOp::Cos => "cos",
            UnaryOp::Abs => "abs",
        }
    }
}

/// Operators that take two arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum BinaryOp {
    /// `a + b`
    Add,
    /// `a - b`
    Sub,
    /// `a * b`
    Mul,
    /// `a / b`
    Div,
    /// `a ^ b`
    Pow,
    /// Integer division, `a div b`: `floor(a / b)`. Only searched for
    /// columns of whole numbers (see [`BinaryOp::INTEGER`]).
    IntDiv,
    /// Remainder, `a mod b`: `a - b * floor(a / b)`, which has the sign of
    /// `b`. Only searched for columns of whole numbers.
    Mod,
    /// The larger of the two, `max(a, b)`. Not searched; tried on pairs
    /// of columns by the scan (#440).
    Max,
    /// The smaller of the two, `min(a, b)`.
    Min,
}

impl BinaryOp {
    /// The operators on whole numbers, not in [`BinaryOp::ALL`]: searching
    /// them on measurements would only add flukes. The scan tries them when
    /// a column and its inputs hold whole numbers.
    pub const INTEGER: [BinaryOp; 2] = [BinaryOp::IntDiv, BinaryOp::Mod];

    /// Every binary operator on real numbers.
    pub const ALL: [BinaryOp; 5] = [
        BinaryOp::Add,
        BinaryOp::Sub,
        BinaryOp::Mul,
        BinaryOp::Div,
        BinaryOp::Pow,
    ];

    /// Applies the operator to two values.
    #[inline]
    pub fn apply(self, a: f64, b: f64) -> f64 {
        match self {
            BinaryOp::Add => a + b,
            BinaryOp::Sub => a - b,
            BinaryOp::Mul => a * b,
            BinaryOp::Div => a / b,
            BinaryOp::Pow => a.powf(b),
            BinaryOp::IntDiv => (a / b).floor(),
            BinaryOp::Mod => a - b * (a / b).floor(),
            BinaryOp::Max => a.max(b),
            BinaryOp::Min => a.min(b),
        }
    }

    /// Symbol used for display.
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Pow => "^",
            BinaryOp::IntDiv => "div",
            BinaryOp::Mod => "mod",
            BinaryOp::Max => "max",
            BinaryOp::Min => "min",
        }
    }

    /// Whether `a op b == b op a`.
    pub fn is_commutative(self) -> bool {
        matches!(
            self,
            BinaryOp::Add | BinaryOp::Mul | BinaryOp::Max | BinaryOp::Min
        )
    }

    fn precedence(self) -> u8 {
        match self {
            BinaryOp::Add | BinaryOp::Sub => 1,
            BinaryOp::Mul | BinaryOp::Div | BinaryOp::IntDiv | BinaryOp::Mod => 2,
            BinaryOp::Pow => 3,
            // Written as a call: never needs parentheses around it.
            BinaryOp::Max | BinaryOp::Min => 5,
        }
    }
}

/// A symbolic expression.
///
/// Variables refer to input columns by index. [`Expr::Param`] is a free
/// constant whose value is found by fitting; [`Expr::Const`] is a fixed number.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Input column `i`.
    Var(usize),
    /// A fixed number.
    Const(f64),
    /// Free constant number `i`, fitted to the data.
    Param(usize),
    /// A unary operation.
    Unary(UnaryOp, Box<Expr>),
    /// A binary operation.
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
}

impl Expr {
    /// Builds a unary node.
    pub fn unary(op: UnaryOp, a: Expr) -> Expr {
        Expr::Unary(op, Box::new(a))
    }

    /// Builds a binary node.
    pub fn binary(op: BinaryOp, a: Expr, b: Expr) -> Expr {
        Expr::Binary(op, Box::new(a), Box::new(b))
    }

    /// Number of nodes. This is the complexity measure used for ranking.
    pub fn size(&self) -> usize {
        match self {
            Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => 1,
            Expr::Unary(_, a) => 1 + a.size(),
            Expr::Binary(_, a, b) => 1 + a.size() + b.size(),
        }
    }

    /// Weighted size used to rank formulas.
    ///
    /// Variables, `+`, `-`, `*` and `-x` cost 1; `/`, `^`, `x^2`, `sqrt` and
    /// the transcendental functions cost 2. This prefers `0.5 * m * v^2`
    /// over the equivalent `m / (2 / v^2)`.
    ///
    /// Numbers cost more the more digits they need (see
    /// [`constant_complexity`]), so `2 * x + 1` beats `2.001 * x + 0.995`.
    pub fn complexity(&self) -> usize {
        match self {
            Expr::Var(_) | Expr::Param(_) => 1,
            Expr::Const(c) => constant_complexity(*c),
            Expr::Unary(op, a) => {
                let w = if *op == UnaryOp::Neg { 1 } else { 2 };
                w + a.complexity()
            }
            Expr::Binary(op, a, b) => {
                let w = match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => 1,
                    BinaryOp::Div
                    | BinaryOp::Pow
                    | BinaryOp::IntDiv
                    | BinaryOp::Mod
                    | BinaryOp::Max
                    | BinaryOp::Min => 2,
                };
                w + a.complexity() + b.complexity()
            }
        }
    }

    /// Number of [`Expr::Param`] nodes.
    pub fn num_params(&self) -> usize {
        match self {
            Expr::Param(_) => 1,
            Expr::Var(_) | Expr::Const(_) => 0,
            Expr::Unary(_, a) => a.num_params(),
            Expr::Binary(_, a, b) => a.num_params() + b.num_params(),
        }
    }

    /// Whether the expression uses at least one input column.
    pub fn has_vars(&self) -> bool {
        match self {
            Expr::Var(_) => true,
            Expr::Const(_) | Expr::Param(_) => false,
            Expr::Unary(_, a) => a.has_vars(),
            Expr::Binary(_, a, b) => a.has_vars() || b.has_vars(),
        }
    }

    /// Whether the expression uses integer division or the remainder.
    pub fn has_integer_ops(&self) -> bool {
        match self {
            Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => false,
            Expr::Unary(_, a) => a.has_integer_ops(),
            Expr::Binary(op, a, b) => {
                BinaryOp::INTEGER.contains(op) || a.has_integer_ops() || b.has_integer_ops()
            }
        }
    }

    /// The input columns the expression uses, sorted and without repeats.
    pub fn vars(&self) -> Vec<usize> {
        fn go(e: &Expr, out: &mut Vec<usize>) {
            match e {
                Expr::Var(i) => out.push(*i),
                Expr::Const(_) | Expr::Param(_) => {}
                Expr::Unary(_, a) => go(a, out),
                Expr::Binary(_, a, b) => {
                    go(a, out);
                    go(b, out);
                }
            }
        }
        let mut out = Vec::new();
        go(self, &mut out);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Renumbers parameters as `0, 1, 2, ...` in depth-first order.
    pub fn number_params(&self) -> Expr {
        fn go(e: &Expr, next: &mut usize) -> Expr {
            match e {
                Expr::Param(_) => {
                    let i = *next;
                    *next += 1;
                    Expr::Param(i)
                }
                Expr::Var(_) | Expr::Const(_) => e.clone(),
                Expr::Unary(op, a) => Expr::unary(*op, go(a, next)),
                Expr::Binary(op, a, b) => {
                    let a = go(a, next);
                    let b = go(b, next);
                    Expr::binary(*op, a, b)
                }
            }
        }
        go(self, &mut 0)
    }

    /// Replaces every parameter by its value.
    pub fn substitute_params(&self, params: &[f64]) -> Expr {
        match self {
            Expr::Param(i) => Expr::Const(params[*i]),
            Expr::Var(_) | Expr::Const(_) => self.clone(),
            Expr::Unary(op, a) => Expr::unary(*op, a.substitute_params(params)),
            Expr::Binary(op, a, b) => Expr::binary(
                *op,
                a.substitute_params(params),
                b.substitute_params(params),
            ),
        }
    }

    /// Evaluates the expression for a single row of inputs.
    pub fn eval_row(&self, row: &[f64], params: &[f64]) -> f64 {
        match self {
            Expr::Var(i) => row[*i],
            Expr::Const(c) => *c,
            Expr::Param(i) => params[*i],
            Expr::Unary(op, a) => op.apply(a.eval_row(row, params)),
            Expr::Binary(op, a, b) => op.apply(a.eval_row(row, params), b.eval_row(row, params)),
        }
    }

    /// Evaluates the expression over whole columns.
    ///
    /// `columns[i]` holds the values of input `i`; all columns must have
    /// `n_rows` values.
    /// To evaluate the same formula many times (with other parameters),
    /// compile it once with [`crate::program::Program::compile`].
    pub fn eval(&self, columns: &[Vec<f64>], params: &[f64], n_rows: usize) -> Vec<f64> {
        crate::program::Program::compile(self).eval(columns, params, n_rows)
    }

    /// Displays the expression using the given variable names.
    ///
    /// Variables without a name are shown as `x0`, `x1`, ...
    pub fn display_with<'a>(&'a self, names: &'a [String]) -> ExprDisplay<'a> {
        ExprDisplay {
            expr: self,
            names: Some(names),
            digits: 6,
        }
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_expr(
            f,
            self,
            &Ctx {
                names: None,
                digits: 6,
            },
        )
    }
}

/// Helper returned by [`Expr::display_with`].
pub struct ExprDisplay<'a> {
    expr: &'a Expr,
    names: Option<&'a [String]>,
    /// Significant digits of the constants (6 unless set).
    digits: usize,
}

impl ExprDisplay<'_> {
    /// Writes the constants with `digits` significant digits instead of 6,
    /// for a formula whose text must give back the same values (a constant
    /// such as 1/60 times dates of 29 million minutes).
    pub fn with_digits(mut self, digits: usize) -> Self {
        self.digits = digits.clamp(1, 17);
        self
    }
}

impl fmt::Display for ExprDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_expr(
            f,
            self.expr,
            &Ctx {
                names: self.names,
                digits: self.digits,
            },
        )
    }
}

/// What [`write_expr`] writes with: the column names and the digits of
/// constants.
struct Ctx<'a> {
    names: Option<&'a [String]>,
    digits: usize,
}

/// `e` with its leading negative constant made positive, for terms like
/// `-3`, `-2 * x` or `-3 / a` (the minus is then written as a subtraction).
fn negated_leading(e: &Expr) -> Option<Expr> {
    match e {
        Expr::Const(c) if *c < 0.0 => Some(Expr::Const(-c)),
        Expr::Unary(UnaryOp::Neg, a) => Some((**a).clone()),
        // `1 + -1 * x` as `1 - x`, not `1 - 1 * x`.
        Expr::Binary(BinaryOp::Mul, a, b) if matches!(**a, Expr::Const(c) if c == -1.0) => {
            Some((**b).clone())
        }
        Expr::Binary(op @ (BinaryOp::Mul | BinaryOp::Div), a, b) => {
            negated_leading(a).map(|na| Expr::binary(*op, na, (**b).clone()))
        }
        _ => None,
    }
}

/// `n` for a constant `1 / n`, `n` a whole number from 3 with no short
/// decimal for its inverse (`1 / 60`, not `0.5` or `0.25`).
fn one_over_whole(e: &Expr) -> Option<f64> {
    let Expr::Const(c) = e else { return None };
    let r = 1.0 / c;
    (*c > 0.0
        && (3.0..=1e6).contains(&r)
        && (r - r.round()).abs() <= 1e-9 * r
        && constant_complexity(*c) >= 3)
        .then(|| r.round())
}

/// For a product whose first factor is `1 / n` (see `one_over_whole`),
/// `n` and the product of the other factors.
pub fn leading_one_over_whole(e: &Expr) -> Option<(f64, Expr)> {
    let Expr::Binary(BinaryOp::Mul, a, b) = e else {
        return None;
    };
    if let Some(n) = one_over_whole(a) {
        return Some((n, (**b).clone()));
    }
    let (n, rest) = leading_one_over_whole(a)?;
    Some((n, Expr::binary(BinaryOp::Mul, rest, (**b).clone())))
}

/// Binding strength used to decide where parentheses are needed.
fn binding(e: &Expr) -> u8 {
    match e {
        Expr::Binary(op, _, _) => op.precedence(),
        Expr::Unary(UnaryOp::Neg, _) => 2,
        // `a^2` is a power: `(a^2)^b`, since `a^2^b` reads `a^(2^b)`.
        Expr::Unary(UnaryOp::Square, _) => 3,
        Expr::Const(c) if *c < 0.0 => 2,
        Expr::Const(c) => crate::constants::symbolic(*c).map_or(5, |(_, b)| b),
        _ => 5,
    }
}

fn write_operand(f: &mut fmt::Formatter<'_>, e: &Expr, names: &Ctx<'_>, min: u8) -> fmt::Result {
    if binding(e) < min {
        write!(f, "(")?;
        write_expr(f, e, names)?;
        write!(f, ")")
    } else {
        write_expr(f, e, names)
    }
}

fn write_expr(f: &mut fmt::Formatter<'_>, e: &Expr, names: &Ctx<'_>) -> fmt::Result {
    match e {
        Expr::Var(i) => match names.names.and_then(|n| n.get(*i)) {
            // A name that would read as a number or an operator (`2024`,
            // `%change`) is written in backticks, as the parser reads it.
            Some(name)
                if name
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_alphabetic() && c != '_')
                    && !name.contains('`') =>
            {
                write!(f, "`{name}`")
            }
            Some(name) => write!(f, "{name}"),
            None => write!(f, "x{i}"),
        },
        Expr::Const(c) => match crate::constants::symbolic(*c) {
            Some((text, _)) => write!(f, "{text}"),
            None => write!(f, "{}", format_number_digits(*c, names.digits)),
        },
        Expr::Param(i) => write!(f, "c{i}"),
        // `-(-7494 * t)` as `7494 * t`.
        Expr::Unary(UnaryOp::Neg, a) if negated_leading(a).is_some() => {
            write_expr(f, &negated_leading(a).expect("checked"), names)
        }
        Expr::Unary(UnaryOp::Neg, a) => {
            write!(f, "-")?;
            write_operand(f, a, names, 3)
        }
        Expr::Unary(UnaryOp::Square, a) => {
            write_operand(f, a, names, 4)?;
            write!(f, "^2")
        }
        Expr::Unary(op, a) => {
            write!(f, "{}(", op.name())?;
            write_expr(f, a, names)?;
            write!(f, ")")
        }
        // `0 + x` and `x - 0` as `x`, `0 - x` as `-x`: a constant fitted
        // to 0.
        Expr::Binary(BinaryOp::Add, z, x) | Expr::Binary(BinaryOp::Add | BinaryOp::Sub, x, z)
            if matches!(**z, Expr::Const(c) if c == 0.0) =>
        {
            write_expr(f, x, names)
        }
        Expr::Binary(BinaryOp::Sub, z, x) if matches!(**z, Expr::Const(c) if c == 0.0) => {
            write_expr(f, &Expr::unary(UnaryOp::Neg, (**x).clone()), names)
        }
        // `a - -2 * b` as `a + 2 * b`.
        Expr::Binary(BinaryOp::Sub, a, b) if negated_leading(b).is_some() => {
            let nb = negated_leading(b).expect("checked");
            write_expr(f, &Expr::binary(BinaryOp::Add, (**a).clone(), nb), names)
        }
        // `1 / 60 * speed * time` as `speed * time / 60`.
        Expr::Binary(BinaryOp::Mul, _, _) if leading_one_over_whole(e).is_some() => {
            let (n, rest) = leading_one_over_whole(e).expect("checked");
            write_operand(f, &rest, names, 2)?;
            write!(f, " / {}", format_number(n))
        }
        // Show `a + (-3)` as `a - 3` and `a + -2 * b` as `a - 2 * b`.
        Expr::Binary(BinaryOp::Add, a, b) if negated_leading(b).is_some() => {
            let nb = negated_leading(b).expect("checked");
            write_operand(f, a, names, 1)?;
            write!(f, " - ")?;
            write_operand(f, &nb, names, 2)
        }
        // `a - (-100)` as `a + 100`, `a - -2 * b` as `a + 2 * b`.
        Expr::Binary(BinaryOp::Sub, a, b) if negated_leading(b).is_some() => {
            let nb = negated_leading(b).expect("checked");
            write_operand(f, a, names, 1)?;
            write!(f, " + ")?;
            write_operand(f, &nb, names, 1)
        }
        Expr::Binary(BinaryOp::Add, a, b) if negated_leading(a).is_some() => {
            let na = negated_leading(a).expect("checked");
            write_operand(f, b, names, 1)?;
            write!(f, " - ")?;
            write_operand(f, &na, names, 2)
        }
        // `1 / 60 * m` as `m / 60`, `1 / 3 * (a + b + c)` as `(a + b + c) / 3`
        // (#495).
        // `x / a / b` as `x / (a * b)` for columns and their powers (#481).
        Expr::Binary(BinaryOp::Div, a, b)
            if matches!(&**a, Expr::Binary(BinaryOp::Div, x, d)
                    if plain_factor(d)
                        && !matches!(&**x, Expr::Binary(BinaryOp::IntDiv | BinaryOp::Mod, _, _)))
                && plain_factor(b) =>
        {
            let Expr::Binary(BinaryOp::Div, x, d) = &**a else {
                unreachable!("checked")
            };
            write_operand(f, x, names, BinaryOp::Div.precedence())?;
            write!(f, " / (")?;
            write_operand(f, d, names, BinaryOp::Mul.precedence())?;
            write!(f, " * ")?;
            write_operand(f, b, names, BinaryOp::Mul.precedence())?;
            write!(f, ")")
        }
        Expr::Binary(BinaryOp::Mul, _, _) if leading_divisor(e).is_some() => {
            let (d, rest) = leading_divisor(e).expect("checked");
            write_operand(f, &rest, names, BinaryOp::Div.precedence())?;
            write!(f, " / {d}")
        }
        Expr::Binary(op @ (BinaryOp::Max | BinaryOp::Min), _, _) => {
            // `max(max(a, b), c)` is written `max(a, b, c)`.
            fn args<'a>(op: BinaryOp, e: &'a Expr, out: &mut Vec<&'a Expr>) {
                match e {
                    Expr::Binary(o, a, b) if *o == op => {
                        args(op, a, out);
                        args(op, b, out);
                    }
                    other => out.push(other),
                }
            }
            let mut list = Vec::new();
            args(*op, e, &mut list);
            write!(f, "{}(", op.symbol())?;
            for (i, a) in list.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write_expr(f, a, names)?;
            }
            write!(f, ")")
        }
        Expr::Binary(op, a, b) => {
            let p = op.precedence();
            let (left_min, right_min) = match op {
                BinaryOp::Add | BinaryOp::Mul => (p, p),
                BinaryOp::Sub | BinaryOp::Div | BinaryOp::IntDiv | BinaryOp::Mod => (p, p + 1),
                BinaryOp::Pow => (p + 1, p),
                BinaryOp::Max | BinaryOp::Min => unreachable!("written as a call"),
            };
            // `*` next to `div` or `mod` reads ambiguously: `2 * (x mod 10)`
            // and `(2 * x) div 3` keep their parentheses.
            let integer = |o: &BinaryOp| matches!(o, BinaryOp::IntDiv | BinaryOp::Mod);
            let mixed = |child: &Expr| match child {
                // `(s mod 3600) div 60` too: two different integer operators.
                Expr::Binary(c, _, _) => {
                    c.precedence() == 2
                        && p == 2
                        && (integer(c) != integer(op) || integer(c) && c != op)
                }
                _ => false,
            };
            let left_min = if mixed(a) { p + 1 } else { left_min };
            let right_min = if mixed(b) { p + 1 } else { right_min };
            write_operand(f, a, names, left_min)?;
            if *op == BinaryOp::Pow {
                write!(f, "^")?;
            } else {
                write!(f, " {} ", op.symbol())?;
            }
            write_operand(f, b, names, right_min)
        }
    }
}

/// A column, its square or a function of it: a divisor that reads the
/// same in `x / a / b` and `x / (a * b)`.
fn plain_factor(e: &Expr) -> bool {
    match e {
        Expr::Var(_) => true,
        Expr::Unary(UnaryOp::Neg, _) => false,
        Expr::Unary(_, a) => matches!(**a, Expr::Var(_)),
        Expr::Binary(BinaryOp::Pow, a, b) => {
            matches!(**a, Expr::Var(_)) && matches!(**b, Expr::Const(_))
        }
        _ => false,
    }
}

/// `(d, x * y)` for `1 / d * x * y`: the whole divisor of the constant
/// that leads a product, and the product without it.
fn leading_divisor(e: &Expr) -> Option<(i64, Expr)> {
    match e {
        Expr::Binary(BinaryOp::Mul, k, x) if whole_divisor(k).is_some() => {
            Some((whole_divisor(k)?, (**x).clone()))
        }
        Expr::Binary(BinaryOp::Mul, a, b) => {
            let (d, rest) = leading_divisor(a)?;
            Some((d, Expr::binary(BinaryOp::Mul, rest, (**b).clone())))
        }
        _ => None,
    }
}

/// Largest divisor [`whole_divisor`] writes.
const MAX_WHOLE_DIVISOR: f64 = 3600.0;

/// `d` when `e` is the constant `1 / d` for a whole `d` from 3, and
/// `1 / d` has no short decimal (`0.5`, `0.25` and `0.125` stay).
fn whole_divisor(e: &Expr) -> Option<i64> {
    let Expr::Const(c) = e else { return None };
    if *c <= 0.0 || constant_complexity(*c) < 3 {
        return None;
    }
    let d = 1.0 / c;
    let r = d.round();
    ((3.0..=MAX_WHOLE_DIVISOR).contains(&r) && (d - r).abs() <= 1e-9 * r).then_some(r as i64)
}

/// Cost of writing down a number: 1 for numbers with at most two
/// significant digits (`2`, `0.5`, `12`) and for `π` and `e`, 2 for up to four
/// digits (`1.21`, `8.314`), 3 otherwise.
pub fn constant_complexity(c: f64) -> usize {
    // Writing the number out is the slow part, and the same constants come
    // back for every candidate: remembered per thread (#75).
    thread_local! {
        static KNOWN: std::cell::RefCell<std::collections::HashMap<u64, usize>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(known) = KNOWN.with(|k| k.borrow().get(&c.to_bits()).copied()) {
        return known;
    }
    let cost = constant_complexity_of(c);
    KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        if k.len() >= 1 << 16 {
            k.clear();
        }
        k.insert(c.to_bits(), cost);
    });
    cost
}

fn constant_complexity_of(c: f64) -> usize {
    let text = format_number(c);
    let digits = text
        .split(['e', 'E'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>();
    let significant = digits.trim_start_matches('0').trim_end_matches('0').len();
    match significant {
        0..=2 => 1,
        3..=4 => 2,
        _ => 3,
    }
}

/// Formats a number compactly: integers without decimals, others with up to
/// 6 significant digits, and `π` / `e` by name.
pub fn format_number(c: f64) -> String {
    format_number_digits(c, 6)
}

/// [`format_number`] with `digits` significant digits.
pub fn format_number_digits(c: f64, digits: usize) -> String {
    if c == std::f64::consts::PI {
        return "π".to_string();
    }
    if c == std::f64::consts::E {
        return "e".to_string();
    }
    if !c.is_finite() {
        return format!("{c}");
    }
    if c.fract() == 0.0 && c.abs() < 1e15 {
        return format!("{}", c as i64);
    }
    let magnitude = c.abs().log10().floor() as i32;
    if !(-4..=14).contains(&magnitude) {
        // 2.61e-5, not 2.61000e-5: the zeros are padding.
        let s = format!("{c:.*e}", digits.saturating_sub(1));
        return match s.split_once('e') {
            Some((mantissa, exponent)) if mantissa.contains('.') => {
                let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
                format!("{mantissa}e{exponent}")
            }
            _ => s,
        };
    }
    let decimals = (digits as i32 - 1 - magnitude).clamp(0, 17) as usize;
    let s = format!("{c:.decimals$}");
    if !s.contains('.') {
        // 437029.8 rounds to 437030: its zeros are digits, not padding.
        return s;
    }
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_fitted_to_zero_or_negative_are_written_plainly() {
        let names = vec!["t".to_string(), "s".to_string()];
        let t = || Expr::Var(0);
        let minus = |k: f64| Expr::binary(BinaryOp::Mul, Expr::Const(k), t());
        let show = |e: Expr| e.display_with(&names).to_string();
        assert_eq!(
            show(Expr::binary(
                BinaryOp::Sub,
                Expr::Const(0.0),
                minus(-7494.0)
            )),
            "7494 * t"
        );
        assert_eq!(
            show(Expr::binary(BinaryOp::Add, Expr::Var(1), Expr::Const(0.0))),
            "s"
        );
        assert_eq!(
            show(Expr::binary(BinaryOp::Sub, Expr::Var(1), minus(-2.0))),
            "s + 2 * t"
        );
        assert_eq!(
            show(Expr::binary(BinaryOp::Sub, Expr::Const(0.0), t())),
            "-t"
        );
    }

    #[test]
    fn a_name_that_reads_as_a_number_is_in_backticks() {
        let names = vec!["2023".to_string(), "2024".to_string(), "total".to_string()];
        let e = Expr::binary(BinaryOp::Add, Expr::Var(0), Expr::Var(1));
        assert_eq!(e.display_with(&names).to_string(), "`2023` + `2024`");
        let back = crate::parse::parse_expr("`2023` + `2024`", &["2023", "2024", "total"]).unwrap();
        assert_eq!(back, e);
        assert_eq!(Expr::Var(2).display_with(&names).to_string(), "total");
    }

    #[test]
    fn exponents_without_padding_zeros() {
        assert_eq!(format_number(2.61e-5), "2.61e-5");
        assert_eq!(format_number(4.226_81e-6), "4.22681e-6");
        assert_eq!(format_number(3e-7), "3e-7");
    }

    fn v(i: usize) -> Expr {
        Expr::Var(i)
    }

    #[test]
    fn minus_one_times_a_term_is_a_subtraction() {
        let names = ["t".to_string(), "u".to_string()];
        let ratio = Expr::binary(BinaryOp::Div, v(0), v(1));
        let e = Expr::binary(
            BinaryOp::Add,
            Expr::binary(BinaryOp::Mul, Expr::Const(-1.0), ratio),
            Expr::Const(1.0),
        );
        assert_eq!(e.display_with(&names).to_string(), "1 - t / u");
        let twice = Expr::binary(
            BinaryOp::Div,
            Expr::binary(BinaryOp::Div, Expr::Const(2.0), v(0)),
            v(1),
        );
        assert_eq!(twice.display_with(&names).to_string(), "2 / (t * u)");
    }

    #[test]
    fn one_over_a_whole_number_is_written_as_a_division() {
        let names = ["m".to_string(), "a".to_string(), "b".to_string()];
        let e = |k: f64, x: Expr| Expr::binary(BinaryOp::Mul, Expr::Const(k), x);
        let text = |x: Expr| x.display_with(&names).to_string();
        assert_eq!(text(e(1.0 / 60.0, v(0))), "m / 60");
        let sum = Expr::binary(BinaryOp::Add, v(1), v(2));
        assert_eq!(text(e(1.0 / 3.0, sum)), "(a + b) / 3");
        assert_eq!(text(e(0.5, v(0))), "0.5 * m");
        let product = Expr::binary(BinaryOp::Mul, e(1.0 / 60.0, v(1)), v(2));
        assert_eq!(text(product), "a * b / 60");
        assert_eq!(text(e(0.125, v(0))), "0.125 * m");
    }

    #[test]
    fn rounding_to_a_whole_number_keeps_its_zeros() {
        assert_eq!(format_number(437029.8), "437030");
        assert_eq!(format_number(99999.96), "100000");
        assert_eq!(format_number(2.50), "2.5");
        assert_eq!(format_number(0.0795775), "0.0795775");
    }

    #[test]
    fn eval_row_and_columns_agree() {
        // (x0 + 2) * sqrt(x1)
        let e = Expr::binary(
            BinaryOp::Mul,
            Expr::binary(BinaryOp::Add, v(0), Expr::Const(2.0)),
            Expr::unary(UnaryOp::Sqrt, v(1)),
        );
        let cols = vec![vec![1.0, 2.0], vec![4.0, 9.0]];
        let out = e.eval(&cols, &[], 2);
        assert_eq!(out, vec![6.0, 12.0]);
        assert_eq!(e.eval_row(&[1.0, 4.0], &[]), 6.0);
        assert_eq!(e.size(), 6);
    }

    #[test]
    fn params_are_numbered_and_substituted() {
        let e = Expr::binary(BinaryOp::Add, Expr::Param(7), Expr::Param(7)).number_params();
        assert_eq!(
            e,
            Expr::binary(BinaryOp::Add, Expr::Param(0), Expr::Param(1))
        );
        assert_eq!(e.num_params(), 2);
        let s = e.substitute_params(&[1.5, 2.0]);
        assert_eq!(s.eval_row(&[], &[]), 3.5);
    }

    #[test]
    fn display_uses_minimal_parentheses() {
        let names = vec!["m".to_string(), "v".to_string()];
        let e = Expr::binary(
            BinaryOp::Mul,
            Expr::binary(BinaryOp::Mul, Expr::Const(0.5), v(0)),
            Expr::unary(UnaryOp::Square, v(1)),
        );
        assert_eq!(e.display_with(&names).to_string(), "0.5 * m * v^2");

        let e = Expr::binary(
            BinaryOp::Sub,
            v(0),
            Expr::binary(BinaryOp::Add, v(1), Expr::Const(-3.0)),
        );
        assert_eq!(e.to_string(), "x0 - (x1 - 3)");

        let e = Expr::binary(
            BinaryOp::Pow,
            Expr::binary(BinaryOp::Add, v(0), v(1)),
            Expr::Const(-1.0),
        );
        assert_eq!(e.to_string(), "(x0 + x1)^(-1)");

        let e = Expr::unary(UnaryOp::Square, Expr::unary(UnaryOp::Neg, v(0)));
        assert_eq!(e.to_string(), "(-x0)^2");

        // 500 + (x0 + 3) div 4
        let e = Expr::binary(
            BinaryOp::Add,
            Expr::Const(500.0),
            Expr::binary(
                BinaryOp::IntDiv,
                Expr::binary(BinaryOp::Add, v(0), Expr::Const(3.0)),
                Expr::Const(4.0),
            ),
        );
        assert_eq!(e.to_string(), "500 + (x0 + 3) div 4");
        let e = Expr::binary(
            BinaryOp::Mul,
            Expr::Const(2.0),
            Expr::binary(BinaryOp::Mod, v(0), Expr::Const(10.0)),
        );
        assert_eq!(e.to_string(), "2 * (x0 mod 10)");
    }

    #[test]
    fn integer_division_and_remainder() {
        assert_eq!(BinaryOp::IntDiv.apply(9205.0, 100.0), 92.0);
        assert_eq!(BinaryOp::Mod.apply(9205.0, 1000.0), 205.0);
        // Like Python: the remainder has the sign of the divisor.
        assert_eq!(BinaryOp::IntDiv.apply(-7.0, 2.0), -4.0);
        assert_eq!(BinaryOp::Mod.apply(-7.0, 2.0), 1.0);
        assert!(BinaryOp::Mod.apply(1.0, 0.0).is_nan());
    }

    #[test]
    fn rounder_numbers_are_simpler() {
        assert_eq!(constant_complexity(2.0), 1);
        assert_eq!(constant_complexity(0.5), 1);
        assert_eq!(constant_complexity(200.0), 1);
        assert_eq!(constant_complexity(std::f64::consts::PI), 1);
        assert_eq!(constant_complexity(1.21), 2);
        assert_eq!(constant_complexity(8.314), 2);
        assert_eq!(constant_complexity(2.00607), 3);
        let simple = Expr::binary(BinaryOp::Mul, Expr::Const(2.0), Expr::Var(0));
        let precise = Expr::binary(BinaryOp::Mul, Expr::Const(2.001), Expr::Var(0));
        assert!(simple.complexity() < precise.complexity());
    }

    #[test]
    fn numbers_are_formatted_compactly() {
        assert_eq!(format_number(2.0), "2");
        assert_eq!(format_number(1.21), "1.21");
        assert_eq!(format_number(9.80665), "9.80665");
        assert_eq!(format_number(1.0 / 3.0), "0.333333");
        assert_eq!(format_number(std::f64::consts::PI), "π");
        assert_eq!(format_number(6.02214076e23), "6.02214e23");
    }
}
