//! Recognising library formulas in formulas found from data.
//!
//! [`Library::identify`] compares a candidate (any function of some input
//! columns) with every formula of the library: it tries each way of
//! assigning the candidate's inputs to the formula's variables, and checks
//! numerically that both give the same values. Two kinds of partial match
//! are also found:
//!
//! - one variable of the formula is a fixed value in the data (VAT at
//!   `t = 0.21` in `tax = p * t`);
//! - one library constant takes another value (`g = 10` instead of
//!   `9.80665` in free fall).
//!
//! Column names are compared with each formula's symbols and aliases to rank
//! matches, so `price * quantity` is called a line total, not Ohm's law.

use crate::{Expr, Formula, Library};

/// How a variable of a library formula is given by the candidate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Binding {
    /// Input `i` of the candidate.
    Input(usize),
    /// A fixed value in the data (for example a tax rate of 0.21).
    Value(f64),
}

/// A library constant that has another value in the data.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangedConstant {
    /// Constant id, such as `g`.
    pub id: String,
    /// Its value in the library.
    pub library_value: f64,
    /// The value the data uses.
    pub value: f64,
}

/// A library formula that computes the same values as a candidate.
#[derive(Debug, Clone)]
pub struct Match<'a> {
    /// The formula.
    pub formula: &'a Formula,
    /// For each variable of the formula, in declaration order.
    pub variables: Vec<Binding>,
    /// Library constants with another value (at most one).
    pub changed_constant: Option<ChangedConstant>,
    /// How many of the candidate's column names (and the output name) agree
    /// with the formula's symbols, names or aliases.
    pub name_score: usize,
}

impl Match<'_> {
    /// Whether the candidate is exactly the library formula, with every
    /// variable given by a column and the library's constants.
    pub fn is_exact(&self) -> bool {
        self.changed_constant.is_none()
            && self
                .variables
                .iter()
                .all(|b| matches!(b, Binding::Input(_)))
    }
}

impl Match<'_> {
    /// Whether every value fixed in the data has at most 3 significant
    /// digits (0.21, 9.81, 1440).
    fn plain_values(&self) -> bool {
        self.variables.iter().all(|b| match b {
            Binding::Input(_) => true,
            Binding::Value(v) => *v == 0.0 || (round_sig(*v, 3) - v).abs() <= 1e-9 * v.abs(),
        })
    }
}

/// Number of test points.
const POINTS: usize = 24;
/// Relative tolerance for two values to be equal.
const REL_TOL: f64 = 1e-6;

impl Library {
    /// Finds the library formulas that compute the same values as
    /// `candidate`, best first.
    ///
    /// `candidate` takes the values of its inputs, named `input_names`;
    /// `output_name` is the name of the computed column, when known. Inputs
    /// are tried with values between 0.5 and 2 (the formulas are compared as
    /// functions, not on the user's data).
    ///
    /// Generic formulas (one operation, no constants) are only returned when
    /// a column name agrees with the formula, so a plain product is not
    /// labelled with every product law of physics.
    ///
    /// ```
    /// use regrex_formulas::Library;
    ///
    /// let lib = Library::builtin();
    /// let found = lib.identify(&|x: &[f64]| 0.5 * x[0] * x[1] * x[1], &["mass", "speed"], Some("energy"));
    /// assert_eq!(found[0].formula.id, "kinetic_energy");
    /// assert!(found[0].is_exact());
    /// ```
    pub fn identify<'a>(
        &'a self,
        candidate: &dyn Fn(&[f64]) -> f64,
        input_names: &[&str],
        output_name: Option<&str>,
    ) -> Vec<Match<'a>> {
        let n = input_names.len();
        if n == 0 {
            return Vec::new();
        }
        let points = test_points(n);
        let wanted: Vec<f64> = points.iter().map(|p| candidate(p)).collect();
        if wanted.iter().filter(|w| w.is_finite()).count() < POINTS / 2 {
            return Vec::new();
        }
        // `a * b` matches "relativistic momentum" too, because `v^2 / c^2`
        // vanishes at the test points: a candidate this plain is only named
        // with hints from column names, whatever formula it matches.
        let plain = is_plain(&points, &wanted);
        let mut out = Vec::new();
        for formula in &self.formulas {
            let nv = formula.variables.len();
            if nv != n && nv != n + 1 {
                continue;
            }
            for assignment in assignments(n, nv) {
                if let Some(m) = match_with(formula, &assignment, &points, &wanted) {
                    let name_score = name_score(formula, &assignment, input_names, output_name);
                    let m = Match { name_score, ..m };
                    // A plain candidate is named only by a law it is
                    // exactly: `c = a + b` is no law of cosines with
                    // γ = π, though the names agree.
                    // Columns named by a single letter (`a`, `b`, `c`)
                    // agree with too many symbols to name a plain one.
                    let worded = || {
                        let words: Vec<&str> = input_names
                            .iter()
                            .map(|n| if n.chars().count() > 1 { *n } else { "" })
                            .collect();
                        let out = output_name.filter(|n| n.chars().count() > 1);
                        self::name_score(formula, &assignment, &words, out) >= 2
                    };
                    // A common shape (`a * b`) is named only when the
                    // computed column is named like the formula's output
                    // too: `Cost = Duration * Rate` is no traffic in erlangs.
                    let output_agrees = output_name.is_none_or(|o| {
                        let q = &formula.output;
                        names_agree(o, &q.symbol, &q.name, &q.aliases)
                    });
                    if plausible(&m, output_agrees)
                        && (!plain || (m.name_score >= 2 && m.is_exact() && worded()))
                    {
                        out.push(m);
                    }
                }
            }
        }
        // A value fixed in the data that is a plain number (a rate of 0.21)
        // names the formula better than one that isn't (0.265823): `0.21 *
        // price` is a tax on a net price, not the tax contained in a gross
        // one, though `price` may name either (#548).
        let rank = |m: &Match<'_>| m.name_score.saturating_sub(usize::from(!m.plain_values()));
        out.sort_by(|a, b| {
            rank(b)
                .cmp(&rank(a))
                .then(b.plain_values().cmp(&a.plain_values()))
                .then(b.name_score.cmp(&a.name_score))
                .then(b.is_exact().cmp(&a.is_exact()))
                .then(a.formula.variables.len().cmp(&b.formula.variables.len()))
        });
        out
    }
}

/// Whether the candidate's values are those of one input, or of a sum,
/// difference, product or quotient of two.
fn is_plain(points: &[Vec<f64>], wanted: &[f64]) -> bool {
    let n = points.first().map_or(0, Vec::len);
    let fits = |f: &dyn Fn(&[f64]) -> f64| {
        points
            .iter()
            .zip(wanted)
            .filter(|(_, w)| w.is_finite())
            .all(|(p, &w)| close(f(p), w))
    };
    (0..n).any(|i| fits(&|p| p[i]))
        || (0..n).any(|i| {
            (0..n).filter(|&j| j != i).any(|j| {
                fits(&|p| p[i] + p[j])
                    || fits(&|p| p[i] - p[j])
                    || fits(&|p| p[i] * p[j])
                    || fits(&|p| p[i] / p[j])
            })
        })
}

/// Pseudo-random points in `[0.5, 2)`, the same every time.
fn test_points(n: usize) -> Vec<Vec<f64>> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..POINTS)
        .map(|_| {
            (0..n)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    0.5 + 1.5 * ((state >> 11) as f64 / (1u64 << 53) as f64)
                })
                .collect()
        })
        .collect()
}

/// Every injective map from `n` inputs to `nv` variables, as the variable of
/// each input.
fn assignments(n: usize, nv: usize) -> Vec<Vec<usize>> {
    fn go(n: usize, nv: usize, current: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if current.len() == n {
            out.push(current.clone());
            return;
        }
        for v in 0..nv {
            if !current.contains(&v) {
                current.push(v);
                go(n, nv, current, out);
                current.pop();
            }
        }
    }
    let mut out = Vec::new();
    if n <= 5 {
        go(n, nv, &mut Vec::new(), &mut out);
    }
    out
}

fn close(got: f64, want: f64) -> bool {
    got.is_finite() && (got - want).abs() <= REL_TOL * want.abs().max(1e-12)
}

/// Checks `formula` against the candidate's values with inputs assigned by
/// `assignment`; a variable left over, or one changed constant, is solved.
fn match_with<'a>(
    formula: &'a Formula,
    assignment: &[usize],
    points: &[Vec<f64>],
    wanted: &[f64],
) -> Option<Match<'a>> {
    let nv = formula.variables.len();
    let leftover = (0..nv).find(|v| !assignment.contains(v));
    let vars_at = |point: &[f64], extra: f64| {
        let mut vars = vec![extra; nv];
        for (input, &v) in assignment.iter().enumerate() {
            vars[v] = point[input];
        }
        vars
    };
    let agrees = |expr: &Expr, extra: f64| {
        let mut compared = 0;
        for (p, &w) in points.iter().zip(wanted) {
            if !w.is_finite() {
                continue;
            }
            if !close(expr.eval(&vars_at(p, extra)), w) {
                return false;
            }
            compared += 1;
        }
        compared >= POINTS / 2
    };
    let bindings = |extra: f64| {
        (0..nv)
            .map(|v| match assignment.iter().position(|&a| a == v) {
                Some(input) => Binding::Input(input),
                None => Binding::Value(extra),
            })
            .collect()
    };
    let first = points
        .iter()
        .zip(wanted)
        .find(|(_, w)| w.is_finite())
        .map(|(p, &w)| (p.clone(), w))?;

    if leftover.is_none() {
        if agrees(&formula.expr, 0.0) {
            return Some(Match {
                formula,
                variables: bindings(0.0),
                changed_constant: None,
                name_score: 0,
            });
        }
        // One library constant with another value (g = 10).
        let mut ids: Vec<&str> = formula.expr.constants();
        ids.dedup();
        for id in ids {
            let library_value = constant_value(&formula.expr, id)?;
            let solved = solve(
                |c| replace_constant(&formula.expr, id, c).eval(&vars_at(&first.0, 0.0)),
                first.1,
                library_value,
            )?;
            let value = round_sig(solved, 6);
            let changed = replace_constant(&formula.expr, id, value);
            if close(value, library_value) || !agrees(&changed, 0.0) {
                continue;
            }
            return Some(Match {
                formula,
                variables: bindings(0.0),
                changed_constant: Some(ChangedConstant {
                    id: id.to_string(),
                    library_value,
                    value,
                }),
                name_score: 0,
            });
        }
        return None;
    }

    // One variable is a fixed value in the data.
    let solved = solve(|x| formula.expr.eval(&vars_at(&first.0, x)), first.1, 1.0)?;
    let value = round_sig(solved, 6);
    agrees(&formula.expr, value).then(|| Match {
        formula,
        variables: bindings(value),
        changed_constant: None,
        name_score: 0,
    })
}

/// Solves `f(x) = target` by the secant method, starting near `start`.
fn solve(f: impl Fn(f64) -> f64, target: f64, start: f64) -> Option<f64> {
    let g = |x: f64| f(x) - target;
    for s in [start, -start, 0.1 * start, 10.0 * start] {
        let (mut x0, mut x1) = (s, s * 1.1 + 1e-3);
        let (mut g0, mut g1) = (g(x0), g(x1));
        for _ in 0..80 {
            if !g0.is_finite() || !g1.is_finite() || g1 == g0 {
                break;
            }
            if g1.abs() <= 1e-13 * target.abs().max(1e-12) {
                return Some(x1);
            }
            let x2 = x1 - g1 * (x1 - x0) / (g1 - g0);
            (x0, g0) = (x1, g1);
            x1 = x2;
            g1 = g(x1);
        }
        if g1.is_finite() && g1.abs() <= 1e-9 * target.abs().max(1e-12) {
            return Some(x1);
        }
    }
    None
}

fn round_sig(x: f64, digits: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let scale = 10f64.powi(digits - 1 - x.abs().log10().floor() as i32);
    (x * scale).round() / scale
}

fn constant_value(e: &Expr, id: &str) -> Option<f64> {
    match e {
        Expr::Const { id: c, value, .. } if c == id => Some(*value),
        Expr::Neg(a) => constant_value(a, id),
        Expr::Binary(_, a, b) => constant_value(a, id).or_else(|| constant_value(b, id)),
        Expr::Call(_, args) => args.iter().find_map(|a| constant_value(a, id)),
        _ => None,
    }
}

fn replace_constant(e: &Expr, id: &str, value: f64) -> Expr {
    match e {
        Expr::Const { id: c, .. } if c == id => Expr::Num(value),
        Expr::Neg(a) => Expr::Neg(Box::new(replace_constant(a, id, value))),
        Expr::Binary(op, a, b) => Expr::Binary(
            *op,
            Box::new(replace_constant(a, id, value)),
            Box::new(replace_constant(b, id, value)),
        ),
        Expr::Call(f, args) => Expr::Call(
            *f,
            args.iter()
                .map(|a| replace_constant(a, id, value))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whether a match is likely to be meaningful rather than a numerical
/// coincidence. A shape alone says little: `target / (g * z)` has the shape
/// of a payback period and `m * g * z` that of the heat to warm a body. So
/// every match needs column names that agree with the formula, and more of
/// them the more common its shape.
fn plausible(m: &Match<'_>, output_agrees: bool) -> bool {
    let inputs = m
        .variables
        .iter()
        .filter(|b| matches!(b, Binding::Input(_)))
        .count();
    if let Some(c) = &m.changed_constant {
        let ratio = c.value / c.library_value;
        return m.name_score >= 1 && (0.5..=2.0).contains(&ratio);
    }
    if !m.is_exact() {
        // A fixed value turns any product law into `c * a * b`: every input
        // and the output must be named like the formula's (`vat = 0.21 *
        // net` is a tax amount), not `target = 0.159155 * n * h` a compute
        // cost because `n` and `h` are its symbols.
        let positive = m.variables.iter().all(|b| match b {
            Binding::Value(v) => *v > 0.0,
            Binding::Input(_) => true,
        });
        return m.name_score >= (inputs + 1).max(2) && positive;
    }
    if is_generic(m.formula) {
        // `a + b` and `a * b / c` are everywhere: one shared word such as
        // "total" is not enough to call it "capacitors in parallel", and
        // each column of a product of three must be named like the
        // formula's.
        // With two inputs, every column and the output must agree:
        // `Cost = Duration * Rate` is neither traffic in erlangs
        // (duration, rate) nor an inventory's carrying cost (cost, rate).
        return if inputs > 2 {
            m.name_score >= inputs
        } else {
            output_agrees && m.name_score > inputs
        };
    }
    m.name_score >= 1
}

/// A formula of sums, products and quotients of its variables, with no
/// constants or numbers, such as `a * b` or `c / (a * m)`: too common to
/// name without hints from column names.
fn is_generic(formula: &Formula) -> bool {
    formula
        .operators()
        .iter()
        .all(|op| ["+", "-", "*", "/", "neg"].contains(op))
        && formula.expr.constants().is_empty()
        && !has_number(&formula.expr)
}

fn has_number(e: &Expr) -> bool {
    match e {
        Expr::Num(x) => *x != 1.0,
        Expr::Neg(a) => has_number(a),
        Expr::Binary(_, a, b) => has_number(a) || has_number(b),
        Expr::Call(_, args) => args.iter().any(has_number),
        _ => false,
    }
}

/// Lowercase, without a unit suffix such as ` (m/s)`, with spaces and dashes
/// as underscores.
fn normalize(name: &str) -> String {
    let base = name.split(['(', '[']).next().unwrap_or(name);
    base.trim().to_lowercase().replace([' ', '-'], "_")
}

/// Whether a column name refers to a quantity with this symbol, name and
/// aliases: equal after normalizing, or one is a whole word of the other
/// (`vat` and `vat_amount`, `net` and `net amount`).
fn names_agree(column: &str, symbol: &str, name: &str, aliases: &[String]) -> bool {
    let col = normalize(column);
    if col.is_empty() {
        return false;
    }
    if col == normalize(symbol) {
        return true;
    }
    let words = |s: &str| -> Vec<String> {
        s.split('_')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let col_words = words(&col);
    std::iter::once(name)
        .chain(aliases.iter().map(String::as_str))
        .map(normalize)
        .any(|a| {
            a == col
                || (col.len() >= 3 && words(&a).contains(&col))
                || (a.len() >= 3 && col_words.contains(&a))
        })
}

fn name_score(
    formula: &Formula,
    assignment: &[usize],
    input_names: &[&str],
    output_name: Option<&str>,
) -> usize {
    let mut score = 0;
    for (input, &v) in assignment.iter().enumerate() {
        let q = &formula.variables[v];
        if names_agree(input_names[input], &q.symbol, &q.name, &q.aliases) {
            score += 1;
        }
    }
    if let Some(out) = output_name {
        let q = &formula.output;
        if names_agree(out, &q.symbol, &q.name, &q.aliases) {
            score += 1;
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> &'static Library {
        Library::builtin()
    }

    #[test]
    fn exact_match_with_names() {
        let found = lib().identify(&|x| x[0] * x[1], &["price", "quantity"], Some("total"));
        assert_eq!(found[0].formula.id, "line_total");
        assert!(found[0].is_exact());
        assert_eq!(
            found[0].variables,
            vec![Binding::Input(0), Binding::Input(1)]
        );
    }

    #[test]
    fn generic_formulas_need_a_name_hint() {
        let found = lib().identify(&|x| x[0] * x[1], &["foo", "bar"], Some("baz"));
        assert!(
            found.iter().all(|m| !is_generic(m.formula)),
            "{:?}",
            found.iter().map(|m| &m.formula.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_variable_fixed_in_the_data() {
        let found = lib().identify(&|x| 0.21 * x[0], &["net"], Some("vat"));
        let m = found
            .iter()
            .find(|m| m.formula.id == "tax_amount")
            .expect("tax amount");
        assert_eq!(m.variables, vec![Binding::Input(0), Binding::Value(0.21)]);
        assert!(!m.is_exact());
    }

    #[test]
    fn single_letters_name_no_plain_formula() {
        let found = lib().identify(&|x| x[1] / x[0], &["a", "c"], Some("b"));
        assert!(
            found.is_empty(),
            "{:?}",
            found
                .iter()
                .map(|m| m.formula.id.as_str())
                .collect::<Vec<_>>()
        );
        // Words still do.
        let found = lib().identify(&|x| x[0] * x[1], &["price", "quantity"], Some("total"));
        assert_eq!(found[0].formula.id, "line_total");
    }

    #[test]
    fn a_plain_sum_is_no_degenerate_law() {
        let lib = Library::builtin();
        let found = lib.identify(&|x: &[f64]| x[0] + x[1], &["a", "b"], Some("c"));
        assert!(
            found.iter().all(|m| m.is_exact()),
            "{:?}",
            found
                .iter()
                .map(|m| m.formula.id.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_changed_constant() {
        // Free fall with g = 10.
        let found = lib().identify(&|x| 5.0 * x[0] * x[0], &["t"], Some("distance"));
        let m = found
            .iter()
            .find(|m| m.changed_constant.as_ref().is_some_and(|c| c.id == "g"))
            .expect("a match with g changed");
        assert_eq!(m.changed_constant.as_ref().unwrap().value, 10.0);
    }

    #[test]
    fn one_shared_word_does_not_name_a_generic_formula() {
        // "total" appears in "total capacitance", but net + vat is not about
        // capacitors.
        let found = lib().identify(&|x| x[0] + x[1], &["net", "vat"], Some("total"));
        let ids: Vec<&str> = found.iter().map(|m| m.formula.id.as_str()).collect();
        assert!(!ids.contains(&"capacitors_in_parallel"), "{ids:?}");
    }

    #[test]
    fn argument_order_does_not_matter() {
        let found = lib().identify(&|x| 0.5 * x[1] * x[0] * x[0], &["v", "m"], None);
        assert_eq!(found[0].formula.id, "kinetic_energy");
        assert_eq!(
            found[0].variables,
            vec![Binding::Input(1), Binding::Input(0)]
        );
    }

    #[test]
    fn a_plain_product_is_not_a_limit_of_a_physics_formula() {
        // m * v / sqrt(1 - v^2 / c^2) is m * v at everyday speeds.
        let found = lib().identify(
            &|x: &[f64]| x[0] * x[1],
            &["capacity", "occupancy_pct"],
            Some("passengers"),
        );
        assert!(
            found
                .iter()
                .all(|m| m.formula.id != "relativistic_momentum"),
            "{:?}",
            found.iter().map(|m| &m.formula.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_shape_alone_gives_no_name() {
        // From the Feynman datasets: none of these is about payback periods,
        // compute costs or the rotation of the Earth.
        let none = |f: &dyn Fn(&[f64]) -> f64, inputs: &[&str], output| {
            let found = lib().identify(f, inputs, Some(output));
            assert!(
                found.is_empty(),
                "{inputs:?} -> {output}: {:?}",
                found.iter().map(|m| &m.formula.id).collect::<Vec<_>>()
            );
        };
        none(&|x| x[0] / (x[1] * x[2]), &["target", "m", "z"], "g");
        none(&|x| x[0] / (x[1] * x[2]), &["target", "g", "z"], "m");
        none(&|x| x[0] * x[1] * x[2], &["mob", "T", "kb"], "target");
        none(&|x| 0.159155 * x[0] * x[1], &["n", "h"], "target");
        none(
            &|x| std::f64::consts::TAU * x[0] / x[1],
            &["target", "h"],
            "n",
        );
    }

    #[test]
    fn a_line_total_is_named_in_other_languages() {
        for (q, p, total) in [
            ("Cantidad", "Precio", "Importe"),
            ("quantité", "prix", "montant"),
            ("Menge", "Preis", "Betrag"),
        ] {
            let found = lib().identify(&|x| x[0] * x[1], &[q, p], Some(total));
            assert_eq!(
                found.first().map(|m| m.formula.id.as_str()),
                Some("line_total"),
                "{total}"
            );
        }
    }

    #[test]
    fn a_plain_rate_names_the_tax_on_a_net_price() {
        let found = lib().identify(&|x| 0.21 * x[0], &["price"], Some("vat"));
        assert_eq!(found[0].formula.id, "tax_amount");
    }

    #[test]
    fn a_common_shape_needs_the_output_named_too() {
        // "duration" and "rate" are aliases of the erlang formula's inputs,
        // but a cost is no traffic.
        let found = lib().identify(&|x| x[0] * x[1], &["Duration", "Rate"], Some("Cost"));
        assert!(
            found
                .iter()
                .all(|m| m.formula.id != "erlang_traffic"
                    && m.formula.id != "inventory_carrying_cost"),
            "{:?}",
            found.iter().map(|m| &m.formula.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn column_names_pick_the_formula() {
        let found = lib().identify(&|x| x[0] * x[1] * x[2], &["m", "g", "z"], Some("target"));
        assert_eq!(found[0].formula.id, "gravitational_potential_energy_g");
        let found = lib().identify(
            &|x| 100.0 - 100.0 * x[0] / x[1],
            &["net", "subtotal"],
            Some("discount_pct"),
        );
        assert_eq!(found[0].formula.id, "discount_percent");
    }

    #[test]
    fn unknown_formulas_give_nothing() {
        assert!(lib()
            .identify(&|x| x[0].sin() * 7.3 + x[1].powi(5), &["a", "b"], None)
            .is_empty());
    }
}
