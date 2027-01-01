//! How a column is written: rounded, truncated, rounded up or down, or
//! snapped to a step.
//!
//! A formula is found allowing half a unit of the column's last decimal.
//! Many columns are written by another rule, the same on every row: prices
//! truncated to cents, durations rounded up to the minute, amounts in steps
//! of 0.05. Each such row would otherwise be an exception of its own. Once a
//! formula is found, the differences between the column and the formula are
//! tested against a few fixed rules; the one that explains clearly more
//! rows than plain rounding becomes part of the formula, and only the rows
//! that break it remain exceptions. The formula itself is never changed, so
//! no rule lets a wrong formula pass. Without a rule, a column within one
//! or two units of the formula on nearly every row is said to be so, as a
//! measured value.

use crate::scan::DerivedColumn;
use crate::Table;

/// A way of writing a computed value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rule {
    /// To the nearest unit of the last decimal.
    Round,
    /// Towards zero.
    Truncate,
    /// Down, towards minus infinity.
    Floor,
    /// Up, towards plus infinity.
    Ceil,
    /// To the nearest multiple of a step larger than the last decimal.
    Step(f64),
    /// Off by up to this much either way, with no rounding rule: a value
    /// measured rather than computed, such as a depth measured next to the
    /// sizes it should follow from.
    Within(f64),
}

/// The rule a column is written with.
#[derive(Debug, Clone, PartialEq)]
pub struct Rounding {
    /// The rule, or the two rules of a column written in two ways.
    pub rules: Vec<Rule>,
    /// Decimals of the column.
    pub decimals: u32,
    /// For people: `truncated to 2 decimals`, `rounded up to whole
    /// numbers`, `in steps of 0.05`, `rounded on 60% of rows, truncated on
    /// 40%`.
    pub text: String,
}

/// Rows a rule must explain beyond plain rounding: at least this share of
/// the checked rows, and [`MIN_MORE_ROWS`].
const MIN_GAIN: f64 = 0.02;
const MIN_MORE_ROWS: usize = 3;
/// Share of rows a column off by a unit or two must stay within.
const WITHIN_SHARE: f64 = 0.99;
/// A second rule is named when it adds this share of rows.
const MIN_SECOND: f64 = 0.1;

/// Whether the residual `e = y - f` of a row fits `rule` with unit `u`.
fn fits(rule: Rule, e: f64, f: f64, u: f64) -> bool {
    let eps = 1e-9 * u.max(f.abs() * 1e-6);
    match rule {
        Rule::Round => e.abs() <= 0.5 * u + eps,
        Rule::Floor => e <= eps && e > -u - eps,
        Rule::Ceil => e >= -eps && e < u + eps,
        Rule::Truncate => {
            if f >= 0.0 {
                fits(Rule::Floor, e, f, u)
            } else {
                fits(Rule::Ceil, e, f, u)
            }
        }
        Rule::Step(s) => e.abs() <= 0.5 * s + eps,
        Rule::Within(w) => e.abs() <= w + eps,
    }
}

fn unit_text(decimals: u32) -> String {
    match decimals {
        0 => "whole numbers".to_string(),
        1 => "1 decimal".to_string(),
        d => format!("{d} decimals"),
    }
}

fn rule_text(rule: Rule, decimals: u32) -> String {
    match rule {
        Rule::Round => format!("rounded to {}", unit_text(decimals)),
        Rule::Truncate => format!("truncated to {}", unit_text(decimals)),
        Rule::Floor => format!("rounded down to {}", unit_text(decimals)),
        Rule::Ceil => format!("rounded up to {}", unit_text(decimals)),
        Rule::Step(s) => format!("in steps of {}", crate::expr::format_number(s)),
        Rule::Within(w) => format!("within {}", crate::expr::format_number(w)),
    }
}

/// Steps worth trying for a column with `decimals`: multiples of its unit
/// that every value is a multiple of.
fn steps(y: &[f64], rows: &[usize], decimals: u32) -> Vec<f64> {
    let u = 10f64.powi(-(decimals as i32));
    [2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0]
        .iter()
        .map(|k| k * u)
        .filter(|&s| {
            rows.iter().all(|&r| {
                let q = y[r] / s;
                (q - q.round()).abs() < 1e-6
            })
        })
        .collect()
}

/// The rule column `d.target` is written with, when one explains clearly
/// more rows than plain rounding, with the rows it explains. Columns
/// without known decimals, regimes, steps between rows, copies and
/// approximate relations are left as they are.
pub fn find(table: &Table, d: &DerivedColumn, rows: &[usize]) -> Option<(Rounding, Vec<usize>)> {
    if d.regime.is_some() || d.steps || d.copy || d.within.is_some() || d.other.is_some() {
        return None;
    }
    let decimals = table.decimals.get(d.target).copied().flatten()?;
    if table.is_timestamp(d.target) {
        return None;
    }
    let y = &table.columns[d.target];
    let u = 10f64.powi(-(decimals as i32));
    let mut values = vec![0.0; table.columns.len()];
    let read = crate::scan::formula_inputs(&d.formula);
    let residuals: Vec<(usize, f64, f64)> = rows
        .iter()
        .filter_map(|&r| {
            for &c in &read {
                values[c] = table.columns[c][r];
            }
            let f = d.formula.eval_row(&values, &[]);
            f.is_finite().then_some((r, y[r] - f, f))
        })
        .collect();
    let explained = |rule: Rule| -> Vec<usize> {
        residuals
            .iter()
            .filter(|(_, e, f)| fits(rule, *e, *f, u))
            .map(|x| x.0)
            .collect()
    };
    let plain = explained(Rule::Round);
    let mut candidates = vec![Rule::Truncate, Rule::Floor, Rule::Ceil];
    candidates.extend(steps(y, rows, decimals).into_iter().map(Rule::Step));
    let needed = plain.len() + MIN_MORE_ROWS.max((MIN_GAIN * rows.len() as f64).ceil() as usize);
    let (best, best_rows) = candidates
        .into_iter()
        .map(|rule| (rule, explained(rule)))
        // Ties go to the earlier, simpler rule.
        .fold(None::<(Rule, Vec<usize>)>, |acc, (rule, m)| match acc {
            Some(a) if a.1.len() >= m.len() => Some(a),
            _ => Some((rule, m)),
        })?;
    let union = |a: &[usize], b: &[usize]| {
        let mut all: Vec<usize> = a.iter().chain(b).copied().collect();
        all.sort_unstable();
        all.dedup();
        all
    };
    // Written in two ways: plain rounding on some rows, the rule on
    // others.
    let both = union(&plain, &best_rows);
    let second = MIN_SECOND * rows.len() as f64;
    if both.len() >= needed.max(best_rows.len() + second as usize)
        && (both.len() - best_rows.len()) as f64 >= second
        && (both.len() - plain.len()) as f64 >= second
    {
        let only_rule = both.len() - plain.len();
        let share = |n: usize| 100.0 * n as f64 / rows.len() as f64;
        let text = format!(
            "{} on {:.0}% of rows, {} on {:.0}%",
            rule_text(Rule::Round, decimals),
            share(both.len() - only_rule),
            rule_text(best, decimals).split(" to ").next().unwrap_or(""),
            share(only_rule)
        );
        return Some((
            Rounding {
                rules: vec![Rule::Round, best],
                decimals,
                text,
            },
            both,
        ));
    }
    if best_rows.len() < needed {
        // No rule: a column off by a unit or two either way, nearly
        // everywhere, is measured rather than computed. A wider error is
        // left as exceptions, which may be real mistakes.
        let nearly = (WITHIN_SHARE * rows.len() as f64).ceil() as usize;
        for k in [1.0, 1.5, 2.0] {
            let rule = Rule::Within(k * u);
            let m = explained(rule);
            if m.len() >= nearly.max(needed) {
                return Some((
                    Rounding {
                        rules: vec![rule],
                        decimals,
                        text: rule_text(rule, decimals),
                    },
                    m,
                ));
            }
        }
        return None;
    }
    Some((
        Rounding {
            rules: vec![best],
            decimals,
            text: rule_text(best, decimals),
        },
        best_rows,
    ))
}

/// The formula of `d` without a constant offset of half a unit of the
/// column's last decimal: `0.21 * net - 0.005` is how the enumeration fits
/// cents truncated from `0.21 * net`, and the rule says it better.
pub fn without_half_unit(table: &Table, d: &DerivedColumn) -> Option<DerivedColumn> {
    use crate::expr::{BinaryOp, Expr};
    let decimals = table.decimals.get(d.target).copied().flatten()?;
    let half = 0.5 * 10f64.powi(-(decimals as i32));
    let is_half = |c: f64| (c.abs() - half).abs() <= 1e-9 * half.max(1.0);
    let rest = match &d.formula {
        Expr::Binary(BinaryOp::Add | BinaryOp::Sub, a, b) if matches!(**b, Expr::Const(c) if is_half(c)) => {
            a
        }
        Expr::Binary(BinaryOp::Add, a, b) if matches!(**a, Expr::Const(c) if is_half(c)) => b,
        _ => return None,
    };
    let formula = (**rest).clone();
    Some(DerivedColumn {
        formula_text: formula.display_with(&table.names).to_string(),
        complexity: formula.complexity(),
        formula,
        ..d.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::{BinaryOp, Expr};

    fn found(formula: Expr, rows: usize) -> DerivedColumn {
        DerivedColumn {
            target: 1,
            formula_text: String::new(),
            complexity: formula.complexity(),
            formula,
            inputs: vec![0],
            matched: rows,
            checked: rows,
            exceptions: Vec::new(),
            other: None,
            more: Vec::new(),
            copy: false,
            regime: None,
            steps: false,
            within: None,
            rounding: None,
            near_constant: Vec::new(),
        }
    }

    fn table(y: Vec<f64>, x: Vec<f64>, decimals: u32) -> Table {
        Table {
            names: vec!["net".into(), "vat".into()],
            columns: vec![x, y],
            decimals: vec![Some(2), Some(decimals)],
            ..Table::default()
        }
    }

    fn nets() -> Vec<f64> {
        (0..100)
            .map(|i| 10.0 + 1.37 * i as f64 + 0.01 * (i % 7) as f64)
            .collect()
    }

    fn vat() -> Expr {
        Expr::binary(BinaryOp::Mul, Expr::Const(0.21), Expr::Var(0))
    }

    #[test]
    fn truncated_cents_are_a_rule_not_errors() {
        let x = nets();
        let y: Vec<f64> = x
            .iter()
            .map(|v| (0.21 * v * 100.0 + 1e-9).floor() / 100.0)
            .collect();
        let t = table(y, x, 2);
        let rows: Vec<usize> = (0..100).collect();
        let (r, m) = find(&t, &found(vat(), 100), &rows).expect("a rule");
        assert_eq!(r.text, "truncated to 2 decimals");
        assert_eq!(m.len(), 100);
    }

    #[test]
    fn rounded_up_and_steps() {
        let x = nets();
        let up: Vec<f64> = x.iter().map(|v| (0.21 * v - 1e-9).ceil()).collect();
        let t = table(up, x.clone(), 0);
        let rows: Vec<usize> = (0..100).collect();
        let (r, _) = find(&t, &found(vat(), 100), &rows).expect("a rule");
        assert_eq!(r.text, "rounded up to whole numbers");
        let stepped: Vec<f64> = x.iter().map(|v| (0.21 * v / 0.05).round() * 0.05).collect();
        let t = table(stepped, x, 2);
        let (r, _) = find(&t, &found(vat(), 100), &rows).expect("a rule");
        assert_eq!(r.text, "in steps of 0.05");
    }

    #[test]
    fn plain_rounding_needs_no_rule() {
        let x = nets();
        let y: Vec<f64> = x
            .iter()
            .map(|v| (0.21 * v * 100.0).round() / 100.0)
            .collect();
        let t = table(y, x, 2);
        let rows: Vec<usize> = (0..100).collect();
        assert!(find(&t, &found(vat(), 100), &rows).is_none());
    }

    #[test]
    fn half_rounded_half_truncated_says_both() {
        let x = nets();
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let c = 0.21 * v * 100.0;
                let cents = if i % 2 == 0 {
                    c.round()
                } else {
                    (c + 1e-9).floor()
                };
                cents / 100.0
            })
            .collect();
        let t = table(y, x, 2);
        let rows: Vec<usize> = (0..100).collect();
        let (r, m) = find(&t, &found(vat(), 100), &rows).expect("a rule");
        assert!(r.text.starts_with("rounded to 2 decimals on"), "{}", r.text);
        assert!(r.text.contains("truncated on"), "{}", r.text);
        assert_eq!(m.len(), 100);
    }
    #[test]
    fn a_half_cent_offset_is_truncation() {
        let x = nets();
        let y: Vec<f64> = x
            .iter()
            .map(|v| (0.21 * v * 100.0 + 1e-9).floor() / 100.0)
            .collect();
        let t = table(y, x, 2);
        let shifted = Expr::binary(BinaryOp::Sub, vat(), Expr::Const(0.005));
        let plain = without_half_unit(&t, &found(shifted, 100)).expect("no offset");
        assert_eq!(plain.formula, vat());
        let rows: Vec<usize> = (0..100).collect();
        let (r, _) = find(&t, &plain, &rows).expect("a rule");
        assert_eq!(r.text, "truncated to 2 decimals");
    }
}
