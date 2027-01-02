//! One line per relation.
//!
//! When `target = m * g * z`, the scan explains every column of it, each
//! solved for itself: `m = target / (g * z)`, `g = target / (m * z)` and so
//! on. [`same_relations`] tells which of the formulas found are such
//! rearrangements of another one, so a report can show the relation once,
//! with the other forms as alternatives.

use crate::expr::{BinaryOp, Expr};
use crate::scan::{check_formula, DerivedColumn, ScanConfig, Table};

/// Share of the rows a formula matches on which another must hold too to be
/// the same relation.
const SAME_ROWS: f64 = 0.9;

/// For each formula of `derived`, found in `table`, the index (in
/// `derived`) of the formula it is another form of, or `None` for the form
/// to show.
///
/// Two formulas are forms of one relation when they link the same columns
/// and each holds on the rows where the other does. Of each relation, the
/// form shown is the one for a column named like a result (`target`,
/// `total`, `y`…), then the simplest, then the one for the column furthest
/// right. Copies, formulas per regime, formulas between rows and columns
/// with two formulas are always shown.
///
/// ```
/// use regrex_core::{same_relations, scan, ScanConfig, Table};
///
/// let m: Vec<f64> = (1..=30).map(|i| i as f64).collect();
/// let v: Vec<f64> = (1..=30).map(|i| (i * 7 % 11 + 1) as f64).collect();
/// let p: Vec<f64> = m.iter().zip(&v).map(|(m, v)| m * v).collect();
/// let table = Table {
///     names: vec!["m".into(), "v".into(), "p".into()],
///     columns: vec![m, v, p],
///     ..Table::default()
/// };
/// let found = scan(&table, &ScanConfig::default());
/// let same = same_relations(&table, &found);
/// let shown: Vec<&str> = found
///     .iter()
///     .zip(&same)
///     .filter(|(_, s)| s.is_none())
///     .map(|(d, _)| d.formula_text.as_str())
///     .collect();
/// assert_eq!(shown, ["m * v"]);
/// ```
pub fn same_relations(table: &Table, derived: &[DerivedColumn]) -> Vec<Option<usize>> {
    let n = derived.len();
    let plain = |d: &DerivedColumn| !d.copy && d.regime.is_none() && !d.steps && d.other.is_none();
    let columns = |d: &DerivedColumn| {
        let mut c = d.inputs.clone();
        c.push(d.target);
        c.sort_unstable();
        c.dedup();
        c
    };
    let sets: Vec<Vec<usize>> = derived.iter().map(columns).collect();
    // Rows each formula holds on: the rows it could be checked on, less its
    // exceptions. The exceptions already account for an approximate
    // relation's error and for how the column is rounded ("truncated",
    // "within 0.2"), which the plain tolerance of the column does not.
    let holds: Vec<Vec<usize>> = derived
        .iter()
        .map(|d| {
            (0..table.n_rows())
                .filter(|&r| {
                    table.columns[d.target][r].is_finite()
                        && d.inputs.iter().all(|&c| table.columns[c][r].is_finite())
                        && d.exceptions.binary_search(&r).is_err()
                })
                .collect()
        })
        .collect();
    let same = |i: usize, j: usize| {
        if !plain(&derived[i]) || !plain(&derived[j]) || sets[i] != sets[j] {
            return false;
        }
        let (a, b) = (&holds[i], &holds[j]);
        let both = a.iter().filter(|r| b.binary_search(r).is_ok()).count() as f64;
        both >= SAME_ROWS * a.len() as f64 && both >= SAME_ROWS * b.len() as f64
    };
    // Groups of forms of one relation, by union-find.
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            if same(i, j) {
                let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                parent[a] = b;
            }
        }
    }
    let mut shown: Vec<Option<usize>> = vec![None; n];
    for i in 0..n {
        let r = root(&mut parent, i);
        let best = shown[r].map_or(i, |b| {
            if better(table, &derived[i], &derived[b]) {
                i
            } else {
                b
            }
        });
        shown[r] = Some(best);
    }
    (0..n)
        .map(|i| {
            let best = shown[root(&mut parent, i)].expect("every group has a form");
            (best != i).then_some(best)
        })
        .collect()
}

/// `derived` with the formula of a column that is only another form of a
/// relation shown for another column (`Revenue = Cost + Margin`, under
/// `Margin = Revenue - Cost`) replaced by that column solved from a second
/// relation that no formula gives for it (`Revenue = Units * Unit price`,
/// found only as `Unit price = Revenue / Units`), when it holds on as many
/// rows (#456). Each relation can then be shown for the column it
/// computes. Only relations of two columns by one operation are solved.
pub fn solved_for_their_columns(
    table: &Table,
    derived: &[DerivedColumn],
    config: &ScanConfig,
) -> Vec<DerivedColumn> {
    let same = same_relations(table, derived);
    let plain = |d: &DerivedColumn| !d.copy && d.regime.is_none() && !d.steps && d.other.is_none();
    let mut out = derived.to_vec();
    for (i, d) in derived.iter().enumerate() {
        if same[i].is_none() || !plain(d) {
            continue;
        }
        let c = d.target;
        for (s, shown) in derived.iter().enumerate() {
            let group_has_c = (0..derived.len())
                .any(|j| (j == s || same[j] == Some(s)) && derived[j].target == c);
            if same[s].is_some() || !plain(shown) || !shown.inputs.contains(&c) || group_has_c {
                continue;
            }
            let Some(e) = solved_for(&shown.formula, shown.target, c) else {
                continue;
            };
            // Only a column the others give exactly is computed from them:
            // `Women = Total * ShareWomen` holds only within Women's
            // rounding, as the share was rounded from `Women / Total`.
            if !exactly(table, c, &e) {
                continue;
            }
            let solved = check_formula(table, c, &e, config);
            if solved.checked == shown.checked && solved.matched >= shown.matched {
                out[i] = solved;
                break;
            }
        }
    }
    out
}

/// Whether `formula` gives column `c` exactly (up to floating point) on
/// every row where they all have values.
fn exactly(table: &Table, c: usize, formula: &Expr) -> bool {
    let y = &table.columns[c];
    let values = formula.eval(&table.columns, &[], table.n_rows());
    y.iter()
        .zip(&values)
        .all(|(y, v)| !y.is_finite() || !v.is_finite() || (y - v).abs() <= 1e-9 * y.abs().max(1.0))
}

/// `target = formula`, of two columns by one operation, solved for column
/// `c`: `t = a / b` gives `a = t * b` and `b = a / t`.
fn solved_for(formula: &Expr, target: usize, c: usize) -> Option<Expr> {
    let Expr::Binary(op, a, b) = formula else {
        return None;
    };
    let (Expr::Var(a), Expr::Var(b)) = (a.as_ref(), b.as_ref()) else {
        return None;
    };
    let (a, b, t) = (*a, *b, target);
    let bin = |op, x: usize, y: usize| Expr::binary(op, Expr::Var(x), Expr::Var(y));
    use BinaryOp::{Add, Div, Mul, Sub};
    match (op, c == a, c == b) {
        (Div, true, false) => Some(bin(Mul, b, t)),
        (Div, false, true) => Some(bin(Div, a, t)),
        (Mul, true, false) => Some(bin(Div, t, b)),
        (Mul, false, true) => Some(bin(Div, t, a)),
        (Sub, true, false) => Some(bin(Add, t, b)),
        (Sub, false, true) => Some(bin(Sub, a, t)),
        (Add, true, false) => Some(bin(Sub, t, b)),
        (Add, false, true) => Some(bin(Sub, t, a)),
        _ => None,
    }
}

/// Words of column names that say the column is a result.
const RESULT_WORDS: [&str; 20] = [
    "target",
    "y",
    "total",
    "subtotal",
    "sum",
    "result",
    "output",
    "amount",
    "outcome",
    "label",
    // Words of a computed measure (#564): `ratio = m5 / m6`, not
    // `m5 = m6 * ratio`.
    "ratio",
    "share",
    "average",
    "avg",
    "mean",
    "difference",
    "diff",
    "change",
    "growth",
    "margin",
];

fn named_like_a_result(name: &str) -> bool {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| RESULT_WORDS.contains(&w))
}

/// Whether `a` is a better form to show than `b`.
fn better(table: &Table, a: &DerivedColumn, b: &DerivedColumn) -> bool {
    let result = |d: &DerivedColumn| named_like_a_result(&table.names[d.target]);
    match (result(a), result(b)) {
        (true, false) => return true,
        (false, true) => return false,
        _ => {}
    }
    // A whole-number column (a height in cm) is more often measured than
    // computed: a form for a column with decimals (`bmi = 10000 *
    // weight_kg / height_cm^2`) is shown over one that only holds within
    // its ±0.5.
    // Not a time or a date, read as a whole number of minutes or days.
    let whole = |d: &DerivedColumn| {
        !table.is_timestamp(d.target) && table.decimals.get(d.target).copied().flatten() == Some(0)
    };
    let decimal = |d: &DerivedColumn| {
        table
            .decimals
            .get(d.target)
            .copied()
            .flatten()
            .is_some_and(|k| k > 0)
    };
    let dated = table.is_timestamp(a.target) || table.is_timestamp(b.target);
    if !dated && decimal(a) && whole(b) {
        return true;
    }
    if !dated && whole(a) && decimal(b) {
        return false;
    }
    (a.complexity, std::cmp::Reverse(a.target)) < (b.complexity, std::cmp::Reverse(b.target))
}

/// How many nodes longer a solved form may be than a fit it is far closer
/// than.
const LONGER_SOLVED: usize = 4;
/// How much closer than the fit, in median error.
const CLOSER_SOLVED: f64 = 10.0;

/// The text of `form`, another form of the relation `shown` states, as
/// `shown` solved for its column when that holds on as many rows and is no
/// longer: `tip_pct = 100 * tip / bill` for `tip = 0.01 * bill * tip_pct`,
/// not the search's own `99.99 * tip / bill` (#527). `None` to keep
/// `form`'s own text.
pub fn solved_form_text(
    table: &Table,
    shown: &DerivedColumn,
    form: &DerivedColumn,
) -> Option<String> {
    let t = form.target;
    let solved = crate::solve::solve_for(&shown.formula, shown.target, t)?;
    let y = &table.columns[t];
    let rows: Vec<usize> = (0..table.n_rows()).filter(|&r| y[r].is_finite()).collect();
    // A longer solved form still wins over a fit that only stays within
    // the rounding of a whole-number column (`Qty = 1.04 * (Discount +
    // Total / Unit price)` within ±0.5, #563) when it is far closer.
    let allowed = form.complexity.max(form.formula.complexity());
    if solved.complexity() > allowed {
        let error = |f: &Expr| crate::linear::median_error(f, table, &rows, y);
        if solved.complexity() > allowed + LONGER_SOLVED
            || CLOSER_SOLVED * error(&solved) >= error(&form.formula)
        {
            return None;
        }
    }
    let config = crate::scan::ScanConfig::default();
    let tolerance = crate::scan::row_tolerance(table, t, &config);
    let matched = crate::scan::matching_rows(&solved, table, &rows, y, &tolerance);
    if matched.len() < form.matched {
        return None;
    }
    let text = solved.display_with(&table.names).to_string();
    (plainness(&solved, &text) < plainness(&form.formula, &form.formula_text)).then_some(text)
}

/// How hard a formula is to read, lower is plainer: its length, with
/// fitted-looking constants (`0.5554`, `99.99`) and divisions by a
/// fraction (`/ 1.5`) counted as more.
fn plainness(e: &Expr, text: &str) -> usize {
    fn walk(e: &Expr, cost: &mut usize) {
        match e {
            Expr::Const(k) => {
                let digits = crate::expr::format_number(k.abs())
                    .trim_start_matches(['0', '.'])
                    .chars()
                    .filter(char::is_ascii_digit)
                    .count();
                // `2 / 3` is no fitted constant.
                let fraction = (1..=12).any(|q| {
                    let p = k * f64::from(q);
                    (p - p.round()).abs() <= 1e-9 * p.abs().max(1.0)
                });
                if digits >= 4 && !fraction {
                    *cost += 20;
                }
            }
            Expr::Unary(_, a) => walk(a, cost),
            Expr::Binary(op, a, b) => {
                if *op == BinaryOp::Div && matches!(**b, Expr::Const(k) if k.fract() != 0.0) {
                    *cost += 4;
                }
                walk(a, cost);
                walk(b, cost);
            }
            _ => {}
        }
    }
    let mut cost = text.len();
    walk(e, &mut cost);
    cost
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    fn table(names: &[&str], columns: Vec<Vec<f64>>) -> Table {
        Table {
            names: names.iter().map(|s| s.to_string()).collect(),
            columns,
            ..Table::default()
        }
    }

    fn shown(t: &Table) -> Vec<String> {
        let config = ScanConfig::default();
        let found = scan(t, &config);
        let same = same_relations(t, &found);
        found
            .iter()
            .zip(&same)
            .filter(|(_, s)| s.is_none())
            .map(|(d, _)| format!("{} = {}", t.names[d.target], d.formula_text))
            .collect()
    }

    fn noise(n: usize, seed: u64) -> Vec<f64> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                1.0 + 9.0 * ((state >> 11) as f64 / (1u64 << 53) as f64)
            })
            .collect()
    }

    #[test]
    fn a_ratio_is_shown_for_the_ratio() {
        let n = 200;
        let (a, b) = (noise(n, 5), noise(n, 6));
        let ratio: Vec<f64> = (0..n).map(|i| a[i] / b[i]).collect();
        let t = table(&["a", "b", "ratio"], vec![a, b, ratio]);
        assert_eq!(shown(&t), ["ratio = a / b"]);
    }

    #[test]
    fn a_product_of_three_columns_is_shown_once_for_the_result() {
        let n = 200;
        let (m, g, z) = (noise(n, 1), noise(n, 2), noise(n, 3));
        let target: Vec<f64> = (0..n).map(|i| m[i] * g[i] * z[i]).collect();
        let t = table(&["m", "g", "z", "target"], vec![m, g, z, target]);
        assert_eq!(shown(&t), ["target = m * g * z"]);
    }

    #[test]
    fn different_relations_stay_apart() {
        let n = 200;
        let net = noise(n, 4);
        let vat: Vec<f64> = net.iter().map(|x| 0.21 * x).collect();
        let total: Vec<f64> = net.iter().zip(&vat).map(|(a, b)| a + b).collect();
        let t = table(&["net", "vat", "total"], vec![net, vat, total]);
        let found = shown(&t);
        // vat and total are both proportional to net here: several
        // relations, never all of them folded into one.
        assert!(found.len() >= 2, "{found:?}");
    }

    #[test]
    fn approximate_forms_of_one_relation_are_shown_once() {
        // b is 2a up to an error the plain tolerance would not accept: the
        // two forms hold on the same rows because their exceptions say so,
        // as for `z = 0.005 * depth * (x + y), within 0.015`.
        let n = 50;
        let a = noise(n, 5);
        let b: Vec<f64> = a
            .iter()
            .enumerate()
            .map(|(i, x)| 2.0 * x + 0.01 * (i % 3) as f64)
            .collect();
        let t = table(&["a", "b"], vec![a, b]);
        let parse = |text: &str| crate::parse::parse_expr(text, &["a", "b"]).unwrap();
        let mut b_of_a = DerivedColumn::new(1, parse("2 * a"), &t.names, n, n);
        b_of_a.within = Some(0.02);
        let mut a_of_b = DerivedColumn::new(0, parse("0.5 * b"), &t.names, n - 1, n);
        a_of_b.exceptions = vec![7];
        a_of_b.within = Some(0.01);
        assert_eq!(same_relations(&t, &[b_of_a, a_of_b]), [None, Some(0)]);
    }

    #[test]
    fn result_names_win() {
        assert!(named_like_a_result("Total (EUR)"));
        assert!(named_like_a_result("line_total"));
        assert!(!named_like_a_result("totality"));
        assert!(!named_like_a_result("price"));
    }

    #[test]
    fn a_relation_is_solved_for_the_column_whose_formula_went_elsewhere() {
        // revenue = units * price and margin = revenue - cost. Revenue's
        // own formula is revenue = cost + margin, a form of the margin
        // relation, so the product is only found as price = revenue / units.
        let units: Vec<f64> = (0..40).map(|i| (1 + i % 9) as f64).collect();
        let price: Vec<f64> = (0..40).map(|i| (3 + (i * 7) % 23) as f64).collect();
        let revenue: Vec<f64> = units.iter().zip(&price).map(|(u, p)| u * p).collect();
        let cost: Vec<f64> = revenue
            .iter()
            .enumerate()
            .map(|(i, r)| (r * (4 + i % 3) as f64 / 10.0).round())
            .collect();
        let margin: Vec<f64> = revenue.iter().zip(&cost).map(|(r, c)| r - c).collect();
        let t = table(
            &["units", "price", "revenue", "cost", "margin"],
            vec![units, price, revenue, cost, margin],
        );
        let config = ScanConfig::default();
        let formula = |target: usize, text: &str| {
            let names: Vec<&str> = t.names.iter().map(String::as_str).collect();
            let (e, _) = crate::parse::parse_template(text, &names).unwrap();
            check_formula(&t, target, &e, &config)
        };
        let derived = vec![
            formula(1, "revenue / units"),
            formula(2, "cost + margin"),
            formula(4, "revenue - cost"),
        ];
        let solved = solved_for_their_columns(&t, &derived, &config);
        assert_eq!(solved[1].formula_text, "units * price");
        let same = same_relations(&t, &solved);
        assert_eq!(same, vec![Some(1), None, None]);
    }
}
