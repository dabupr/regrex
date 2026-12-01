//! What the chart of a formula shows: what the file holds and what the
//! formula gives on each row, grouped by formula or by category, and thinned
//! out to a bounded number of points so that a file of a million rows draws
//! as fast as one of a hundred.
//!
//! The page sends the derived column as the scan returned it. The formula
//! text is shown to people and is not always an expression (`by kind: a:
//! 0; b: 2 * x`, `price * qty, truncated to 2 decimals`, `about x (within
//! 0.5)`), so each kind is read from its own fields: one formula per
//! category for a regime, the rounding rule taken off, the column copied,
//! each further formula on its own rows. A piece whose constants are fitted
//! on each run of rows is fitted again here, run by run. Rows computed from
//! the previous row (a slope per stretch, a running total) have no value of
//! their own to compare: they are drawn along the order of the table only.

use regrex_core::expr::format_number;
use regrex_core::parse::{parse_expr, parse_template};
use regrex_core::{Expr, Table};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Cells across and down the chart: "follows" points are thinned to one per
/// cell and group, so at most this many times the groups are drawn.
const CELLS_X: usize = 200;
const CELLS_Y: usize = 140;
/// Rows that break the formula drawn one by one; past this, they are
/// thinned too, on a finer grid.
const MAX_BROKEN: usize = 6000;
/// Up to this many rows in the window are all drawn, one point each.
const MAX_UNTHINNED: usize = 5000;
/// Values in each point sent to the page: x, y, row (from 1), group,
/// broken (0 or 1), rows it stands for.
pub(crate) const STRIDE: usize = 6;

/// Options of [`crate::Dataset::chart`], as JSON.
#[derive(Deserialize)]
pub(crate) struct ChartOptions {
    /// The derived column, as the scan returned it.
    pub derived: ChartItem,
    /// `formula` (the file against the formula, the default when the
    /// formula gives values) or `along` (the file along the order of the
    /// rows).
    #[serde(default)]
    pub view: Option<String>,
    /// The part of the chart to draw, `[x0, x1, y0, y1]`, after zooming
    /// in; the whole chart when absent.
    #[serde(default)]
    pub window: Option<[f64; 4]>,
}

/// The parts of a derived column needed to draw it.
#[derive(Deserialize, Serialize, PartialEq, Clone)]
pub(crate) struct ChartItem {
    pub column: String,
    pub formula: String,
    #[serde(default)]
    pub exception_rows: Vec<usize>,
    #[serde(default)]
    pub other: Option<OtherItem>,
    #[serde(default)]
    pub more_formulas: Vec<OtherItem>,
    #[serde(default)]
    pub rounding: Option<String>,
    #[serde(default)]
    pub copy_of: Option<String>,
    #[serde(default)]
    pub regime: Option<RegimeItem>,
    #[serde(default)]
    pub between_rows: bool,
}

#[derive(Deserialize, Serialize, PartialEq, Clone)]
pub(crate) struct OtherItem {
    pub formula: String,
    /// Numbered from 1.
    pub rows: Vec<usize>,
}

#[derive(Deserialize, Serialize, PartialEq, Clone)]
pub(crate) struct RegimeItem {
    pub column: String,
    pub pieces: Vec<PieceItem>,
}

#[derive(Deserialize, Serialize, PartialEq, Clone)]
pub(crate) struct PieceItem {
    pub value: String,
    pub formula: String,
    #[serde(default)]
    pub per_run: bool,
}

/// A group of rows drawn in one colour: the rows of one formula, or of one
/// category.
#[derive(Serialize, Clone)]
pub(crate) struct Group {
    /// The formula, or the category and its formula.
    pub label: String,
    /// `formula`, `category` or `none` (rows of a category with no
    /// formula).
    pub kind: &'static str,
    /// Rows with a value in the file, in the group.
    pub rows: usize,
    /// Of them, rows that break the formula.
    pub broken: usize,
}

/// Every row of a derived column, ready to be thinned for any view and
/// window. Kept by the dataset so that zooming in does not compute the
/// formula again.
pub(crate) struct Prepared {
    pub item: ChartItem,
    actual: Vec<f64>,
    /// NaN where the formula gives nothing for the row.
    predicted: Vec<f64>,
    /// Group of each row, `u16::MAX` for rows not drawn (no value in the
    /// file).
    group: Vec<u16>,
    broken: Vec<bool>,
    groups: Vec<Group>,
    /// Values along the order of the table (its order column, else the
    /// row number), and the order's name.
    along: (Vec<f64>, String),
}

const NONE: u16 = u16::MAX;

/// A formula written for people, as an expression: the text itself, or
/// with a rounding rule taken off its end, or the column an approximate
/// copy follows.
fn expression(text: &str, rounding: Option<&str>, names: &[&str]) -> Option<Expr> {
    if let Ok(e) = parse_expr(text, names) {
        return Some(e);
    }
    if let Some(rule) = rounding {
        if let Some(plain) = text.strip_suffix(rule).and_then(|t| t.strip_suffix(", ")) {
            if let Ok(e) = parse_expr(plain, names) {
                return Some(e);
            }
        }
    }
    // `about x (within 0.5)`
    let inner = text.strip_prefix("about ")?;
    let inner = match inner.rfind(" (within ") {
        Some(i) if inner.ends_with(')') => &inner[..i],
        _ => inner,
    };
    parse_expr(inner, names).ok()
}

impl Prepared {
    pub fn new(
        table: &Table,
        profile: &regrex_core::Profile,
        item: ChartItem,
    ) -> Result<Prepared, String> {
        let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
        let target = names
            .iter()
            .position(|n| *n == item.column)
            .ok_or_else(|| format!("no column {:?}", item.column))?;
        let n = table.n_rows();
        let actual = table.columns[target].clone();
        let mut predicted = vec![f64::NAN; n];
        let mut group = vec![NONE; n];
        let mut groups = Vec::new();
        let rows_from_one = |rows: &[usize]| -> Vec<usize> {
            rows.iter()
                .filter_map(|r| r.checked_sub(1))
                .filter(|&r| r < n)
                .collect()
        };
        if let Some(regime) = &item.regime {
            let c = names
                .iter()
                .position(|n| *n == regime.column)
                .ok_or_else(|| format!("no column {:?}", regime.column))?;
            let col = &table.columns[c];
            let label = |v: f64| {
                table
                    .label(c, v)
                    .map_or_else(|| format_number(v), str::to_string)
            };
            let mut value_of: HashMap<String, f64> = HashMap::new();
            for &v in col.iter().filter(|v| v.is_finite()) {
                value_of.entry(label(v)).or_insert(v);
            }
            for piece in &regime.pieces {
                let g = groups.len() as u16;
                groups.push(Group {
                    label: format!("{}: {}", piece.value, piece.formula),
                    kind: "category",
                    rows: 0,
                    broken: 0,
                });
                let Some(&v) = value_of.get(&piece.value) else {
                    continue;
                };
                let part: Vec<usize> = (0..n)
                    .filter(|&r| col[r] == v && actual[r].is_finite())
                    .collect();
                for &r in &part {
                    group[r] = g;
                }
                if piece.per_run {
                    let text = piece.formula.trim_end_matches(", constants per run");
                    let shape = parse_template(text, &names).ok().map(|(e, _)| e);
                    // `constant per run`, `constant along stretches`.
                    let shape = shape.filter(|_| !text.starts_with("constant "));
                    for (r, v) in regrex_core::regime::per_run_values(
                        table,
                        profile,
                        target,
                        &part,
                        shape.as_ref(),
                    ) {
                        predicted[r] = v;
                    }
                } else if let Ok(e) = parse_expr(&piece.formula, &names) {
                    let values = e.eval(&table.columns, &[], n);
                    for &r in &part {
                        predicted[r] = values[r];
                    }
                }
            }
            // Categories with no formula of their own.
            let rest = groups.len() as u16;
            let mut any = false;
            for r in 0..n {
                if group[r] == NONE && actual[r].is_finite() {
                    group[r] = rest;
                    any = true;
                }
            }
            if any {
                groups.push(Group {
                    label: "no formula for its category".to_string(),
                    kind: "none",
                    rows: 0,
                    broken: 0,
                });
            }
        } else {
            let names_of = |text: &str| expression(text, item.rounding.as_deref(), &names);
            let main = names_of(&item.formula).or_else(|| {
                item.copy_of
                    .as_deref()
                    .and_then(|c| parse_expr(c, &names).ok())
            });
            groups.push(Group {
                label: item.formula.clone(),
                kind: "formula",
                rows: 0,
                broken: 0,
            });
            if let Some(e) = main.filter(|_| !item.between_rows) {
                predicted = e.eval(&table.columns, &[], n);
            }
            for r in 0..n {
                if actual[r].is_finite() {
                    group[r] = 0;
                }
            }
            for other in item.other.iter().chain(&item.more_formulas) {
                let g = groups.len() as u16;
                groups.push(Group {
                    label: other.formula.clone(),
                    kind: "formula",
                    rows: 0,
                    broken: 0,
                });
                let values = names_of(&other.formula).map(|e| e.eval(&table.columns, &[], n));
                for r in rows_from_one(&other.rows) {
                    if !actual[r].is_finite() {
                        continue;
                    }
                    group[r] = g;
                    predicted[r] = values.as_ref().map_or(f64::NAN, |v| v[r]);
                }
            }
        }
        for v in predicted.iter_mut() {
            if !v.is_finite() {
                *v = f64::NAN;
            }
        }

        // Rows of further formulas are listed among the exceptions of the
        // first one: they break only when no formula covers them.
        let mut broken = vec![false; n];
        for r in rows_from_one(&item.exception_rows) {
            broken[r] = true;
        }
        for other in item.other.iter().chain(&item.more_formulas) {
            for r in rows_from_one(&other.rows) {
                broken[r] = false;
            }
        }
        for r in 0..n {
            if group[r] != NONE {
                let g = &mut groups[group[r] as usize];
                g.rows += 1;
                g.broken += usize::from(broken[r]);
            }
        }
        Ok(Prepared {
            item,
            actual,
            predicted,
            group,
            broken,
            groups,
            along: match profile.order {
                Some(c) => (table.columns[c].clone(), table.names[c].clone()),
                None => ((1..=n).map(|r| r as f64).collect(), "row".to_string()),
            },
        })
    }

    /// The points to draw for `view` within `window`, thinned, and what the
    /// page needs to draw them, as JSON.
    pub fn sample(&self, view: Option<&str>, window: Option<[f64; 4]>) -> (String, Vec<f64>) {
        let n = self.actual.len();
        let has_prediction = (0..n).any(|r| self.group[r] != NONE && !self.predicted[r].is_nan());
        let view = match view {
            Some("along") => "along",
            Some("formula") if has_prediction => "formula",
            _ if has_prediction => "formula",
            _ => "along",
        };
        let this = self;
        let (x, x_label): (&[f64], String) = if view == "along" {
            let (x, label) = &this.along;
            (x.as_slice(), label.clone())
        } else {
            (this.predicted.as_slice(), "formula gives".to_string())
        };
        let y = &this.actual;
        let drawn = |r: usize| this.group[r] != NONE && x[r].is_finite() && y[r].is_finite();

        let (mut x0, mut x1, mut y0, mut y1) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        let mut plotted = 0;
        for r in (0..n).filter(|&r| drawn(r)) {
            plotted += 1;
            x0 = x0.min(x[r]);
            x1 = x1.max(x[r]);
            y0 = y0.min(y[r]);
            y1 = y1.max(y[r]);
        }
        let not_plotted = (0..n)
            .filter(|&r| this.group[r] != NONE && !drawn(r))
            .count();
        let bounds = [x0, x1, y0, y1];
        let [wx0, wx1, wy0, wy1] = window.unwrap_or(bounds);
        let inside = |r: usize| x[r] >= wx0 && x[r] <= wx1 && y[r] >= wy0 && y[r] <= wy1;
        let span = |a: f64, b: f64| if b > a { b - a } else { 1.0 };
        let (sx, sy) = (span(wx0, wx1), span(wy0, wy1));
        let cell = |r: usize, nx: usize, ny: usize| {
            let cx = (((x[r] - wx0) / sx) * nx as f64)
                .floor()
                .clamp(0.0, nx as f64 - 1.0) as u64;
            let cy = (((y[r] - wy0) / sy) * ny as f64)
                .floor()
                .clamp(0.0, ny as f64 - 1.0) as u64;
            (cx << 32) | (cy << 16) | u64::from(this.group[r])
        };

        let broken_in: Vec<usize> = (0..n)
            .filter(|&r| drawn(r) && this.broken[r] && inside(r))
            .collect();
        let mut points: Vec<f64> = Vec::new();
        let push = |points: &mut Vec<f64>, r: usize, count: usize| {
            points.extend_from_slice(&[
                x[r],
                y[r],
                (r + 1) as f64,
                f64::from(this.group[r]),
                f64::from(u8::from(this.broken[r])),
                count as f64,
            ]);
        };
        let follows: Vec<usize> = (0..n)
            .filter(|&r| drawn(r) && !this.broken[r] && inside(r))
            .collect();
        let mut in_window = follows.len();
        // "Follows" points first, so that the page draws broken ones on top.
        let thin = follows.len() + broken_in.len() > MAX_UNTHINNED;
        let mut cells: HashMap<u64, usize> = HashMap::new();
        for &r in &follows {
            if !thin {
                push(&mut points, r, 1);
                continue;
            }
            match cells.get(&cell(r, CELLS_X, CELLS_Y)) {
                Some(&i) => points[i * STRIDE + 5] += 1.0,
                None => {
                    cells.insert(cell(r, CELLS_X, CELLS_Y), points.len() / STRIDE);
                    push(&mut points, r, 1);
                }
            }
        }
        in_window += broken_in.len();
        if broken_in.len() <= MAX_BROKEN {
            for &r in &broken_in {
                push(&mut points, r, 1);
            }
        } else {
            let mut cells: HashMap<u64, usize> = HashMap::new();
            for &r in &broken_in {
                match cells.get(&cell(r, 2 * CELLS_X, 2 * CELLS_Y)) {
                    Some(&i) => points[i * STRIDE + 5] += 1.0,
                    None => {
                        cells.insert(cell(r, 2 * CELLS_X, 2 * CELLS_Y), points.len() / STRIDE);
                        push(&mut points, r, 1);
                    }
                }
            }
        }
        let shown = points.len() / STRIDE;
        let meta = serde_json::json!({
            "view": view,
            "has_prediction": has_prediction,
            "along_label": this.along.1,
            "x_label": x_label,
            "y_label": format!("{} in the file", this.item.column),
            "groups": this.groups,
            "bounds": if plotted > 0 { Some(bounds) } else { None },
            "window": window.or(if plotted > 0 { Some(bounds) } else { None }),
            "rows": plotted,
            "not_plotted": not_plotted,
            "in_window": in_window,
            "points": shown,
            "thinned": shown < in_window,
        });
        (meta.to_string(), points)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(csv: &str) -> Table {
        regrex_io::load_bytes("t.csv", csv.as_bytes(), None)
            .unwrap()
            .table
    }

    fn item(json: serde_json::Value) -> ChartItem {
        serde_json::from_value(json).unwrap()
    }

    fn meta(p: &Prepared, view: Option<&str>) -> (serde_json::Value, Vec<f64>) {
        let (m, pts) = p.sample(view, None);
        (serde_json::from_str(&m).unwrap(), pts)
    }

    #[test]
    fn a_formula_per_category_has_a_value_on_every_row() {
        let mut csv = String::from("kind,x,y\n");
        for i in 0..40 {
            let (k, y) = if i % 2 == 0 {
                ("flat", 0.0)
            } else {
                ("slope", 2.0 * i as f64)
            };
            csv += &format!("{k},{i},{y}\n");
        }
        let t = table(&csv);
        let p = Prepared::new(
            &t,
            &regrex_core::profile(&t),
            item(serde_json::json!({
                "column": "y",
                "formula": "by kind: flat: 0; slope: 2 * x",
                "exception_rows": [4],
                "regime": {"column": "kind", "pieces": [
                    {"value": "flat", "formula": "0"},
                    {"value": "slope", "formula": "2 * x"}
                ]}
            })),
        )
        .unwrap();
        let (m, pts) = meta(&p, None);
        assert_eq!(m["view"], "formula");
        assert_eq!(m["rows"], 40);
        assert_eq!(m["groups"][0]["rows"], 20);
        assert_eq!(m["groups"][1]["broken"], 1);
        // Row 4 (x = 3): the slope piece gives 6.
        let row4 = pts.chunks(STRIDE).find(|p| p[2] == 4.0).unwrap();
        assert_eq!((row4[0], row4[3], row4[4]), (6.0, 1.0, 1.0));
    }

    #[test]
    fn rounding_and_approximate_copies_are_read_as_expressions() {
        let names = ["price", "qty", "x"];
        assert!(expression(
            "price * qty, truncated to 2 decimals",
            Some("truncated to 2 decimals"),
            &names
        )
        .is_some());
        assert_eq!(
            expression("about x (within 0.5)", None, &names),
            Some(Expr::Var(2))
        );
        assert!(expression("by kind: a: 0", None, &names).is_none());
    }

    #[test]
    fn each_formula_of_a_column_draws_its_own_rows() {
        let mut csv = String::from("net,vat\n");
        for i in 1..=30 {
            let rate = if i > 20 { 0.1 } else { 0.21 };
            csv += &format!("{i},{}\n", rate * i as f64);
        }
        let t = table(&csv);
        let p = Prepared::new(
            &t,
            &regrex_core::profile(&t),
            item(serde_json::json!({
                "column": "vat",
                "formula": "0.21 * net",
                "exception_rows": (21..=30).collect::<Vec<_>>(),
                "other": {"formula": "0.1 * net", "rows": (21..=30).collect::<Vec<_>>()}
            })),
        )
        .unwrap();
        let (m, pts) = meta(&p, None);
        assert_eq!(m["groups"][1]["rows"], 10);
        assert_eq!(m["groups"][1]["broken"], 0);
        // Every point on the diagonal: each row against its own formula.
        assert!(pts.chunks(STRIDE).all(|p| (p[0] - p[1]).abs() < 1e-9));
    }

    #[test]
    fn a_large_file_is_thinned_to_a_bounded_number_of_points() {
        let mut csv = String::from("a,b\n");
        for i in 0..200_000 {
            let a = (i % 997) as f64;
            csv += &format!("{a},{}\n", 3.0 * a);
        }
        let t = table(&csv);
        let p = Prepared::new(
            &t,
            &regrex_core::profile(&t),
            item(serde_json::json!({"column": "b", "formula": "3 * a"})),
        )
        .unwrap();
        let (m, pts) = meta(&p, None);
        assert_eq!(m["rows"], 200_000);
        assert!(pts.len() / STRIDE <= CELLS_X * CELLS_Y);
        let total: f64 = pts.chunks(STRIDE).map(|p| p[5]).sum();
        assert_eq!(total, 200_000.0);
        assert_eq!(m["thinned"], true);
    }

    #[test]
    fn rows_from_the_previous_row_are_drawn_along_the_order() {
        let mut csv = String::from("pk,total,amount\n");
        let mut total = 0.0;
        for i in 0..30 {
            total += (i % 4) as f64;
            csv += &format!("{i},{total},{}\n", i % 4);
        }
        let t = table(&csv);
        let p = Prepared::new(
            &t,
            &regrex_core::profile(&t),
            item(serde_json::json!({
                "column": "total",
                "formula": "previous total + amount",
                "between_rows": true
            })),
        )
        .unwrap();
        let (m, _) = meta(&p, Some("formula"));
        assert_eq!(m["view"], "along");
        assert_eq!(m["has_prediction"], false);
        assert_eq!(m["rows"], 30);
    }
}
