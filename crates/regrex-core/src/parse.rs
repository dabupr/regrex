//! Parsing formulas written as text, such as `0.5 * m * v^2`.
//!
//! Grammar (usual precedence, `^` binds tightest and is right-associative):
//!
//! ```text
//! expr  = term (("+" | "-") term)*
//! term  = unary (("*" | "/" | "div" | "//" | "mod" | "%") unary)*
//! unary = "-" unary | power
//! power = atom ("^" unary)?
//! atom  = number | name | name "(" expr ")" | "(" expr ")"
//! ```
//!
//! Functions: `sqrt`, `exp`, `log` (or `ln`), `sin`, `cos`, and `floor`
//! (`floor(a / b)` is the integer division `a div b`). `div` (or `//`) and
//! `mod` (or `%`) are the integer division and the remainder, unless a
//! variable has that name. Constants: `pi`
//! (or `π`) and `e`, unless a variable has that name. `·` and `×` also
//! multiply and `²`/`³` are powers.

use crate::expr::{BinaryOp, Expr, UnaryOp};
use std::fmt;

/// A formula that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// What went wrong.
    pub message: String,
    /// Character position in the input.
    pub position: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.message, self.position + 1)
    }
}

impl std::error::Error for ParseError {}

/// Parses `text` into an expression. Variable names map to `Expr::Var(i)`
/// by their position in `variables`.
///
/// ```
/// use regrex_core::parse::parse_expr;
/// let e = parse_expr("0.5 * m * v^2", &["m", "v"]).unwrap();
/// assert_eq!(e.eval_row(&[2.0, 3.0], &[]), 9.0);
/// ```
pub fn parse_expr(text: &str, variables: &[&str]) -> Result<Expr, ParseError> {
    parse(text, variables, None)
}

/// Parses a formula shape with constants to fit, such as `a * x^b`: every
/// name that is not a variable, a function, `pi` or `e` becomes a parameter
/// (`Expr::Param`), numbered in order of first appearance. Returns the
/// expression and the parameter names.
///
/// ```
/// use regrex_core::parse::parse_template;
/// let (e, params) = parse_template("a * x^b + a", &["x"]).unwrap();
/// assert_eq!(params, ["a", "b"]);
/// assert_eq!(e.eval_row(&[2.0], &[3.0, 2.0]), 15.0);
/// ```
pub fn parse_template(text: &str, variables: &[&str]) -> Result<(Expr, Vec<String>), ParseError> {
    let mut params = Vec::new();
    let e = parse(text, variables, Some(&mut params))?;
    Ok((e, params))
}

fn parse(
    text: &str,
    variables: &[&str],
    params: Option<&mut Vec<String>>,
) -> Result<Expr, ParseError> {
    let normalized = text.replace('²', "^2").replace('³', "^3");
    let tokens = with_spaced_names(tokenize(&normalized)?, &normalized, variables);
    let mut p = Parser {
        tokens,
        pos: 0,
        variables,
        params,
    };
    let e = p.expr()?;
    match p.peek() {
        None => Ok(e),
        // Something right after a complete value: an operator is missing,
        // or `x` was meant as a times sign.
        Some((t, at)) => Err(ParseError {
            message: match &t {
                Token::Name(n) if n == "x" || n == "X" => {
                    format!("unexpected {t}: write * to multiply")
                }
                Token::Name(_) | Token::Number(_) | Token::Open => {
                    format!("unexpected {t}: is an operator such as * missing before it?")
                }
                _ => format!("unexpected {t}"),
            },
            position: at,
        }),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Name(String),
    Op(char),
    Open,
    Close,
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Number(n) => write!(f, "number {n}"),
            Token::Name(n) => write!(f, "name {n:?}"),
            Token::Op('d') => write!(f, "\"//\""),
            Token::Op(c) => write!(f, "{c:?}"),
            Token::Open => write!(f, "\"(\""),
            Token::Close => write!(f, "\")\""),
        }
    }
}

/// `tokens` with the words of a column name that has spaces in it
/// (`total bill`, `Sales 2024`) joined into that one name, the longest one
/// that fits first.
fn with_spaced_names(
    tokens: Vec<(Token, usize)>,
    text: &str,
    variables: &[&str],
) -> Vec<(Token, usize)> {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let spaced: Vec<String> = variables
        .iter()
        .filter(|v| v.contains(char::is_whitespace))
        .map(|v| squash(v))
        .collect();
    if spaced.is_empty() {
        return tokens;
    }
    let chars: Vec<char> = text.chars().collect();
    let word = |t: &Token| matches!(t, Token::Name(_) | Token::Number(_));
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let (token, start) = &tokens[i];
        if !matches!(token, Token::Name(_)) {
            out.push(tokens[i].clone());
            i += 1;
            continue;
        }
        // The longest run of words from here that is a column's name.
        let mut found = None;
        let mut j = i + 1;
        while j < tokens.len() && word(&tokens[j].0) {
            let end = tokens.get(j + 1).map_or(chars.len(), |t| t.1);
            let words = squash(&chars[*start..end].iter().collect::<String>());
            if let Some(name) = spaced.iter().find(|v| **v == words) {
                found = Some((j, name.clone()));
            }
            j += 1;
        }
        match found {
            Some((last, name)) => {
                // The variable as it is written, which may have two spaces.
                let name = variables
                    .iter()
                    .find(|v| squash(v) == name)
                    .map_or(name, |v| v.to_string());
                out.push((Token::Name(name), *start));
                i = last + 1;
            }
            None => {
                out.push(tokens[i].clone());
                i += 1;
            }
        }
    }
    out
}

fn tokenize(text: &str) -> Result<Vec<(Token, usize)>, ParseError> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '.' {
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            // Scientific notation: 6.02e23, 1e-3.
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '-' || chars[j] == '+') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let s: String = chars[start..i].iter().collect();
            let n = s.parse::<f64>().map_err(|_| ParseError {
                message: format!("invalid number {s:?}"),
                position: start,
            })?;
            out.push((Token::Number(n), start));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            // `#` inside a name, for the columns Regrex reads from text:
            // `id#num` is the number in `id`, as reports write it.
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '#')
            {
                i += 1;
            }
            out.push((Token::Name(chars[start..i].iter().collect()), start));
            continue;
        }
        // A name in quotes or backticks, as any text: `"Sales (Q1)"`.
        if c == '"' || c == '`' {
            let Some(len) = chars[i + 1..].iter().position(|&q| q == c) else {
                return Err(ParseError {
                    message: format!("{c} is not closed"),
                    position: start,
                });
            };
            out.push((
                Token::Name(chars[i + 1..i + 1 + len].iter().collect()),
                start,
            ));
            i += len + 2;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            out.push((Token::Op('d'), start));
            i += 2;
            continue;
        }
        let token = match c {
            '+' | '-' | '*' | '/' | '^' | '%' | ',' => Token::Op(c),
            '·' | '×' => Token::Op('*'),
            '−' => Token::Op('-'),
            '÷' => Token::Op('/'),
            '(' => Token::Open,
            ')' => Token::Close,
            _ => {
                return Err(ParseError {
                    message: format!("unexpected character {c:?}"),
                    position: start,
                })
            }
        };
        out.push((token, start));
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    tokens: Vec<(Token, usize)>,
    pos: usize,
    variables: &'a [&'a str],
    /// When parsing a template, the names of the parameters found so far.
    params: Option<&'a mut Vec<String>>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<(Token, usize)> {
        self.tokens.get(self.pos).cloned()
    }

    fn end_position(&self) -> usize {
        self.tokens.last().map_or(0, |(_, p)| p + 1)
    }

    fn eat_op(&mut self, ops: &[char]) -> Option<char> {
        match self.tokens.get(self.pos) {
            Some((Token::Op(c), _)) if ops.contains(c) => {
                self.pos += 1;
                Some(*c)
            }
            _ => None,
        }
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.term()?;
        while let Some(op) = self.eat_op(&['+', '-']) {
            let rhs = self.term()?;
            let op = if op == '+' {
                BinaryOp::Add
            } else {
                BinaryOp::Sub
            };
            e = Expr::binary(op, e, rhs);
        }
        Ok(e)
    }

    fn term(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.unary()?;
        while let Some(op) = self.eat_term_op() {
            let rhs = self.unary()?;
            e = Expr::binary(op, e, rhs);
        }
        Ok(e)
    }

    /// `*`, `/`, `div` (`//`) or `mod` (`%`), if that comes next. `div` and
    /// `mod` are names, so they are operators only when no variable has
    /// that name.
    fn eat_term_op(&mut self) -> Option<BinaryOp> {
        let op = match self.tokens.get(self.pos)? {
            (Token::Op('*'), _) => BinaryOp::Mul,
            (Token::Op('/'), _) => BinaryOp::Div,
            (Token::Op('d'), _) => BinaryOp::IntDiv,
            (Token::Op('%'), _) => BinaryOp::Mod,
            (Token::Name(n), _) if !self.variables.contains(&n.as_str()) => match n.as_str() {
                "div" => BinaryOp::IntDiv,
                "mod" => BinaryOp::Mod,
                _ => return None,
            },
            _ => return None,
        };
        self.pos += 1;
        Some(op)
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.eat_op(&['-']).is_some() {
            let inner = self.unary()?;
            return Ok(match inner {
                Expr::Const(c) => Expr::Const(-c),
                other => Expr::unary(UnaryOp::Neg, other),
            });
        }
        if self.eat_op(&['+']).is_some() {
            return self.unary();
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, ParseError> {
        let base = self.atom()?;
        if self.eat_op(&['^']).is_some() {
            let exponent = self.unary()?;
            return Ok(Expr::binary(BinaryOp::Pow, base, exponent));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<Expr, ParseError> {
        let Some((token, at)) = self.peek() else {
            return Err(ParseError {
                message: "unexpected end of formula".into(),
                position: self.end_position(),
            });
        };
        self.pos += 1;
        match token {
            Token::Number(n) => Ok(Expr::Const(n)),
            Token::Open => {
                let e = self.expr()?;
                self.close(at)?;
                Ok(e)
            }
            Token::Name(name) => {
                if matches!(self.tokens.get(self.pos), Some((Token::Open, _))) {
                    let op = match name.as_str() {
                        "sqrt" => UnaryOp::Sqrt,
                        "exp" => UnaryOp::Exp,
                        "log" | "ln" => UnaryOp::Log,
                        "sin" => UnaryOp::Sin,
                        "cos" => UnaryOp::Cos,
                        "abs" => UnaryOp::Abs,
                        "max" | "min" => {
                            self.pos += 1;
                            let a = self.expr()?;
                            if self.eat_op(&[',']).is_none() {
                                return Err(ParseError {
                                    message: format!(
                                        "{name} takes two values or more: {name}(a, b)"
                                    ),
                                    position: at,
                                });
                            }
                            let op = if name == "max" {
                                BinaryOp::Max
                            } else {
                                BinaryOp::Min
                            };
                            // `max(a, b, c)` is `max(max(a, b), c)`.
                            let mut e = Expr::binary(op, a, self.expr()?);
                            while self.eat_op(&[',']).is_some() {
                                e = Expr::binary(op, e, self.expr()?);
                            }
                            self.close(at)?;
                            return Ok(e);
                        }
                        "floor" => {
                            self.pos += 1;
                            let arg = self.expr()?;
                            self.close(at)?;
                            return Ok(match arg {
                                Expr::Binary(BinaryOp::Div, a, b) => {
                                    Expr::Binary(BinaryOp::IntDiv, a, b)
                                }
                                other => Expr::binary(BinaryOp::IntDiv, other, Expr::Const(1.0)),
                            });
                        }
                        _ if self.variables.contains(&name.as_str()) => {
                            return Err(ParseError {
                                message: format!(
                                    "{name:?} is a variable, not a function (write {name} * (...))"
                                ),
                                position: at,
                            })
                        }
                        _ => {
                            return Err(ParseError {
                                message: format!("unknown function {name:?}"),
                                position: at,
                            })
                        }
                    };
                    self.pos += 1;
                    let arg = self.expr()?;
                    self.close(at)?;
                    return Ok(Expr::unary(op, arg));
                }
                if let Some(i) = self.variables.iter().position(|v| *v == name) {
                    return Ok(Expr::Var(i));
                }
                match name.as_str() {
                    "pi" | "π" => Ok(Expr::Const(std::f64::consts::PI)),
                    "e" => Ok(Expr::Const(std::f64::consts::E)),
                    _ if self.params.is_some() => {
                        let params = self.params.as_mut().expect("checked");
                        let i = params.iter().position(|p| *p == name).unwrap_or_else(|| {
                            params.push(name.clone());
                            params.len() - 1
                        });
                        Ok(Expr::Param(i))
                    }
                    _ => Err(ParseError {
                        message: format!("unknown variable {name:?}"),
                        position: at,
                    }),
                }
            }
            other => Err(ParseError {
                message: format!("unexpected {other}"),
                position: at,
            }),
        }
    }

    fn close(&mut self, opened_at: usize) -> Result<(), ParseError> {
        match self.tokens.get(self.pos) {
            Some((Token::Close, _)) => {
                self.pos += 1;
                Ok(())
            }
            _ => Err(ParseError {
                message: "missing \")\"".into(),
                position: opened_at,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simplify::canonicalize;

    fn parse(text: &str) -> Expr {
        parse_expr(text, &["m", "v", "t", "e_k"]).unwrap()
    }

    #[test]
    fn max_and_min_take_two_values() {
        let e = parse_expr("max(a, b + 1) - min(a, 3)", &["a", "b"]).unwrap();
        assert_eq!(
            e.display_with(&["a".into(), "b".into()]).to_string(),
            "max(a, b + 1) - min(a, 3)"
        );
        assert_eq!(e.eval_row(&[2.0, 5.0], &[]), 4.0);
        assert!(parse_expr("max(a)", &["a"]).is_err());
        // Three values or more (#512).
        let e = parse_expr("max(a, b, 3)", &["a", "b"]).unwrap();
        assert_eq!(
            e.display_with(&["a".into(), "b".into()]).to_string(),
            "max(a, b, 3)"
        );
        assert_eq!(e.eval_row(&[2.0, 1.0], &[]), 3.0);
    }

    #[test]
    fn names_with_spaces() {
        let vars = ["Sales Q1", "Costs Q1", "total bill", "tip", "Sales 2024"];
        let e = |t: &str| parse_expr(t, &vars).unwrap();
        let row = [100.0, 60.0, 20.0, 3.0, 7.0];
        assert_eq!(e("0.6 * Sales Q1").eval_row(&row, &[]), 60.0);
        assert_eq!(e("tip / total bill").eval_row(&row, &[]), 0.15);
        assert_eq!(e("2 * Sales 2024").eval_row(&row, &[]), 14.0);
        assert_eq!(e("`Costs Q1` + \"Sales Q1\"").eval_row(&row, &[]), 160.0);
        assert_eq!(e("Sales  Q1 - 1").eval_row(&row, &[]), 99.0);
        // A word alone is no column.
        assert!(parse_expr("0.6 * Sales", &vars).is_err());
        assert!(parse_expr("`Sales Q1", &vars).is_err());
    }

    #[test]
    fn integer_division_and_remainder() {
        let vars = ["train", "mod_count"];
        let e = |t: &str| parse_expr(t, &vars).unwrap();
        for text in [
            "500 + (train + 3) div 4",
            "500 + (train + 3) // 4",
            "500 + floor((train + 3) / 4)",
        ] {
            assert_eq!(e(text).to_string(), "500 + (x0 + 3) div 4", "{text}");
            assert_eq!(e(text).eval_row(&[205.0, 0.0], &[]), 552.0, "{text}");
        }
        assert_eq!(e("train mod 1000").eval_row(&[9205.0, 0.0], &[]), 205.0);
        assert_eq!(e("train % 1000").eval_row(&[9205.0, 0.0], &[]), 205.0);
        assert_eq!(e("floor(train)").eval_row(&[2.7, 0.0], &[]), 2.0);
        // Same precedence as * and /, left to right.
        assert_eq!(e("train div 10 * 2").eval_row(&[95.0, 0.0], &[]), 18.0);
        // A variable may be called like an operator, without the operator.
        let e = parse_expr("div + 1", &["div"]).unwrap();
        assert_eq!(e.eval_row(&[2.0], &[]), 3.0);
    }

    #[test]
    fn precedence_and_associativity() {
        let e = parse("1 + 2 * 3 ^ 2");
        assert_eq!(e.eval_row(&[], &[]), 19.0);
        let e = parse("2 ^ 3 ^ 2");
        assert_eq!(e.eval_row(&[], &[]), 512.0);
        let e = parse("8 / 4 / 2");
        assert_eq!(e.eval_row(&[], &[]), 1.0);
        // As in maths, -2^2 is -(2^2).
        let e = parse("-2 ^ 2");
        assert_eq!(e.eval_row(&[], &[]), -4.0);
        let e = parse("10 - 3 - 2");
        assert_eq!(e.eval_row(&[], &[]), 5.0);
    }

    #[test]
    fn variables_functions_and_constants() {
        let e = parse("0.5 · m × v²");
        assert_eq!(e.eval_row(&[2.0, 3.0, 0.0, 0.0], &[]), 9.0);
        let e = parse("2 * pi * sqrt(t / 9.81)");
        assert!(
            (e.eval_row(&[0.0, 0.0, 9.81, 0.0], &[]) - 2.0 * std::f64::consts::PI).abs() < 1e-12
        );
        let e = parse("exp(-t) + ln(e) + e_k");
        assert!((e.eval_row(&[0.0, 0.0, 0.0, 1.0], &[]) - 3.0).abs() < 1e-12);
        assert_eq!(parse("6.02e23").eval_row(&[], &[]), 6.02e23);
    }

    #[test]
    fn equivalent_formulas_have_the_same_canonical_form() {
        let a = canonicalize(&parse("0.5 * m * v^2"));
        let b = canonicalize(&parse("v * v * m / 2"));
        // Both evaluate the same; the canonical form of the first is the
        // reference display.
        assert_eq!(a.to_string(), "0.5 * x0 * x1^2");
        assert_eq!(a.eval_row(&[3.0, 4.0], &[]), b.eval_row(&[3.0, 4.0], &[]));
    }

    #[test]
    fn reads_a_name_with_a_hash_as_reports_write_it() {
        let e = parse_expr("60 * id#num + 1", &["id#num"]).unwrap();
        assert_eq!(e.eval_row(&[2.0], &[]), 121.0);
    }

    #[test]
    fn helpful_errors() {
        let err = |t: &str| parse_expr(t, &["m"]).unwrap_err().to_string();
        assert_eq!(err("m +"), "unexpected end of formula (at character 4)");
        assert_eq!(err("(m"), "missing \")\" (at character 1)");
        assert_eq!(err("foo(m)"), "unknown function \"foo\" (at character 1)");
        assert_eq!(err("x * 2"), "unknown variable \"x\" (at character 1)");
        assert_eq!(err("m $ 2"), "unexpected character '$' (at character 3)");
        assert_eq!(
            err("m 2"),
            "unexpected number 2: is an operator such as * missing before it? (at character 3)"
        );
        assert_eq!(
            err("m x a"),
            "unexpected name \"x\": write * to multiply (at character 3)"
        );
        assert_eq!(
            parse_expr("a ÷ b", &["a", "b"]).unwrap(),
            parse_expr("a / b", &["a", "b"]).unwrap()
        );
        assert!(err("m(2)").contains("is a variable, not a function"));
    }
}
