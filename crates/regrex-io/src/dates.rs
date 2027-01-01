//! Formulas on date columns written with dates.
//!
//! Dates are read as days since 1970-01-01, and dates with a time as
//! minutes since then, so a formula on them carries a constant such as
//! `28487520` (2024-03-01 in minutes). The formula stays as it is, to be
//! checked and exported; [`with_dates`] writes it for a reader, from a date
//! near the data and in a unit that fits the column:
//!
//! - `ts = 2 * km + 28487520` is `ts = 2024-03-01 00:00 + 2 min * km`;
//! - `elapsed_s = 60 * ts - 1709251200` is
//!   `elapsed_s = (ts − 2024-03-01 00:00, in s)`.
//!
//! Only formulas that are a sum of terms (`a * x + b`) are written so; a
//! formula in which the dates already cancel out (`due = issued + 30`,
//! `minutes = dropoff - pickup`) needs no rewriting.

use crate::cells;
use crate::Loaded;
use regrex_core::expr::format_number;
use regrex_core::DerivedColumn;

/// How a column holds dates.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Days since 1970-01-01.
    Days,
    /// Minutes since 1970-01-01 00:00.
    Minutes,
}

impl Kind {
    /// Column units in a day.
    fn per_day(self) -> f64 {
        match self {
            Kind::Days => 1.0,
            Kind::Minutes => 1440.0,
        }
    }
}

/// The kind of dates column `c` of `loaded` holds, if it holds dates.
fn kind(loaded: &Loaded, c: usize) -> Option<Kind> {
    let name = &loaded.table.names[c];
    let (_, note) = loaded.converted.iter().find(|(header, _)| {
        header == name || crate::one_line(regrex_core::units::split_header(header).0) == *name
    })?;
    match note.as_str() {
        cells::DATES_NOTE => Some(Kind::Days),
        cells::DATE_TIMES_NOTE => Some(Kind::Minutes),
        _ => None,
    }
}

/// The units a time difference on a column of `kind` can be written in,
/// with their length in the column's units.
fn units(kind: Kind) -> &'static [(&'static str, f64)] {
    match kind {
        Kind::Days => &[("days", 1.0)],
        Kind::Minutes => &[
            ("days", 1440.0),
            ("h", 60.0),
            ("min", 1.0),
            ("s", 1.0 / 60.0),
        ],
    }
}

/// Of `units`, the one in which the coefficients `per_unit` (each for one
/// column unit) read closest to 1: `60 * (ts in min)` is `(ts in s)`, and
/// `120 s * km` is `2 min * km`.
fn best_unit(units: &[(&'static str, f64)], per_unit: &[f64]) -> (&'static str, f64) {
    let cost = |u: f64| -> f64 {
        per_unit
            .iter()
            .filter(|c| **c != 0.0)
            .map(|c| (c * u).abs().log10().abs())
            .sum()
    };
    units
        .iter()
        .copied()
        .min_by(|a, b| cost(a.1).total_cmp(&cost(b.1)))
        .expect("a unit")
}

/// The formula of `d` written with dates (without `column =`, as
/// [`DerivedColumn::formula_text`]), or `None` when it uses no date
/// column, is not a sum of terms, or reads well as it is.
pub(crate) fn with_dates(loaded: &Loaded, d: &DerivedColumn) -> Option<String> {
    let table = &loaded.table;
    let vars = d.formula.vars();
    let target_kind = kind(loaded, d.target);
    let kinds: Vec<Option<Kind>> = vars.iter().map(|&v| kind(loaded, v)).collect();
    if target_kind.is_none() && kinds.iter().all(Option::is_none) {
        return None;
    }
    // Rows with every value of the formula, a few of them across the table.
    let used: Vec<usize> = vars.iter().copied().chain([d.target]).collect();
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| used.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    if rows.len() < 3 {
        return None;
    }
    let row_of = |r: usize| -> Vec<f64> { table.columns.iter().map(|c| c[r]).collect() };
    let eval = |row: &[f64]| d.formula.eval_row(row, &[]);
    // The slope of each input, from the first row and one step away from it.
    let base = row_of(rows[0]);
    let f0 = eval(&base);
    let slopes: Vec<f64> = vars
        .iter()
        .map(|&v| {
            let mut step = base.clone();
            step[v] += 1.0;
            eval(&step) - f0
        })
        .collect();
    let linear = |row: &[f64]| -> f64 {
        f0 + vars
            .iter()
            .zip(&slopes)
            .map(|(&v, a)| a * (row[v] - base[v]))
            .sum::<f64>()
    };
    // A sum of terms gives the same values the formula gives.
    let spread = rows.len() / 8 + 1;
    let affine = rows.iter().step_by(spread).take(8).all(|&r| {
        let row = row_of(r);
        let (want, got) = (eval(&row), linear(&row));
        want.is_finite() && (want - got).abs() <= 1e-6 * want.abs().max(1.0)
    });
    if !affine || slopes.iter().any(|a| !a.is_finite()) {
        return None;
    }
    // One date for all the date columns: the first day any of them holds.
    let date_columns: Vec<(usize, Kind)> = target_kind
        .map(|k| (d.target, k))
        .into_iter()
        .chain(
            vars.iter()
                .zip(&kinds)
                .filter_map(|(&v, k)| k.map(|k| (v, k))),
        )
        .collect();
    // One moment for all the date columns: the first any of them holds,
    // to the hour (or the day, for dates).
    let with_time = date_columns.iter().any(|&(_, k)| k == Kind::Minutes);
    let step = if with_time { 60.0 } else { 1440.0 };
    let first = date_columns
        .iter()
        .flat_map(|&(c, k)| {
            table.columns[c]
                .iter()
                .filter(|v| v.is_finite())
                .map(move |v| v * 1440.0 / k.per_day())
        })
        .fold(f64::INFINITY, f64::min);
    let first = (first / step).floor() * step;
    let origin = |k: Kind| first / 1440.0 * k.per_day();
    // The formula's value when each date is that day and the other inputs
    // are 0, and what the dates add to it.
    let mut at_origin = base.clone();
    for (&v, k) in vars.iter().zip(&kinds) {
        at_origin[v] = k.map_or(0.0, origin);
    }
    let from_dates: f64 = vars
        .iter()
        .zip(&kinds)
        .zip(&slopes)
        .filter_map(|((_, k), a)| k.map(|k| a * origin(k)))
        .sum();
    let target_origin = target_kind.map_or(0.0, origin);
    let mut constant = linear(&at_origin) - target_origin;
    // Dates that cancel out (`issued + 30`, `dropoff - pickup`) read well.
    let shift = from_dates - target_origin;
    if shift.abs() <= 1e-6 * target_origin.abs().max(1.0) {
        return None;
    }
    // A date computed from numbers alone starts on the date it is at 0:
    // `2025-01-02 + 1 day * n` rather than `2025-01-03 + 1 day * n − 1 day`.
    let mut first = first;
    if let Some(k) = target_kind.filter(|_| date_columns.iter().all(|&(c, _)| c == d.target)) {
        let minutes = constant * 1440.0 / k.per_day();
        let whole = if with_time { 1.0 } else { 1440.0 };
        if ((minutes / whole).round() * whole - minutes).abs() < 1e-6 {
            first += (minutes / whole).round() * whole;
            constant = 0.0;
        }
    }
    let day = civil_text((first / 1440.0).floor() as i64);
    let date = if with_time {
        let minutes = first.rem_euclid(1440.0) as i64;
        format!("{day} {:02}:{:02}", minutes / 60, minutes % 60)
    } else {
        day
    };
    let names = &table.names;
    // Each term with its coefficient, in the target's unit when it is a
    // date, and each date input as its distance from `date`.
    // Each date input in the unit that makes its coefficient read best.
    let mut terms: Vec<(f64, Option<String>)> = Vec::new();
    for ((&v, k), &a) in vars.iter().zip(&kinds).zip(&slopes) {
        if a == 0.0 {
            continue;
        }
        match k {
            Some(k) => {
                let (name, u) = best_unit(units(*k), &[a]);
                terms.push((a * u, Some(format!("({} − {date}, in {name})", names[v]))));
            }
            None => terms.push((a, Some(names[v].clone()))),
        }
    }
    // A date target in the unit that makes its terms read best.
    let mut sizes: Vec<f64> = terms.iter().map(|t| 1.0 / t.0).collect();
    if constant != 0.0 {
        sizes.push(1.0 / constant);
    }
    let target_unit = target_kind.map(|k| best_unit(units(k), &sizes));
    let scale = target_unit.map_or(1.0, |(_, u)| u);
    for t in &mut terms {
        t.0 /= scale;
    }
    let constant = constant / scale;
    if constant.abs() > 1e-9 * (1.0 + constant.abs()) {
        terms.push((constant, None));
    }
    let unit_name = target_unit.map(|(name, _)| name);
    let one = |u: &str| {
        if u == "days" {
            "day".to_string()
        } else {
            u.to_string()
        }
    };
    let term_text = |c: f64, what: &Option<String>| -> String {
        let c = round_significant(c);
        let number = format_number(c.abs());
        match (unit_name, what) {
            (Some(u), Some(x)) if c.abs() == 1.0 => format!("1 {} * {x}", one(u)),
            (Some(u), Some(x)) => format!("{number} {u} * {x}"),
            (Some(u), None) if c.abs() == 1.0 => format!("1 {}", one(u)),
            (Some(u), None) => format!("{number} {u}"),
            (None, Some(x)) if c.abs() == 1.0 => x.clone(),
            (None, Some(x)) => format!("{number} * {x}"),
            (None, None) => number,
        }
    };
    let mut text = String::new();
    for (i, (c, what)) in terms.iter().enumerate() {
        let sign = if *c < 0.0 { "−" } else { "+" };
        let body = term_text(*c, what);
        if i == 0 && target_kind.is_none() {
            text = if *c < 0.0 { format!("−{body}") } else { body };
        } else {
            text.push_str(&format!(" {sign} {body}"));
        }
    }
    Some(match target_kind {
        Some(_) => format!("{date}{text}"),
        None if text.is_empty() => "0".to_string(),
        None => text,
    })
}

/// `c` rounded to 9 significant digits, so that `1 / 120 * 120` is 1.
fn round_significant(c: f64) -> f64 {
    if c == 0.0 || !c.is_finite() {
        return c;
    }
    let digits = 9 - c.abs().log10().ceil() as i32;
    let p = 10f64.powi(digits);
    (c * p).round() / p
}

/// The date `days` after 1970-01-01, as `2024-03-01`.
fn civil_text(days: i64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(csv: &str) -> Loaded {
        crate::load_bytes("t.csv", csv.as_bytes(), None).unwrap()
    }

    fn derived(l: &Loaded, column: &str, formula: &str) -> DerivedColumn {
        let target = l.table.names.iter().position(|n| n == column).unwrap();
        let names: Vec<&str> = l.table.names.iter().map(String::as_str).collect();
        let expr = regrex_core::parse::parse_expr(formula, &names).unwrap();
        let mut d = regrex_core::check_formula(&l.table, target, &expr, &Default::default());
        d.formula_text = formula.to_string();
        d
    }

    #[test]
    fn days_are_counted_from_1970() {
        assert_eq!(civil_text(0), "1970-01-01");
        assert_eq!(civil_text(19_783), "2024-03-01");
        assert_eq!(civil_text(-1), "1969-12-31");
    }

    #[test]
    fn a_date_with_a_time_computed_from_a_number() {
        let mut csv = String::from("ts,km\n");
        for i in 0..20 {
            csv.push_str(&format!(
                "2024-03-01 {:02}:{:02},{}\n",
                i / 30,
                2 * i % 60,
                i
            ));
        }
        let l = loaded(&csv);
        let d = derived(&l, "ts", "2 * km + 28487520");
        assert_eq!(with_dates(&l, &d).unwrap(), "2024-03-01 00:00 + 2 min * km");
    }

    #[test]
    fn a_number_computed_from_a_date() {
        let mut csv = String::from("day,n\n");
        for i in 0..20 {
            csv.push_str(&format!("2024-03-{:02},{}\n", i + 1, 3 * (19_783 + i)));
        }
        let l = loaded(&csv);
        let d = derived(&l, "n", "3 * day");
        assert_eq!(
            with_dates(&l, &d).unwrap(),
            "3 * (day − 2024-03-01, in days) + 59349"
        );
    }

    #[test]
    fn a_date_computed_from_numbers_starts_where_they_are_0() {
        let mut csv = String::from("n,day\n");
        for i in 1..=8 {
            csv.push_str(&format!("{i},2025-01-{:02}\n", i + 2));
        }
        let l = loaded(&csv);
        let d = derived(&l, "day", "n + 20090");
        assert_eq!(with_dates(&l, &d).unwrap(), "2025-01-02 + 1 day * n");
    }

    #[test]
    fn dates_that_cancel_out_need_no_rewriting() {
        let mut csv = String::from("issued,due\n");
        for i in 0..20 {
            csv.push_str(&format!("2024-03-{:02},2024-04-{:02}\n", i + 1, i + 1));
        }
        let l = loaded(&csv);
        let d = derived(&l, "due", "issued + 31");
        assert_eq!(with_dates(&l, &d), None);
    }
}
