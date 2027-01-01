//! How sure a found formula is: *sure*, *likely* or *doubtful*, with the
//! reasons.
//!
//! A formula that holds exactly on a thousand rows with no fitted constant
//! and one with three constants fitted on thirty noisy rows are not equally
//! certain. The level is worked out from what the scan already knows: the
//! rows checked, the share of them the formula reproduces, how many
//! constants were fitted to the data (and so how many rows each one rests
//! on), and whether the relation is only approximate or leaves rows to a
//! second formula.

use crate::expr::{constant_complexity, Expr};
use crate::scan::DerivedColumn;

/// How sure a formula is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// Few rows, a few rows per fitted constant, or many exceptions:
    /// it may be a coincidence.
    Doubtful,
    /// Probably right, with a caveat given in the reasons.
    Likely,
    /// Exact, or nearly so, on many rows with few fitted constants.
    Sure,
}

impl Confidence {
    /// `sure`, `likely` or `doubtful`.
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::Sure => "sure",
            Confidence::Likely => "likely",
            Confidence::Doubtful => "doubtful",
        }
    }
}

/// A [`Confidence`] and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Assessment {
    /// The level.
    pub level: Confidence,
    /// Short reasons, such as `holds on all 1000 rows` or `2 fitted
    /// constants on 40 rows`.
    pub reasons: Vec<String>,
    /// The reasons that lowered the level, worst first; empty when sure.
    pub caveats: Vec<String>,
}

/// Rows below which any formula is doubtful.
const FEW_ROWS: usize = 20;
/// Rows a sure formula needs.
const SURE_ROWS: usize = 50;
/// Rows per fitted constant below which a formula is doubtful, and the
/// rows per constant (counting one more) a sure one needs.
const DOUBTFUL_ROWS_PER_CONSTANT: usize = 10;
const SURE_ROWS_PER_CONSTANT: usize = 30;
/// Runs of a piece fitted again per run must have this many rows each on
/// average: two points always lie on a line.
const ROWS_PER_RUN: f64 = 5.0;

/// Constants of `e` that were fitted to the data: numbers no one would
/// write by hand (`0.0795775`, `1.837`), not `2`, `0.21`, `100` or a known
/// one such as `1 / (4 * π)`.
pub fn fitted_constants(e: &Expr) -> usize {
    match e {
        Expr::Const(c) => {
            let named = crate::constants::symbolic(c.abs()).is_some();
            usize::from(!named && constant_complexity(*c) >= 2)
        }
        Expr::Param(_) => 1,
        Expr::Var(_) => 0,
        Expr::Unary(_, a) => fitted_constants(a),
        Expr::Binary(_, a, b) => fitted_constants(a) + fitted_constants(b),
    }
}

/// How sure the formula of `d` is.
pub fn assess(d: &DerivedColumn) -> Assessment {
    let rows = d.checked;
    // Rows of the other formulas follow the column's rules too.
    let covered = d.matched + d.other_formulas().map(|o| o.rows.len()).sum::<usize>();
    let ratio = if rows == 0 {
        0.0
    } else {
        covered as f64 / rows as f64
    };
    let formulas = 1 + d.other_formulas().count();
    let mut reasons = Vec::new();
    // Each caveat caps the level.
    let mut level = Confidence::Sure;
    let mut caveats: Vec<(Confidence, String)> = Vec::new();
    let mut cap = |c: Confidence, why: String, reasons: &mut Vec<String>| {
        level = level.min(c);
        caveats.push((c, why.clone()));
        reasons.push(why);
    };
    let holds = if formulas > 1 {
        format!("its {formulas} formulas hold")
    } else {
        "holds".to_string()
    };
    if covered == rows {
        reasons.push(format!("{holds} on all {rows} rows"));
    } else {
        // 4997 of 5000 rows is 99.9%, not 100%: not all of them hold.
        let percent = if (100.0 * ratio).round() >= 100.0 {
            format!("{:.1}", (1000.0 * ratio).floor() / 10.0)
        } else {
            format!("{:.0}", 100.0 * ratio)
        };
        let share = format!("{holds} on {percent}% of {rows} rows");
        if ratio < 0.95 {
            cap(Confidence::Doubtful, share, &mut reasons);
        } else if ratio < 0.99 {
            cap(Confidence::Likely, share, &mut reasons);
        } else {
            reasons.push(share);
        }
    }
    if rows < FEW_ROWS {
        cap(
            Confidence::Doubtful,
            format!("only {rows} rows"),
            &mut reasons,
        );
    } else if rows < SURE_ROWS {
        cap(
            Confidence::Likely,
            format!("only {rows} rows (sure takes {SURE_ROWS})"),
            &mut reasons,
        );
    }
    // Constants: those of the formula, or of the pieces of a regime, where
    // a piece fitted per run spends its constants on each run.
    let (fitted, spent_rows) = match &d.regime {
        Some(g) => {
            let mut fitted = 0;
            for p in &g.pieces {
                let k = fitted_constants(&p.formula);
                if p.per_run && p.runs > 0 {
                    fitted += k * p.runs;
                    let per_run = p.rows as f64 / p.runs as f64;
                    if k > 0 && per_run < ROWS_PER_RUN {
                        cap(
                            Confidence::Doubtful,
                            format!(
                                "constants fitted on each run of {}, {per_run:.1} rows per run",
                                p.label
                            ),
                            &mut reasons,
                        );
                    }
                } else {
                    fitted += k;
                }
            }
            (fitted, rows)
        }
        None if d.copy || d.steps => (0, rows),
        None => (
            fitted_constants(&d.formula)
                + d.other_formulas()
                    .map(|o| fitted_constants(&o.formula))
                    .sum::<usize>(),
            rows,
        ),
    };
    if let Some(per) = spent_rows.checked_div(fitted) {
        let why = format!(
            "{fitted} fitted constant{} on {spent_rows} rows",
            if fitted == 1 { "" } else { "s" }
        );
        if per < DOUBTFUL_ROWS_PER_CONSTANT {
            cap(Confidence::Doubtful, why, &mut reasons);
        } else if spent_rows / (fitted + 1) < SURE_ROWS_PER_CONSTANT {
            cap(Confidence::Likely, why, &mut reasons);
        } else {
            reasons.push(why);
        }
    } else if !d.copy && !d.steps && d.regime.is_none() {
        reasons.push("no fitted constant".to_string());
    }
    if let Some(w) = d.within {
        cap(
            Confidence::Likely,
            format!("approximate, within {}", crate::expr::format_number(w)),
            &mut reasons,
        );
    }
    if !d.near_constant.is_empty() {
        cap(
            Confidence::Likely,
            format!(
                "uses {}, which barely varies: it may stand in for a constant",
                d.near_constant.join(" and ")
            ),
            &mut reasons,
        );
    }
    if formulas > 1 {
        let why = if formulas == 2 {
            "a second formula for other rows".to_string()
        } else {
            format!("{formulas} formulas for different rows")
        };
        cap(Confidence::Likely, why, &mut reasons);
    }
    caveats.sort_by_key(|c| c.0);
    // What held the formula back comes first, then what speaks for it.
    reasons.sort_by_key(|r| caveats.iter().position(|c| &c.1 == r).unwrap_or(usize::MAX));
    Assessment {
        level,
        reasons,
        caveats: caveats.into_iter().map(|c| c.1).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::BinaryOp;

    fn found(formula: Expr, matched: usize, checked: usize) -> DerivedColumn {
        DerivedColumn {
            target: 0,
            formula_text: String::new(),
            complexity: formula.complexity(),
            formula,
            inputs: vec![1],
            matched,
            checked,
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

    fn times(c: f64) -> Expr {
        Expr::binary(BinaryOp::Mul, Expr::Const(c), Expr::Var(1))
    }

    #[test]
    fn counts_only_constants_no_one_writes_by_hand() {
        assert_eq!(fitted_constants(&times(0.21)), 0);
        assert_eq!(fitted_constants(&times(100.0)), 0);
        assert_eq!(fitted_constants(&times(0.0795775)), 1);
        assert_eq!(
            fitted_constants(&times(1.0 / (4.0 * std::f64::consts::PI))),
            0
        );
    }

    #[test]
    fn exact_on_many_rows_is_sure() {
        let a = assess(&found(times(0.21), 1000, 1000));
        assert_eq!(a.level, Confidence::Sure);
        assert_eq!(a.reasons, ["holds on all 1000 rows", "no fitted constant"]);
    }

    #[test]
    fn constants_fitted_on_few_rows_are_doubtful() {
        let f = Expr::binary(
            BinaryOp::Add,
            times(0.0795775),
            Expr::Const(3.14159e3 + 0.271),
        );
        let a = assess(&found(f.clone(), 18, 18));
        assert_eq!(a.level, Confidence::Doubtful);
        assert!(a.reasons.contains(&"only 18 rows".to_string()));
        let b = assess(&found(f, 40, 40));
        assert_eq!(b.level, Confidence::Likely, "{:?}", b.reasons);
        assert_eq!(b.caveats[0], "only 40 rows (sure takes 50)");
        assert_eq!(b.reasons[0], b.caveats[0], "what lowers it comes first");
        assert!(b
            .reasons
            .contains(&"2 fitted constants on 40 rows".to_string()));
    }

    #[test]
    fn exceptions_and_approximations_lower_it() {
        assert_eq!(
            assess(&found(times(0.21), 970, 1000)).level,
            Confidence::Likely
        );
        assert_eq!(
            assess(&found(times(0.21), 920, 1000)).level,
            Confidence::Doubtful
        );
        let mut about = found(Expr::Var(1), 1000, 1000);
        about.copy = true;
        about.within = Some(0.15);
        let a = assess(&about);
        assert_eq!(a.level, Confidence::Likely);
        assert_eq!(
            a.reasons,
            ["approximate, within 0.15", "holds on all 1000 rows"]
        );
    }
}
