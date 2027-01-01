//! Relations between text columns, found on the cells as written.
//!
//! - Concatenations: `key = line + "|" + track`.
//! - One-to-one codes: each `profile_code` has one `profile_name` and each
//!   name one code.
//! - Values set by another column: each `platform_code` has one
//!   `platform_name` and one `line`, though a line has many platforms.
//!   Only the direct ones are kept: when a circuit sets its key and the key
//!   sets the line, the circuit setting the line is left out.
//!
//! Numbers hidden in text (`SIG1234` = an id − 1000) are read as columns
//! instead when the file is loaded, so the formula search finds those.

use crate::{cells::is_missing, Loaded};
use std::collections::HashMap;

/// A relation between text columns.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRelation {
    /// The column explained (the first of a one-to-one set).
    pub column: String,
    /// What holds, with column names: `line + "|" + track`,
    /// `one to one with profile_name`, or `set by platform_code`.
    pub formula: String,
    /// The other columns of the relation.
    pub inputs: Vec<String>,
    /// Rows where it holds.
    pub matched: usize,
    /// Rows where every column of the relation has a value.
    pub checked: usize,
}

/// Share of the checked rows a relation must hold on.
const MIN_SHARE: f64 = 0.99;
/// Rows a relation must be checked on.
const MIN_ROWS: usize = 10;
/// Rows tried before checking every row.
const SAMPLE: usize = 200;
/// A separator is short and not a letter or digit.
const MAX_SEPARATOR: usize = 3;
/// Values a column must have to set another: with a few values any column
/// can look like it sets another by chance.
const MIN_KEYS: usize = 10;
/// Share of the rows on which a column setting another must hold: nearly
/// all, since columns that change in stretches (a tunnel, an interlocking)
/// line up on most rows by chance.
const SET_SHARE: f64 = 0.999;
/// Share of all rows on which both columns must be filled for one to set
/// the other: a column filled on a few rows (a bridge name on 0.1 % of a
/// track) trivially "sets" anything that changes more slowly.
const SET_SUPPORT: f64 = 0.02;

/// Every concatenation and one-to-one pair of text columns in `loaded`.
pub fn text_relations(loaded: &Loaded) -> Vec<TextRelation> {
    let header = &loaded.header;
    let n = header.len();
    let rows = &loaded.rows;
    let cell = |r: usize, c: usize| -> &str { rows.row(r).get(c).map_or("", str::trim) };
    let text: Vec<usize> = (0..n)
        .filter(|&c| loaded.categories.contains(&header[c]) || loaded.skipped.contains(&header[c]))
        .collect();
    let mut out = Vec::new();
    for &k in &text {
        if let Some(rel) = concatenation(rows.len(), k, n, &cell, header) {
            out.push(rel);
        }
    }
    out.extend(one_to_one(
        rows.len(),
        &text,
        &cell,
        header,
        &loaded.categories,
    ));
    let known = out.clone();
    out.extend(set_by(
        rows.len(),
        &text,
        &cell,
        header,
        &loaded.categories,
        &known,
    ));
    let known = out.clone();
    out.extend(parts(rows.len(), &text, n, &cell, header, &known));
    out.extend(date_parts(loaded));
    out
}

/// Columns that are the year, month or day of a date column on every row
/// (#383): `year = year of date`. No formula gives a calendar year from a
/// count of days, so the formula search can't find these.
fn date_parts(loaded: &Loaded) -> Vec<TextRelation> {
    let table = &loaded.table;
    let mut out = Vec::new();
    for (name, note) in &loaded.converted {
        let per_day = match note.as_str() {
            "dates as days since 1970-01-01" => 1.0,
            "dates and times as minutes since 1970-01-01" => 1440.0,
            _ => continue,
        };
        let Some(d) = table.names.iter().position(|n| n == name) else {
            continue;
        };
        let dates: Vec<Option<(i64, u32, u32)>> = table.columns[d]
            .iter()
            .map(|&v| {
                v.is_finite()
                    .then(|| civil_from_days((v / per_day).floor() as i64))
            })
            .collect();
        for (c, values) in table.columns.iter().enumerate() {
            if c == d || table.is_timestamp(c) {
                continue;
            }
            let pairs: Vec<((i64, u32, u32), f64)> = dates
                .iter()
                .zip(values)
                .filter_map(|(date, &v)| Some(((*date)?, v)).filter(|p| p.1.is_finite()))
                .collect();
            if pairs.len() < MIN_ROWS || pairs.iter().any(|p| p.1.fract() != 0.0) {
                continue;
            }
            let distinct = |f: &PartOf| {
                let mut seen: Vec<i64> = pairs.iter().map(|p| f(&p.0)).collect();
                seen.sort_unstable();
                seen.dedup();
                seen.len()
            };
            let parts: [(&str, &PartOf); 3] = [
                ("year", &|p| p.0),
                ("month", &|p| i64::from(p.1)),
                ("day", &|p| i64::from(p.2)),
            ];
            for (part, of) in parts {
                // A part that takes one value says nothing (dates of one
                // year and a column of 2024s).
                if distinct(of) < 2 {
                    continue;
                }
                let matched = pairs.iter().filter(|p| of(&p.0) as f64 == p.1).count();
                if matched as f64 >= MIN_SHARE * pairs.len() as f64 {
                    out.push(TextRelation {
                        column: table.names[c].clone(),
                        formula: format!("{part} of {name}"),
                        inputs: vec![name.clone()],
                        matched,
                        checked: pairs.len(),
                    });
                    break;
                }
            }
        }
    }
    out
}

/// Whether a relation's formula is one [`date_parts`] gives (`year of date`).
pub(crate) fn is_date_part(formula: &str) -> bool {
    ["year of ", "month of ", "day of "]
        .iter()
        .any(|p| formula.starts_with(p))
}

/// A part of a calendar date (year, month, day), for [`date_parts`].
type PartOf = dyn Fn(&(i64, u32, u32)) -> i64;

/// The calendar date of a count of days since 1970-01-01: year, month
/// (1 to 12) and day (1 to 31), by Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Separators a code is split on.
const PART_SEPARATORS: [char; 6] = ['.', '-', '_', '/', '|', ' '];
/// Share of the values that must have the same length (for characters)
/// or the same number of segments (for segments) to be split that way.
const REGULAR_SHARE: f64 = 0.9;
/// A part relation may break on this share of rows (a code naming two
/// lines with one digit), but no more.
const PART_SHARE: f64 = 0.85;
/// Sample rows a part is first compared on, spread over the sample: most
/// pairs of columns disagree there already.
const PART_PREFILTER: usize = 200;
/// Rows of those that may disagree by chance more than on all the sample
/// (a sample of 200 rows varies by a few rows).
const PART_SLACK: f64 = 10.0;
/// Characters of a code looked at one by one.
const MAX_CHARACTERS: usize = 12;
/// Segments of a code looked at.
const MAX_SEGMENTS: usize = 10;
/// Characters other than digits a code may have and still be compared as
/// its number (`L1`, `No. 7`, `#12`).
const MAX_NUMBER_LABEL: usize = 4;

/// A piece of a code: a character at a position, the first characters,
/// or a segment between separators.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Character(usize),
    Segment(char, usize),
}

impl Part {
    fn of(self, code: &str) -> Option<&str> {
        match self {
            Part::Character(i) => {
                let (start, ch) = code.char_indices().nth(i)?;
                Some(&code[start..start + ch.len_utf8()])
            }
            Part::Segment(sep, i) => code.split(sep).nth(i),
        }
    }

    fn text(self, column: &str) -> String {
        match self {
            Part::Character(i) => format!("character {} of {column}", i + 1),
            Part::Segment(sep, i) => {
                let sep = if sep == ' ' {
                    "space".to_string()
                } else {
                    format!("\"{sep}\"")
                };
                format!("segment {} of {column} (split by {sep})", i + 1)
            }
        }
    }
}

/// The number written in `s`: all of it, or its only run of digits
/// (`L1` → 1, `01` → 1, `No. 7` → 7); `None` when it has none or several,
/// or when the digits are a detail of a longer text (`Thor (Earth-616)`),
/// which many different texts share.
fn number_in(s: &str) -> Option<u64> {
    if s.chars().filter(|c| !c.is_ascii_digit()).count() > MAX_NUMBER_LABEL {
        return None;
    }
    let mut runs = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|r| !r.is_empty());
    let first = runs.next()?;
    if runs.next().is_some() || first.len() > 18 {
        return None;
    }
    first.parse().ok()
}

/// A cell as read on a sample row: its text and the number in it, or
/// `None` when it is missing.
type Read<'a> = Option<(&'a str, Option<u64>)>;

/// Columns equal to a part of a code: `line = segment 1 of tunnel_code`,
/// `region = character 3 of id`, compared as text or, when both hold one
/// number, as numbers (`01` and `L1`).
fn parts<'a>(
    n_rows: usize,
    text: &[usize],
    n_cols: usize,
    cell: &impl Fn(usize, usize) -> &'a str,
    header: &[String],
    known: &[TextRelation],
) -> Vec<TextRelation> {
    let sample = spread(n_rows, SAMPLE * 10);
    let related = |a: usize, b: usize| {
        known.iter().any(|r| {
            r.column == header[a] && r.inputs.contains(&header[b])
                || r.column == header[b] && r.inputs.contains(&header[a])
        })
    };
    // Each column on the sample rows, read once: the text and the number
    // in it.
    let read = |v: &'a str| (!is_missing(v)).then(|| (v, number_in(v)));
    let on_sample: Vec<Vec<Read<'a>>> = (0..n_cols)
        .map(|b| sample.iter().map(|&r| read(cell(r, b))).collect())
        .collect();
    let mut out = Vec::new();
    for &a in text {
        let values: Vec<&str> = sample
            .iter()
            .map(|&r| cell(r, a))
            .filter(|v| !is_missing(v))
            .collect();
        if values.len() < MIN_ROWS {
            continue;
        }
        // Segments first: between parts that agree as often, a segment is
        // what the code was built from.
        let mut candidates: Vec<Part> = Vec::new();
        for sep in PART_SEPARATORS {
            let mut segments: HashMap<usize, usize> = HashMap::new();
            for v in &values {
                *segments.entry(v.split(sep).count()).or_default() += 1;
            }
            let (&k, &count) = segments.iter().max_by_key(|(_, &c)| c).expect("values");
            if k >= 2 && count as f64 >= REGULAR_SHARE * values.len() as f64 {
                candidates.extend((0..k.min(MAX_SEGMENTS)).map(|i| Part::Segment(sep, i)));
            }
        }
        // Characters of codes of one length.
        let mut lengths: HashMap<usize, usize> = HashMap::new();
        for v in &values {
            *lengths.entry(v.chars().count()).or_default() += 1;
        }
        let (&len, &count) = lengths.iter().max_by_key(|(_, &c)| c).expect("values");
        if count as f64 >= REGULAR_SHARE * values.len() as f64 && len >= 2 {
            candidates.extend((0..len.min(MAX_CHARACTERS)).map(Part::Character));
        } else {
            // The first character of codes of any length (`136 NAME`).
            candidates.push(Part::Character(0));
        }
        // Each part on the sample rows, cut once.
        let part_values: Vec<Vec<Read<'_>>> = candidates
            .iter()
            .map(|part| {
                on_sample[a]
                    .iter()
                    .map(|v| {
                        let p = part.of(v.as_ref()?.0)?;
                        Some((p, number_in(p)))
                    })
                    .collect()
            })
            .collect();
        for b in 0..n_cols {
            if b == a || related(a, b) {
                continue;
            }
            // The best part for this column, if one holds.
            let mut best: Option<(Part, bool, usize, usize)> = None;
            for (pi, &part) in candidates.iter().enumerate() {
                for numeric in [false, true] {
                    // On the sample, from the values read once; the first
                    // rows rule out most pairs.
                    let agree = |i: usize| -> Option<bool> {
                        let (y, yn) = on_sample[b][i]?;
                        on_sample[a][i]?;
                        let (p, pn) = part_values[pi][i]?;
                        Some(if numeric {
                            matches!((pn, yn), (Some(i), Some(j)) if i == j)
                        } else {
                            p == y
                        })
                    };
                    let tally_sample = |step: usize| {
                        let (mut m, mut c) = (0usize, 0usize);
                        let mut seen: Vec<&str> = Vec::new();
                        for i in (0..sample.len()).step_by(step) {
                            if let Some(ok) = agree(i) {
                                c += 1;
                                m += usize::from(ok);
                                let y = on_sample[b][i].expect("known").0;
                                if seen.len() < 2 && !seen.contains(&y) {
                                    seen.push(y);
                                }
                            }
                        }
                        (m, c, seen.len())
                    };
                    let (m, c, _) = tally_sample((sample.len() / PART_PREFILTER).max(1));
                    if c >= MIN_ROWS && (m as f64) < PART_SHARE * c as f64 - PART_SLACK {
                        continue;
                    }
                    let (m, c, kinds) = tally_sample(1);
                    // The other column must take several values: a part
                    // equal to a constant says nothing.
                    if c < MIN_ROWS || kinds < 2 || (m as f64) < PART_SHARE * c as f64 {
                        continue;
                    }
                    let same = |r: usize| -> Option<bool> {
                        let (x, y) = (cell(r, a), cell(r, b));
                        if is_missing(x) || is_missing(y) {
                            return None;
                        }
                        let p = part.of(x)?;
                        Some(if numeric {
                            matches!((number_in(p), number_in(y)), (Some(i), Some(j)) if i == j)
                        } else {
                            p == y
                        })
                    };
                    let (mut m, mut c) = (0, 0);
                    for r in 0..n_rows {
                        if let Some(ok) = same(r) {
                            c += 1;
                            m += usize::from(ok);
                        }
                    }
                    if (m as f64) < PART_SHARE * c as f64
                        || c < MIN_ROWS
                        || (c as f64) < SET_SUPPORT * n_rows as f64
                    {
                        continue;
                    }
                    if best.is_none_or(|(_, _, bm, _)| m > bm) {
                        best = Some((part, numeric, m, c));
                    }
                }
            }
            if let Some((part, numeric, matched, checked)) = best {
                out.push(TextRelation {
                    column: header[b].clone(),
                    formula: format!(
                        "{}{}",
                        part.text(&header[a]),
                        if numeric { ", as numbers" } else { "" }
                    ),
                    inputs: vec![header[a].clone()],
                    matched,
                    checked,
                });
            }
        }
    }
    out.sort_by(|x, y| (&x.column, &x.formula).cmp(&(&y.column, &y.formula)));
    out
}

/// `k = a + sep + b` for two other columns.
fn concatenation<'a>(
    n_rows: usize,
    k: usize,
    n: usize,
    cell: &impl Fn(usize, usize) -> &'a str,
    header: &[String],
) -> Option<TextRelation> {
    let first = (0..n_rows).find(|&r| !is_missing(cell(r, k)))?;
    let key = cell(first, k);
    let mut best: Option<TextRelation> = None;
    for a in (0..n).filter(|&a| a != k) {
        let va = cell(first, a);
        if va.is_empty() || !key.starts_with(va) {
            continue;
        }
        for b in (0..n).filter(|&b| b != k && b != a) {
            let vb = cell(first, b);
            if vb.is_empty() || key.len() < va.len() + vb.len() || !key.ends_with(vb) {
                continue;
            }
            let sep = &key[va.len()..key.len() - vb.len()];
            let separator = (1..=MAX_SEPARATOR).contains(&sep.chars().count())
                && !sep.chars().any(char::is_alphanumeric);
            if !separator {
                continue;
            }
            let holds = |r: usize| {
                let (kv, av, bv) = (cell(r, k), cell(r, a), cell(r, b));
                kv.len() == av.len() + sep.len() + bv.len()
                    && kv.starts_with(av)
                    && kv[av.len()..].starts_with(sep)
                    && kv.ends_with(bv)
            };
            let present = |r: usize| [k, a, b].iter().all(|&c| !is_missing(cell(r, c)));
            let sample = (0..n_rows).filter(|&r| present(r)).take(SAMPLE);
            if !sample.clone().all(holds) {
                continue;
            }
            let checked: Vec<usize> = (0..n_rows).filter(|&r| present(r)).collect();
            let matched = checked.iter().filter(|&&r| holds(r)).count();
            if checked.len() < MIN_ROWS || (matched as f64) < MIN_SHARE * checked.len() as f64 {
                continue;
            }
            if best.as_ref().is_none_or(|b| matched > b.matched) {
                best = Some(TextRelation {
                    column: header[k].clone(),
                    formula: format!("{} + {:?} + {}", header[a], sep, header[b]),
                    inputs: vec![header[a].clone(), header[b].clone()],
                    matched,
                    checked: checked.len(),
                });
            }
        }
    }
    best
}

/// Sets of text columns whose values match one to one, one relation per
/// set, on the first column of the set.
fn one_to_one<'a>(
    n_rows: usize,
    text: &[usize],
    cell: &impl Fn(usize, usize) -> &'a str,
    header: &[String],
    categories: &[String],
) -> Vec<TextRelation> {
    // Only categories: free text with one value per row matches anything
    // one to one.
    let cats: Vec<usize> = text
        .iter()
        .copied()
        .filter(|&c| categories.contains(&header[c]))
        .collect();
    let distinct = |c: usize| {
        let mut v: Vec<&str> = (0..n_rows)
            .map(|r| cell(r, c))
            .filter(|s| !is_missing(s))
            .collect();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    let counts: Vec<usize> = cats.iter().map(|&c| distinct(c)).collect();
    let mut set_of: Vec<Option<usize>> = vec![None; cats.len()];
    let mut sets: Vec<(Vec<usize>, usize, usize)> = Vec::new();
    for i in 0..cats.len() {
        if set_of[i].is_some() || counts[i] < 2 {
            continue;
        }
        for j in i + 1..cats.len() {
            if set_of[j].is_some() || counts[j] != counts[i] {
                continue;
            }
            let Some((matched, checked)) = maps_one_to_one(n_rows, cats[i], cats[j], cell) else {
                continue;
            };
            let s = *set_of[i].get_or_insert_with(|| {
                sets.push((vec![cats[i]], matched, checked));
                sets.len() - 1
            });
            sets[s].0.push(cats[j]);
            sets[s].1 = sets[s].1.min(matched);
            sets[s].2 = sets[s].2.min(checked);
            set_of[j] = Some(s);
        }
    }
    sets.into_iter()
        .map(|(cols, matched, checked)| TextRelation {
            column: header[cols[0]].clone(),
            formula: format!(
                "one to one with {}",
                cols[1..]
                    .iter()
                    .map(|&c| header[c].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            inputs: cols[1..].iter().map(|&c| header[c].clone()).collect(),
            matched,
            checked,
        })
        .collect()
}

/// Columns whose value is set by another column with more values: each
/// `platform_code` has one `line`. Pairs already in `known` (a
/// concatenation, a one-to-one set) and pairs that follow from two others
/// are left out.
fn set_by<'a>(
    n_rows: usize,
    text: &[usize],
    cell: &impl Fn(usize, usize) -> &'a str,
    header: &[String],
    categories: &[String],
    known: &[TextRelation],
) -> Vec<TextRelation> {
    let cats: Vec<usize> = text
        .iter()
        .copied()
        .filter(|&c| categories.contains(&header[c]))
        .collect();
    // A one-to-one set counts as one column: its first.
    let mut same: HashMap<&str, &str> = HashMap::new();
    for r in known.iter().filter(|r| r.formula.starts_with("one to one")) {
        for i in &r.inputs {
            same.insert(i.as_str(), r.column.as_str());
        }
    }
    let cats: Vec<usize> = cats
        .into_iter()
        .filter(|&c| !same.contains_key(header[c].as_str()))
        .collect();
    let implied = |a: usize, b: usize| {
        known.iter().any(|r| {
            r.column == header[a] && r.inputs.contains(&header[b])
                || r.column == header[b] && r.inputs.contains(&header[a])
        })
    };
    let sample = spread(n_rows, SAMPLE * 10);
    let mut edges: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    let mut follows: std::collections::HashSet<(usize, usize)> = Default::default();
    for &a in &cats {
        for &b in &cats {
            if a == b || implied(a, b) {
                continue;
            }
            let (matched, checked, _, _) = usual(sample.iter().copied(), a, b, cell);
            if (matched as f64) < MIN_SHARE * checked as f64 {
                continue;
            }
            let (matched, checked, keys, targets) = usual(0..n_rows, a, b, cell);
            if checked < MIN_ROWS
                || (checked as f64) < SET_SUPPORT * n_rows as f64
                || (matched as f64) < SET_SHARE * checked as f64
            {
                continue;
            }
            // Every pair that holds counts when leaving out the ones that
            // follow from two others; only the telling ones are reported.
            follows.insert((a, b));
            if keys >= MIN_KEYS && keys > targets && targets >= 2 && 2 * keys <= checked {
                edges.insert((a, b), (matched, checked));
            }
        }
    }
    // A key made of two columns sets each of them.
    let sets_too = |a: usize, b: usize| {
        follows.contains(&(a, b))
            || known.iter().any(|r| {
                !r.formula.starts_with("one to one")
                    && r.column == header[a]
                    && r.inputs.contains(&header[b])
            })
    };
    let mut out: Vec<TextRelation> = edges
        .iter()
        .filter(|(&(a, b), _)| {
            !(0..header.len()).any(|m| {
                m != a
                    && m != b
                    && sets_too(a, m)
                    && sets_too(m, b)
                    // Not through a copy of either: then each would leave
                    // out the other.
                    && !follows.contains(&(m, a))
                    && !follows.contains(&(b, m))
            })
        })
        .map(|(&(a, b), &(matched, checked))| TextRelation {
            column: header[b].clone(),
            formula: format!("set by {}", header[a]),
            inputs: vec![header[a].clone()],
            matched,
            checked,
        })
        .collect();
    out.sort_by(|x, y| (&x.column, &x.formula).cmp(&(&y.column, &y.formula)));
    out
}

/// `size` rows spread over `n_rows`.
fn spread(n_rows: usize, size: usize) -> Vec<usize> {
    let step = (n_rows / size.max(1)).max(1);
    (0..n_rows).step_by(step).collect()
}

/// On `rows` where `a` and `b` are both known: how many rows have the
/// usual `b` for their `a`, how many rows there are, and how many values
/// `a` and `b` take. `a` sets `b` when nearly every row has the usual
/// value, `a` has at least [`MIN_KEYS`] values, more than `b`, each on two
/// rows on average, and `b` has two values or more.
fn usual<'a>(
    rows: impl Iterator<Item = usize>,
    a: usize,
    b: usize,
    cell: &impl Fn(usize, usize) -> &'a str,
) -> (usize, usize, usize, usize) {
    let mut by: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
    let mut values: HashMap<&str, ()> = HashMap::new();
    let mut checked = 0;
    for r in rows {
        let (x, y) = (cell(r, a), cell(r, b));
        if is_missing(x) || is_missing(y) {
            continue;
        }
        checked += 1;
        *by.entry(x).or_default().entry(y).or_default() += 1;
        values.insert(y, ());
    }
    let matched = by
        .values()
        .map(|m| m.values().max().copied().unwrap_or(0))
        .sum();
    (matched, checked, by.len(), values.len())
}

/// Whether each value of `a` goes with one value of `b` and back, on the
/// rows where both are known; `(rows, rows)` when it does.
fn maps_one_to_one<'a>(
    n_rows: usize,
    a: usize,
    b: usize,
    cell: &impl Fn(usize, usize) -> &'a str,
) -> Option<(usize, usize)> {
    let mut ab: HashMap<&str, &str> = HashMap::new();
    let mut ba: HashMap<&str, &str> = HashMap::new();
    let mut checked = 0;
    for r in 0..n_rows {
        let (x, y) = (cell(r, a), cell(r, b));
        if is_missing(x) || is_missing(y) {
            continue;
        }
        checked += 1;
        if *ab.entry(x).or_insert(y) != y || *ba.entry(y).or_insert(x) != x {
            return None;
        }
    }
    // The same text twice is a copy, not a code and its name.
    let copy = ab.iter().all(|(x, y)| x == y);
    (checked >= MIN_ROWS && !copy).then_some((checked, checked))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_year_column_is_the_year_of_a_date_column() {
        // #383: `year` next to `date`, and a `month` with a wrong row.
        let mut csv = String::from("date,year,month,amount\n");
        for i in 0..60 {
            let (y, m, d) = (1984 + i % 7, 1 + i % 12, 1 + i % 28);
            let month = if i == 5 { 3 } else { m };
            csv += &format!("{y}-{m:02}-{d:02},{y},{month},{}\n", 10 + i * 3);
        }
        let l = crate::load_bytes("d.csv", csv.as_bytes(), None).unwrap();
        let found: Vec<(String, String, usize, usize)> = text_relations(&l)
            .into_iter()
            .map(|r| (r.column, r.formula, r.matched, r.checked))
            .collect();
        assert!(
            found.contains(&("year".into(), "year of date".into(), 60, 60)),
            "{found:?}"
        );
        // 59 of 60 rows is below the 99% a relation needs.
        assert!(!found.iter().any(|f| f.0 == "month"), "{found:?}");
        assert!(!found.iter().any(|f| f.0 == "amount"), "{found:?}");
    }

    #[test]
    fn days_since_1970_are_calendar_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(5307), (1984, 7, 13));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
    use super::*;

    fn loaded(header: &[&str], rows: &[&[&str]]) -> Loaded {
        let header: Vec<String> = header.iter().map(|s| s.to_string()).collect();
        let rows: Vec<Vec<String>> = rows
            .iter()
            .map(|r| r.iter().map(|s| s.to_string()).collect())
            .collect();
        crate::build_table(header, rows.into(), Vec::new())
    }

    #[test]
    fn finds_a_concatenated_key_and_codes_with_names() {
        let mut rows = Vec::new();
        for i in 0..40 {
            let line = ["L1", "L2", "L3"][i % 3];
            let track = ["1", "2"][i % 2];
            let key = format!("{line}|{track}");
            let (code, name) = [
                ("S1", "Circuit A"),
                ("S2", "Circuit B"),
                ("S3", "Circuit C"),
            ][i % 3 * (i % 2) % 3];
            rows.push(vec![
                line.to_string(),
                track.to_string(),
                key,
                code.to_string(),
                name.to_string(),
                (i * 7 % 13).to_string(),
            ]);
        }
        let rows: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
        let l = loaded(&["line", "track", "key", "code", "name", "n"], &rows);
        let rel = text_relations(&l);
        let formulas: Vec<String> = rel
            .iter()
            .map(|r| format!("{} = {}", r.column, r.formula))
            .collect();
        assert!(
            formulas.contains(&"key = line + \"|\" + track".to_string()),
            "{formulas:?}"
        );
        assert!(
            formulas.contains(&"code = one to one with name".to_string()),
            "{formulas:?}"
        );
        assert_eq!(rel.len(), 2, "{formulas:?}");
    }

    #[test]
    fn finds_columns_written_inside_codes() {
        let rows: Vec<Vec<String>> = (0..400)
            .map(|i| {
                let line = format!("L{}", 1 + i % 4);
                let code = format!("0{}.{:02}.TU.{}", 1 + i % 4, i % 37, 500 + i);
                let lock = format!("{}{:02} NAME {}", 1 + i % 4, i % 13, i % 7);
                vec![line, code, lock]
            })
            .collect();
        let refs: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
        let mut l = loaded(&["line", "code", "lock"], &slices);
        l.categories = vec!["line".into(), "code".into(), "lock".into()];
        let found: Vec<String> = text_relations(&l)
            .iter()
            .filter(|r| r.column == "line")
            .map(|r| format!("{} = {}", r.column, r.formula))
            .collect();
        assert!(
            found.contains(&"line = segment 1 of code (split by \".\"), as numbers".to_string()),
            "{found:?}"
        );
        assert!(
            found.contains(&"line = character 1 of lock, as numbers".to_string()),
            "{found:?}"
        );
    }

    #[test]
    fn a_number_inside_a_long_text_is_not_compared() {
        // Many names end in the same universe, `(Earth-616)`: the 616 of a
        // name and of a link are the same on most rows, without one being
        // a part of the other.
        let rows: Vec<Vec<String>> = (0..400)
            .map(|i| {
                let earth = if i % 10 == 0 { 1610 } else { 616 };
                // Words without digits, repeating at other rates: neither
                // column sets the other.
                let word = |k: usize| -> String {
                    [k % 26, k / 26 % 26]
                        .iter()
                        .map(|&c| char::from(b'a' + c as u8))
                        .collect()
                };
                let name = format!("Hero {} (Earth-{earth})", word(i % 53));
                let slug = format!("/Hero_{}_(Earth-{earth})", word(i % 71 + 100));
                vec![name, slug]
            })
            .collect();
        let refs: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
        let mut l = loaded(&["name", "urlslug"], &slices);
        l.categories = vec!["name".into(), "urlslug".into()];
        let found: Vec<String> = text_relations(&l)
            .iter()
            .map(|r| format!("{} = {}", r.column, r.formula))
            .collect();
        assert!(!found.iter().any(|f| f.contains("as numbers")), "{found:?}");
    }

    #[test]
    fn a_column_filled_on_a_few_rows_sets_nothing() {
        // 3000 rows in zones of 20; `bridge` is filled on 40 of them (two
        // short bridges in each of the first ten zones).
        let rows: Vec<Vec<String>> = (0..3000)
            .map(|i| {
                let zone = format!("Z{}", i / 20);
                let bridge = match (i < 200, i % 20) {
                    (true, 0 | 1) => format!("B{}a", i / 20),
                    (true, 10 | 11) => format!("B{}b", i / 20),
                    _ => String::new(),
                };
                vec![zone, bridge]
            })
            .collect();
        let refs: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
        let found = text_relations(&loaded(&["zone", "bridge"], &slices));
        assert!(found.iter().all(|r| r.inputs != ["bridge"]), "{found:?}");
    }

    #[test]
    fn finds_values_set_by_another_column_but_not_the_ones_that_follow() {
        // 30 circuits, each in one of 6 interlockings, each on one of 2
        // lines; the colour changes in stretches and sets nothing.
        let mut rows = Vec::new();
        for i in 0..300 {
            let circuit = i / 10;
            let lock = circuit / 5;
            rows.push(vec![
                format!("C{circuit}"),
                format!("E{lock}"),
                format!("L{}", lock % 2),
                ["red", "blue"][i / 7 % 2].to_string(),
            ]);
        }
        let rows: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
        let l = loaded(&["circuit", "lock", "line", "colour"], &rows);
        let formulas: Vec<String> = text_relations(&l)
            .iter()
            .map(|r| format!("{} = {}", r.column, r.formula))
            .collect();
        assert_eq!(formulas, ["lock = set by circuit"], "{formulas:?}");
    }
}
