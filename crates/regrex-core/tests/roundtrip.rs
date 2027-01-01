//! Property tests on random formulas: what Regrex writes it can read back,
//! canonical forms are stable, and the parser never panics on any text.
//!
//! The formulas come from a small seeded generator, so a failure is
//! reproducible and the test needs no extra dependency.

use regrex_core::expr::{BinaryOp, Expr, UnaryOp};
use regrex_core::parse::parse_expr;
use regrex_core::simplify::canonicalize;

const NAMES: [&str; 3] = ["x", "y", "rate"];
const CASES: usize = 5000;

/// xorshift64*, enough for test data.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

const UNARY: [UnaryOp; 11] = [
    UnaryOp::Neg,
    UnaryOp::Square,
    UnaryOp::Sqrt,
    UnaryOp::Exp,
    UnaryOp::Log,
    UnaryOp::Sin,
    UnaryOp::Cos,
    UnaryOp::Abs,
    UnaryOp::Year,
    UnaryOp::Month,
    UnaryOp::Day,
];

const BINARY: [BinaryOp; 7] = [
    BinaryOp::Add,
    BinaryOp::Sub,
    BinaryOp::Mul,
    BinaryOp::Div,
    BinaryOp::Pow,
    BinaryOp::IntDiv,
    BinaryOp::Mod,
];

/// A random formula over [`NAMES`] with constants written exactly in
/// decimal (whole numbers and halves), up to `depth` levels deep.
fn formula(rng: &mut Rng, depth: u32) -> Expr {
    if depth == 0 || rng.below(4) == 0 {
        return match rng.below(3) {
            0 => Expr::Const((rng.below(40) as f64 - 10.0) / 2.0),
            _ => Expr::Var(rng.below(NAMES.len() as u64) as usize),
        };
    }
    if rng.below(3) == 0 {
        let op = UNARY[rng.below(UNARY.len() as u64) as usize];
        Expr::unary(op, formula(rng, depth - 1))
    } else {
        let op = BINARY[rng.below(BINARY.len() as u64) as usize];
        Expr::binary(op, formula(rng, depth - 1), formula(rng, depth - 1))
    }
}

/// Whether `a` and `b` agree, to rounding, where both are defined.
fn same(a: f64, b: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

fn names() -> Vec<String> {
    NAMES.iter().map(|n| n.to_string()).collect()
}

#[test]
fn written_formulas_read_back_to_the_same_values() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let names = names();
    for case in 0..CASES {
        let e = formula(&mut rng, 4);
        let text = e.display_with(&names).to_string();
        let back = parse_expr(&text, &NAMES)
            .unwrap_or_else(|err| panic!("case {case}: cannot read back {text:?}: {err}"));
        // Written and read again, it gives the same text (the first round
        // may tidy it: `-0` becomes `0`).
        let tidy = back.display_with(&names).to_string();
        let again = parse_expr(&tidy, &NAMES).unwrap();
        assert_eq!(
            again.display_with(&names).to_string(),
            tidy,
            "case {case}: {text}"
        );
        for _ in 0..5 {
            let row: Vec<f64> = (0..NAMES.len()).map(|_| 10.0 * rng.unit() - 3.0).collect();
            let (a, b) = (e.eval_row(&row, &[]), back.eval_row(&row, &[]));
            assert!(
                same(a, b),
                "case {case}: {text} gives {a} and {b} at {row:?}"
            );
        }
    }
}

#[test]
fn canonical_forms_are_stable() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let names = names();
    for case in 0..CASES {
        let e = formula(&mut rng, 4);
        let once = canonicalize(&e);
        let twice = canonicalize(&once);
        assert_eq!(
            once.display_with(&names).to_string(),
            twice.display_with(&names).to_string(),
            "case {case}: {}",
            e.display_with(&names)
        );
    }
}

#[test]
fn the_parser_never_panics() {
    // Pieces of formulas glued at random: mostly invalid text.
    const PIECES: [&str; 32] = [
        "x", "y", "rate", "pi", "e", "1", "0.5", "1e300", "-", "+", "*", "/", "^", "(", ")",
        "sqrt(", "log(", "exp(", "floor(", "abs(", "div", "mod", "%", "//", "²", "³", "·", "×",
        " ", ",", "π", "é",
    ];
    let mut rng = Rng(42);
    for _ in 0..20 * CASES {
        let n = rng.below(12) as usize;
        let text: String = (0..n)
            .map(|_| PIECES[rng.below(PIECES.len() as u64) as usize])
            .collect();
        let _ = parse_expr(&text, &NAMES);
    }
}
