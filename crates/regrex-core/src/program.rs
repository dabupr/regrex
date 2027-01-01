//! Formulas compiled into flat programs, evaluated in blocks of rows.
//!
//! [`Expr::eval`] used to walk the tree and allocate a column of values for
//! every node. A [`Program`] is the same formula as a postfix list of
//! instructions, run on blocks of [`BLOCK`] rows over a stack of buffers
//! that each thread reuses, so the inner loops are plain loops over slices
//! with no allocation. Each value is computed with the same operations in
//! the same order as before, so results are bit for bit the same.

use crate::expr::{BinaryOp, Expr, UnaryOp};
use std::cell::RefCell;

/// Rows evaluated at a time: small enough for the stack of buffers to stay
/// in the first-level cache, large enough for the loops to be worth it.
pub const BLOCK: usize = 256;

/// A value read without computing anything.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Leaf {
    Var(usize),
    Const(f64),
    Param(usize),
}

/// One instruction of a [`Program`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    /// Pushes a leaf.
    Push(Leaf),
    /// Applies an operator to the top of the stack.
    Unary(UnaryOp),
    /// `top = top op leaf`.
    BinaryLeafRight(BinaryOp, Leaf),
    /// `top = leaf op top`.
    BinaryLeafLeft(BinaryOp, Leaf),
    /// Pops the top and combines it with the value below: `below op top`.
    Binary(BinaryOp),
}

/// A formula compiled for fast evaluation over many rows.
#[derive(Debug, Clone)]
pub struct Program {
    ops: Vec<Op>,
    /// Buffers the stack needs at its highest.
    depth: usize,
    /// The formula is a single input, whose column is returned whole.
    bare_var: Option<usize>,
    /// The formula has a constant or a parameter, whose values count as
    /// `n_rows` long (an input counts as long as its column).
    has_fixed: bool,
    /// The inputs it reads.
    vars: Vec<usize>,
}

thread_local! {
    /// The stack buffers of the current thread, reused between calls.
    static STACK: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

impl Program {
    /// Compiles `expr`.
    pub fn compile(expr: &Expr) -> Program {
        let mut ops = Vec::new();
        let mut vars = Vec::new();
        let mut has_fixed = false;
        let depth = emit(expr, &mut ops, &mut vars, &mut has_fixed);
        vars.sort_unstable();
        vars.dedup();
        Program {
            ops,
            depth,
            bare_var: match expr {
                Expr::Var(i) => Some(*i),
                _ => None,
            },
            has_fixed,
            vars,
        }
    }

    /// The number of values the formula gives, as [`Expr::eval`] did: the
    /// shortest input column, and `n_rows` when it has constants.
    fn len(&self, columns: &[Vec<f64>], n_rows: usize) -> usize {
        let shortest = self.vars.iter().map(|&i| columns[i].len()).min();
        match (shortest, self.has_fixed) {
            (Some(s), true) => s.min(n_rows),
            (Some(s), false) => s,
            (None, _) => n_rows,
        }
    }

    /// Evaluates the formula over whole columns: `columns[i]` holds the
    /// values of input `i`, and `params` the values of its parameters.
    pub fn eval(&self, columns: &[Vec<f64>], params: &[f64], n_rows: usize) -> Vec<f64> {
        if let Some(i) = self.bare_var {
            return columns[i].clone();
        }
        let mut out = vec![0.0; self.len(columns, n_rows)];
        self.eval_into(columns, params, &mut out);
        out
    }

    /// [`Program::eval`] into `out`, which is resized to the number of
    /// rows: a buffer kept between calls saves an allocation each time.
    pub(crate) fn eval_reusing(
        &self,
        columns: &[Vec<f64>],
        params: &[f64],
        n_rows: usize,
        out: &mut Vec<f64>,
    ) {
        if let Some(i) = self.bare_var {
            out.clear();
            out.extend_from_slice(&columns[i]);
            return;
        }
        out.resize(self.len(columns, n_rows), 0.0);
        self.eval_into(columns, params, out);
    }

    /// Evaluates the formula on the first `out.len()` rows, writing the
    /// values to `out`.
    pub fn eval_into(&self, columns: &[Vec<f64>], params: &[f64], out: &mut [f64]) {
        self.eval_from(columns, params, 0, out);
    }

    /// Evaluates the formula on the `out.len()` rows from row `first`.
    pub(crate) fn eval_from(
        &self,
        columns: &[Vec<f64>],
        params: &[f64],
        first: usize,
        out: &mut [f64],
    ) {
        STACK.with(|stack| match stack.try_borrow_mut() {
            Ok(mut stack) => self.run(columns, params, first, out, &mut stack),
            // Called again from inside a run (never in practice): use a
            // stack of its own.
            Err(_) => self.run(columns, params, first, out, &mut Vec::new()),
        });
    }

    fn run(
        &self,
        columns: &[Vec<f64>],
        params: &[f64],
        first: usize,
        out: &mut [f64],
        stack: &mut Vec<f64>,
    ) {
        let need = self.depth.max(1) * BLOCK;
        if stack.len() < need {
            stack.resize(need, 0.0);
        }
        let n = out.len();
        let mut start = 0;
        while start < n {
            let len = BLOCK.min(n - start);
            let mut top = 0usize; // buffers in use
            for op in &self.ops {
                match *op {
                    Op::Push(leaf) => {
                        let dst = &mut stack[top * BLOCK..top * BLOCK + len];
                        load(leaf, columns, params, first + start, dst);
                        top += 1;
                    }
                    Op::Unary(u) => {
                        let dst = &mut stack[(top - 1) * BLOCK..(top - 1) * BLOCK + len];
                        unary(u, dst);
                    }
                    Op::BinaryLeafRight(b, leaf) => {
                        let dst = &mut stack[(top - 1) * BLOCK..(top - 1) * BLOCK + len];
                        with_leaf(leaf, columns, params, first + start, len, |rhs| {
                            binary_right(b, dst, rhs)
                        });
                    }
                    Op::BinaryLeafLeft(b, leaf) => {
                        let dst = &mut stack[(top - 1) * BLOCK..(top - 1) * BLOCK + len];
                        with_leaf(leaf, columns, params, first + start, len, |lhs| {
                            binary_left(b, lhs, dst)
                        });
                    }
                    Op::Binary(b) => {
                        let (below, above) = stack.split_at_mut((top - 1) * BLOCK);
                        let dst = &mut below[(top - 2) * BLOCK..(top - 2) * BLOCK + len];
                        binary_right(b, dst, Operand::Slice(&above[..len]));
                        top -= 1;
                    }
                }
            }
            debug_assert_eq!(top, 1);
            out[start..start + len].copy_from_slice(&stack[..len]);
            start += len;
        }
    }
}

/// `e` as a leaf, when it is one.
fn as_leaf(e: &Expr) -> Option<Leaf> {
    match e {
        Expr::Var(i) => Some(Leaf::Var(*i)),
        Expr::Const(c) => Some(Leaf::Const(*c)),
        Expr::Param(i) => Some(Leaf::Param(*i)),
        _ => None,
    }
}

/// Emits the instructions of `e`; returns the stack depth they need.
fn emit(e: &Expr, ops: &mut Vec<Op>, vars: &mut Vec<usize>, has_fixed: &mut bool) -> usize {
    let mut note = |leaf: Leaf| {
        match leaf {
            Leaf::Var(i) => vars.push(i),
            Leaf::Const(_) | Leaf::Param(_) => *has_fixed = true,
        }
        leaf
    };
    match e {
        Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => {
            ops.push(Op::Push(note(as_leaf(e).expect("leaf"))));
            1
        }
        Expr::Unary(u, a) => {
            let d = emit(a, ops, vars, has_fixed);
            ops.push(Op::Unary(*u));
            d
        }
        Expr::Binary(b, l, r) => {
            if let Some(rl) = as_leaf(r) {
                let rl = note(rl);
                let d = emit(l, ops, vars, has_fixed);
                ops.push(Op::BinaryLeafRight(*b, rl));
                d
            } else if let Some(ll) = as_leaf(l) {
                let ll = note(ll);
                let d = emit(r, ops, vars, has_fixed);
                ops.push(Op::BinaryLeafLeft(*b, ll));
                d
            } else {
                let dl = emit(l, ops, vars, has_fixed);
                let dr = emit(r, ops, vars, has_fixed);
                ops.push(Op::Binary(*b));
                dl.max(dr + 1)
            }
        }
    }
}

/// A right or left operand: a block of values or one value for every row.
#[derive(Clone, Copy)]
enum Operand<'a> {
    Slice(&'a [f64]),
    Scalar(f64),
}

fn load(leaf: Leaf, columns: &[Vec<f64>], params: &[f64], start: usize, dst: &mut [f64]) {
    match leaf {
        Leaf::Var(i) => dst.copy_from_slice(&columns[i][start..start + dst.len()]),
        Leaf::Const(c) => dst.fill(c),
        Leaf::Param(i) => dst.fill(params[i]),
    }
}

fn with_leaf<R>(
    leaf: Leaf,
    columns: &[Vec<f64>],
    params: &[f64],
    start: usize,
    len: usize,
    f: impl FnOnce(Operand<'_>) -> R,
) -> R {
    match leaf {
        Leaf::Var(i) => f(Operand::Slice(&columns[i][start..start + len])),
        Leaf::Const(c) => f(Operand::Scalar(c)),
        Leaf::Param(i) => f(Operand::Scalar(params[i])),
    }
}

/// Applies `u` to every value, with the match outside the loop.
fn unary(u: UnaryOp, v: &mut [f64]) {
    macro_rules! each {
        ($x:ident => $e:expr) => {
            for $x in v.iter_mut() {
                *$x = $e;
            }
        };
    }
    match u {
        UnaryOp::Neg => each!(x => -*x),
        UnaryOp::Square => each!(x => *x * *x),
        UnaryOp::Sqrt => each!(x => x.sqrt()),
        UnaryOp::Exp => each!(x => x.exp()),
        UnaryOp::Log => each!(x => x.ln()),
        UnaryOp::Sin => each!(x => x.sin()),
        UnaryOp::Cos => each!(x => x.cos()),
        UnaryOp::Abs => each!(x => x.abs()),
        UnaryOp::Year | UnaryOp::Month | UnaryOp::Day => each!(x => u.apply(*x)),
    }
}

/// `dst[i] = dst[i] op rhs[i]`, with the match outside the loop.
fn binary_right(b: BinaryOp, dst: &mut [f64], rhs: Operand<'_>) {
    macro_rules! each {
        (|$a:ident, $b:ident| $e:expr) => {
            match rhs {
                Operand::Slice(r) => {
                    for (x, &$b) in dst.iter_mut().zip(r) {
                        let $a = *x;
                        *x = $e;
                    }
                }
                Operand::Scalar($b) => {
                    for x in dst.iter_mut() {
                        let $a = *x;
                        *x = $e;
                    }
                }
            }
        };
    }
    match b {
        BinaryOp::Add => each!(|a, c| a + c),
        BinaryOp::Sub => each!(|a, c| a - c),
        BinaryOp::Mul => each!(|a, c| a * c),
        BinaryOp::Div => each!(|a, c| a / c),
        _ => each!(|a, c| b.apply(a, c)),
    }
}

/// `dst[i] = lhs[i] op dst[i]`, with the match outside the loop.
fn binary_left(b: BinaryOp, lhs: Operand<'_>, dst: &mut [f64]) {
    macro_rules! each {
        (|$a:ident, $b:ident| $e:expr) => {
            match lhs {
                Operand::Slice(l) => {
                    for (x, &$a) in dst.iter_mut().zip(l) {
                        let $b = *x;
                        *x = $e;
                    }
                }
                Operand::Scalar($a) => {
                    for x in dst.iter_mut() {
                        let $b = *x;
                        *x = $e;
                    }
                }
            }
        };
    }
    match b {
        BinaryOp::Add => each!(|a, c| a + c),
        BinaryOp::Sub => each!(|a, c| a - c),
        BinaryOp::Mul => each!(|a, c| a * c),
        BinaryOp::Div => each!(|a, c| a / c),
        _ => each!(|a, c| b.apply(a, c)),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn rows_from_an_offset_are_the_rows_of_the_whole_run() {
        // (x0 + 2) * sqrt(x1) - x0 / 3, over more than one block.
        let e = crate::parse::parse_template("(x + 2) * sqrt(y) - x / 3", &["x", "y"])
            .unwrap()
            .0;
        let n = 3 * BLOCK + 17;
        let cols = vec![
            (0..n).map(|i| i as f64 * 0.37).collect::<Vec<f64>>(),
            (0..n).map(|i| (i % 91) as f64).collect::<Vec<f64>>(),
        ];
        let program = Program::compile(&e);
        let all = program.eval(&cols, &[], n);
        for first in [0, 5, BLOCK - 1, BLOCK + 3, n - 40] {
            let mut out = vec![0.0; (n - first).min(BLOCK + 9)];
            program.eval_from(&cols, &[], first, &mut out);
            assert_eq!(out, all[first..first + out.len()]);
        }
    }
    use super::*;
    use crate::parse::parse_template;

    /// The tree walk [`Expr::eval`] used before programs.
    pub(super) fn tree_eval(e: &Expr, columns: &[Vec<f64>], params: &[f64], n: usize) -> Vec<f64> {
        match e {
            Expr::Var(i) => columns[*i].clone(),
            Expr::Const(c) => vec![*c; n],
            Expr::Param(i) => vec![params[*i]; n],
            Expr::Unary(op, a) => tree_eval(a, columns, params, n)
                .into_iter()
                .map(|x| op.apply(x))
                .collect(),
            Expr::Binary(op, a, b) => tree_eval(a, columns, params, n)
                .into_iter()
                .zip(tree_eval(b, columns, params, n))
                .map(|(x, y)| op.apply(x, y))
                .collect(),
        }
    }

    fn columns(n: usize) -> Vec<Vec<f64>> {
        (0..3)
            .map(|c| {
                (0..n)
                    .map(|r| ((r * 7 + c * 13) % 23) as f64 * 0.37 - 2.0 + c as f64)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn same_values_as_the_tree_walk() {
        let names = ["x", "y", "z"];
        let formulas = [
            "x",
            "3",
            "a",
            "x + y",
            "2 * x",
            "x / 2",
            "2 - x",
            "x * y + z",
            "(x + y) * (y - z) / (x * z + 1)",
            "sqrt(x^2 + y^2) - exp(-z / 3)",
            "a * x^b + c",
            "log(abs(x * y)) + sin(z) * cos(x)",
            "x div 2 + y mod 3",
            "((x + 1) * (y + 2)) ^ 0.5 - ((z + 3) * (x - 4)) / ((y + 5) * (z - 6))",
            "-(x + y)",
            "a / (b - x)",
        ];
        for n in [0, 1, 5, BLOCK - 1, BLOCK, BLOCK + 1, 3 * BLOCK + 17] {
            let cols = columns(n);
            for f in formulas {
                let (e, params) = parse_template(f, &names).unwrap();
                let p: Vec<f64> = (0..params.len()).map(|i| 0.5 + i as f64).collect();
                let want = tree_eval(&e, &cols, &p, n);
                let got = Program::compile(&e).eval(&cols, &p, n);
                assert_eq!(got.len(), want.len(), "{f} on {n} rows");
                for (g, w) in got.iter().zip(&want) {
                    assert!(
                        g.to_bits() == w.to_bits() || (g.is_nan() && w.is_nan()),
                        "{f} on {n} rows: {g} != {w}"
                    );
                }
            }
        }
    }

    #[test]
    fn length_follows_the_shortest_input() {
        let cols = vec![vec![1.0; 10], vec![2.0; 4]];
        let e = parse_template("x + y + 1", &["x", "y"]).unwrap().0;
        assert_eq!(Program::compile(&e).eval(&cols, &[], 7).len(), 4);
        let e = parse_template("x + 1", &["x", "y"]).unwrap().0;
        assert_eq!(Program::compile(&e).eval(&cols, &[], 7).len(), 7);
        let e = parse_template("x + x", &["x", "y"]).unwrap().0;
        assert_eq!(Program::compile(&e).eval(&cols, &[], 7).len(), 10);
        let e = parse_template("2 + 1", &["x", "y"]).unwrap().0;
        assert_eq!(Program::compile(&e).eval(&cols, &[], 7), vec![3.0; 7]);
    }
}
/// Speed of programs against the tree walk, on a few formulas and sizes:
/// `cargo test --release -p regrex-core --lib eval_speed -- --ignored --nocapture`.
#[cfg(test)]
mod speed {
    use super::*;
    use crate::parse::parse_template;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn eval_speed() {
        let names = ["x", "y", "z"];
        for n in [64usize, 2000, 250_000] {
            let cols: Vec<Vec<f64>> = (0..3)
                .map(|c| {
                    (0..n)
                        .map(|r| 1.0 + ((r * 7 + c * 13) % 23) as f64 * 0.37)
                        .collect()
                })
                .collect();
            for f in [
                "x * y + z",
                "(x + y) * (y - z) / (x * z + 1) + x / y",
                "sqrt(x^2 + y^2) - exp(-z / 3)",
            ] {
                let e = parse_template(f, &names).unwrap().0;
                let reps = (20_000_000 / n).max(3);
                let time = |run: &dyn Fn() -> f64| {
                    let start = Instant::now();
                    let mut sink = 0.0;
                    for _ in 0..reps {
                        sink += run();
                    }
                    assert!(sink.is_finite());
                    start.elapsed().as_secs_f64() / reps as f64 * 1e6
                };
                let tree = time(&|| super::tests::tree_eval(&e, &cols, &[], n)[n / 2]);
                let program = Program::compile(&e);
                let compiled = time(&|| program.eval(&cols, &[], n)[n / 2]);
                println!(
                    "{n:>7} rows  {f:<42} tree {tree:>9.2} µs  program {compiled:>9.2} µs  ({:.1}x)",
                    tree / compiled
                );
            }
        }
    }
}
