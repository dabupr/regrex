//! Two files read as one: the rows of both matched on the columns they
//! share (a line, a track and a chainage), so that the scan finds the
//! relations between them, such as a measured radius that equals the
//! designed one on circular curves.
//!
//! When the files share no such keys but both give coordinates (`x` and
//! `y` columns, or a WKT point read as `geom#x` and `geom#y`), each row of
//! the smaller file is matched to the nearest point of the other one,
//! within the rows that have the same text keys (a line, a track). Switches
//! given as points then get the chainage of the track they sit on.

use crate::{build_table, cells::is_missing, err, LoadError, Loaded};
use std::collections::HashMap;

/// How two files were matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Joined {
    /// The columns of both files with the same name, matched on; for a
    /// match on the nearest point, also the coordinates of each file, as
    /// `(x, y) ~ (geom#x, geom#y)`.
    pub keys: Vec<String>,
    /// Rows matched: rows of the first file with a match in the second,
    /// or, for a match on the nearest point, rows of the smaller file.
    pub matched: usize,
    /// Rows of the first file, or of the smaller one for a match on the
    /// nearest point.
    pub rows: usize,
    /// Rows of the second file whose keys repeat an earlier row (the first
    /// one is used).
    pub repeated: usize,
    /// For a match on the nearest point, the median distance between the
    /// matched points.
    pub median_distance: Option<f64>,
    /// For a match on the nearest point onto a line with a chainage (a
    /// track every metre with its PK), the columns added with where each
    /// point falls along the line and how far to its right, such as
    /// `PK along line` and `side of line`.
    pub along: Vec<String>,
}

/// The value of a key cell: numbers match when they are equal (`100` and
/// `100.0`), text when it is the same once trimmed.
fn key_cell(s: &str) -> Option<String> {
    let s = s.trim();
    if is_missing(s) {
        return None;
    }
    Some(match crate::parse_number_with(s, false) {
        Some((v, _)) => format!("{v}"),
        None => s.to_string(),
    })
}

/// The rows of `a` that have a row of `b` with the same values in the
/// columns both share, with the other columns of `b` added after those of
/// `a`. Shared columns of text or whole numbers are the keys; a column of
/// `b` whose name is also in `a` and is no key gets
/// ` (b_name)` after its name.
pub fn join(a: &Loaded, b: &Loaded, b_name: &str) -> Result<(Loaded, Joined), LoadError> {
    let equal = join_equal(a, b, b_name);
    // Keys that repeat in the second file (a line and a track, but no
    // chainage) match each row to an arbitrary one: points do better.
    let good = |j: &Joined| 2 * j.matched >= j.rows && j.repeated * 10 <= b.rows.len();
    match equal {
        Ok((l, j)) if good(&j) => Ok((l, j)),
        equal => match join_nearest(a, b, b_name) {
            Some(near) => Ok(near),
            None => equal,
        },
    }
}

/// Whether column `n` of `l` names rows: text, or whole numbers (a line, a
/// chainage); a measurement in both files is one more thing to compare,
/// not a key.
fn names_rows(l: &Loaded, n: &str) -> bool {
    is_text(l, n)
        || l.table.names.iter().position(|m| m == n).is_some_and(|c| {
            l.table.columns[c]
                .iter()
                .all(|v| !v.is_finite() || v.fract() == 0.0)
        })
}

/// Whether column `n` of `l` is text.
fn is_text(l: &Loaded, n: &str) -> bool {
    l.categories.iter().any(|c| c == n) || l.skipped.iter().any(|c| c == n)
}

/// The column of `header` named `name`, or else the only one named so
/// ignoring case (`ID` in one file, `id` in the other).
fn same_name(header: &[String], name: &str) -> Option<usize> {
    header.iter().position(|m| m == name).or_else(|| {
        let mut found = header
            .iter()
            .enumerate()
            .filter(|(_, m)| m.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some((j, _)), None) => Some(j),
            _ => None,
        }
    })
}

/// [`join`] on equal keys.
fn join_equal(a: &Loaded, b: &Loaded, b_name: &str) -> Result<(Loaded, Joined), LoadError> {
    let keys: Vec<(usize, usize)> = a
        .header
        .iter()
        .enumerate()
        .filter_map(|(i, n)| same_name(&b.header, n).map(|j| (i, j)))
        .filter(|&(i, j)| names_rows(a, &a.header[i]) && names_rows(b, &b.header[j]))
        .collect();
    if keys.is_empty() {
        let shared = a
            .header
            .iter()
            .filter(|n| same_name(&b.header, n).is_some())
            .count();
        let why = if shared > 0 {
            "the columns both files have do not tell their rows apart"
        } else {
            "no column has the same name in both files"
        };
        return Err(err(format!(
            "the rows of {b_name} cannot be matched with those of the first file: {why}. \
             Its columns are {}; the first file's are {}. Give the column that both files \
             share (a code, an ID, a name) the same name in both.",
            some_columns(&b.header),
            some_columns(&a.header)
        )));
    }
    let key = |row: crate::Row<'_>, side: fn(&(usize, usize)) -> usize| -> Option<Vec<String>> {
        keys.iter()
            .map(|k| key_cell(row.get(side(k)).unwrap_or("")))
            .collect()
    };
    let mut index: HashMap<Vec<String>, usize> = HashMap::new();
    let mut repeated = 0;
    for (r, row) in b.rows.iter().enumerate() {
        if let Some(k) = key(row, |k| k.1) {
            match index.entry(k) {
                std::collections::hash_map::Entry::Occupied(_) => repeated += 1,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(r);
                }
            }
        }
    }
    let extra: Vec<usize> = (0..b.header.len())
        .filter(|j| !keys.iter().any(|k| k.1 == *j))
        .collect();
    let mut header = a.header.clone();
    for &j in &extra {
        let name = &b.header[j];
        header.push(if a.header.contains(name) {
            format!("{name} ({b_name})")
        } else {
            name.clone()
        });
    }
    let mut rows = crate::TextRows::new();
    for row in a.rows.iter() {
        let Some(r) = key(row, |k| k.0).and_then(|k| index.get(&k).copied()) else {
            continue;
        };
        let other = b.rows.row(r);
        rows.push(
            (0..a.header.len())
                .map(|c| row.get(c).unwrap_or(""))
                .chain(extra.iter().map(|&j| other.get(j).unwrap_or(""))),
        );
    }
    if rows.is_empty() {
        return Err(err(format!(
            "no row of {b_name} has the same {} as a row of the first file",
            keys.iter()
                .map(|k| a.header[k.0].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let joined = Joined {
        keys: keys.iter().map(|k| a.header[k.0].clone()).collect(),
        matched: rows.len(),
        rows: a.rows.len(),
        repeated,
        median_distance: None,
        along: Vec::new(),
    };
    Ok((build_table(header, rows, Vec::new()), joined))
}

/// The two numeric columns of `l` that give a point: `x` and `y`,
/// `coord_x` and `coord_y`, `geom#x` and `geom#y`, `lon` and `lat`, or
/// `easting` and `northing`, with the most rows that have both.
fn coordinates(l: &Loaded) -> Option<(usize, usize)> {
    let t = &l.table;
    let names: Vec<String> = t.names.iter().map(|n| n.to_lowercase()).collect();
    let partner = |n: &str| -> Option<String> {
        for (x, y) in [
            ("longitude", "latitude"),
            ("longitud", "latitud"),
            ("lon", "lat"),
            ("lng", "lat"),
            ("easting", "northing"),
        ] {
            if let Some(stem) = n.strip_suffix(x) {
                return Some(format!("{stem}{y}"));
            }
        }
        n.strip_suffix('x').map(|stem| format!("{stem}y"))
    };
    let mut best: Option<(usize, usize, usize)> = None;
    for (i, n) in names.iter().enumerate() {
        if t.is_category(i) {
            continue;
        }
        let Some(want) = partner(n) else { continue };
        // A bare stem such as `index` -> `indey` is not a coordinate: the
        // stem must end in a separator or be empty.
        let stem = &want[..want.len() - 1];
        if want.ends_with('y') && !(stem.is_empty() || stem.ends_with(['_', '#', ' ', '.', '-'])) {
            continue;
        }
        let Some(j) = names.iter().position(|m| *m == want) else {
            continue;
        };
        if t.is_category(j) {
            continue;
        }
        let both = t.columns[i]
            .iter()
            .zip(&t.columns[j])
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .count();
        if both > 0 && best.is_none_or(|b| both > b.2) {
            best = Some((i, j, both));
        }
    }
    best.map(|(i, j, _)| (i, j))
}

/// A 2-d tree over points, for nearest point queries.
struct Tree {
    /// (x, y, row), arranged so that each subtree is a contiguous slice
    /// split at its middle element.
    points: Vec<(f64, f64, usize)>,
}

impl Tree {
    fn new(mut points: Vec<(f64, f64, usize)>) -> Self {
        fn build(p: &mut [(f64, f64, usize)], depth: usize) {
            if p.len() <= 1 {
                return;
            }
            let mid = p.len() / 2;
            if depth.is_multiple_of(2) {
                p.select_nth_unstable_by(mid, |a, b| a.0.total_cmp(&b.0));
            } else {
                p.select_nth_unstable_by(mid, |a, b| a.1.total_cmp(&b.1));
            }
            let (left, right) = p.split_at_mut(mid);
            build(left, depth + 1);
            build(&mut right[1..], depth + 1);
        }
        build(&mut points, 0);
        Tree { points }
    }

    /// The row of the nearest point and the squared distance to it.
    fn nearest(&self, x: f64, y: f64) -> Option<(usize, f64)> {
        fn go(
            p: &[(f64, f64, usize)],
            depth: usize,
            q: (f64, f64),
            best: &mut Option<(usize, f64)>,
        ) {
            if p.is_empty() {
                return;
            }
            let mid = p.len() / 2;
            let (px, py, row) = p[mid];
            let d = (px - q.0).powi(2) + (py - q.1).powi(2);
            if best.is_none_or(|b| d < b.1) {
                *best = Some((row, d));
            }
            let diff = if depth.is_multiple_of(2) {
                q.0 - px
            } else {
                q.1 - py
            };
            let (near, far) = if diff < 0.0 {
                (&p[..mid], &p[mid + 1..])
            } else {
                (&p[mid + 1..], &p[..mid])
            };
            go(near, depth + 1, q, best);
            if best.is_none_or(|b| diff * diff < b.1) {
                go(far, depth + 1, q, best);
            }
        }
        let mut best = None;
        go(&self.points, 0, (x, y), &mut best);
        best
    }
}

/// The column of `l` that runs along its lines, such as a PK: sorted by
/// it, consecutive points of a group are a steady distance apart for each
/// step of it. `None` when no column does.
fn chainage_column(
    l: &Loaded,
    groups: &HashMap<Vec<String>, Vec<(f64, f64, usize)>>,
    coords: (usize, usize),
) -> Option<usize> {
    let t = &l.table;
    let mut best: Option<(usize, f64)> = None;
    for c in 0..t.columns.len() {
        if c == coords.0 || c == coords.1 || t.is_category(c) {
            continue;
        }
        let col = &t.columns[c];
        let mut ratios = Vec::new();
        let mut still = 0usize;
        for points in groups.values() {
            let mut p: Vec<(f64, f64, f64)> = points
                .iter()
                .filter(|q| col[q.2].is_finite())
                .map(|q| (col[q.2], q.0, q.1))
                .collect();
            p.sort_by(|a, b| a.0.total_cmp(&b.0));
            for w in p.windows(2) {
                let dc = w[1].0 - w[0].0;
                let d = (w[1].1 - w[0].1).hypot(w[1].2 - w[0].2);
                if dc > 0.0 && d > 0.0 {
                    ratios.push(dc / d);
                } else {
                    still += 1;
                }
            }
        }
        if ratios.len() < 20 || still * 10 > ratios.len() {
            continue;
        }
        let mut sorted = ratios.clone();
        sorted.sort_by(f64::total_cmp);
        let m = sorted[sorted.len() / 2];
        let steady = ratios.iter().filter(|r| (*r / m - 1.0).abs() < 0.1).count() as f64
            / ratios.len() as f64;
        if steady >= 0.9 && best.is_none_or(|b| steady > b.1) {
            best = Some((c, steady));
        }
    }
    best.map(|b| b.0)
}

/// Where a point falls along a line: its chainage and how far to the
/// right of the line it is, or `None` off every line.
type Placed = Option<(f64, f64)>;

/// The lines of a file with a chainage: the points of each group in order
/// of it, to tell where a point of the other file falls along them.
struct Lines {
    /// The chainage column.
    chainage: usize,
    /// Per group, (chainage, x, y) in order of the chainage.
    points: Vec<Vec<(f64, f64, f64)>>,
    /// For each row, its group and its place in it.
    at: HashMap<usize, (usize, usize)>,
}

impl Lines {
    fn new(
        l: &Loaded,
        groups: &HashMap<Vec<String>, Vec<(f64, f64, usize)>>,
        chainage: usize,
    ) -> Self {
        let col = &l.table.columns[chainage];
        let mut points = Vec::new();
        let mut at = HashMap::new();
        for g in groups.values() {
            let mut p: Vec<(f64, f64, f64, usize)> = g
                .iter()
                .filter(|q| col[q.2].is_finite())
                .map(|q| (col[q.2], q.0, q.1, q.2))
                .collect();
            p.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (i, q) in p.iter().enumerate() {
                at.insert(q.3, (points.len(), i));
            }
            points.push(p.into_iter().map(|q| (q.0, q.1, q.2)).collect());
        }
        Lines {
            chainage,
            points,
            at,
        }
    }

    /// The chainage of the foot of `q` on the line next to row `row`, and
    /// how far `q` is to the right of the line (left is negative), going
    /// the way the chainage grows.
    fn project(&self, row: usize, q: (f64, f64)) -> Option<(f64, f64)> {
        let &(g, i) = self.at.get(&row)?;
        let p = &self.points[g];
        let mut best: Option<(f64, f64, f64)> = None;
        for s in [i.checked_sub(1), Some(i)].into_iter().flatten() {
            let (Some(a), Some(b)) = (p.get(s), p.get(s + 1)) else {
                continue;
            };
            let (vx, vy) = (b.1 - a.1, b.2 - a.2);
            let len2 = vx * vx + vy * vy;
            if len2 == 0.0 {
                continue;
            }
            let (wx, wy) = (q.0 - a.1, q.1 - a.2);
            let t = ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0);
            let d = (wx - t * vx).hypot(wy - t * vy);
            if best.is_none_or(|b| d < b.2) {
                let side = -(vx * wy - vy * wx) / len2.sqrt();
                best = Some((a.0 + t * (b.0 - a.0), side, d));
            }
        }
        best.map(|b| (b.0, b.1))
    }
}

/// [`join`] on the nearest point: each row of the smaller file gets the
/// row of the other one whose point is nearest, among the rows with the
/// same text keys. `None` when either file has no coordinates or their
/// points do not overlap.
fn join_nearest(a: &Loaded, b: &Loaded, b_name: &str) -> Option<(Loaded, Joined)> {
    let (ca, cb) = (coordinates(a)?, coordinates(b)?);
    // Columns of both files with the same name that name rows (text, or
    // whole numbers with few values such as a track numbered 1 and 2)
    // narrow the search; other numbers in both are compared by the scan.
    let few = |l: &Loaded, n: &str| {
        let Some(c) = l.header.iter().position(|m| m == n) else {
            return false;
        };
        let mut seen = std::collections::HashSet::new();
        l.rows.iter().all(|row| {
            key_cell(row.get(c).unwrap_or("")).is_none_or(|v| {
                seen.insert(v);
                seen.len() <= 100
            })
        })
    };
    let text = |l: &Loaded, n: &str, other: &Loaded| {
        let both = names_rows(l, n) && names_rows(other, n);
        both && (is_text(l, n) || is_text(other, n) || (few(l, n) && few(other, n)))
    };
    let keys: Vec<(usize, usize)> = a
        .header
        .iter()
        .enumerate()
        .filter_map(|(i, n)| same_name(&b.header, n).map(|j| (i, j)))
        .filter(|&(i, _)| text(a, &a.header[i], b))
        .collect();
    let group = |row: crate::Row<'_>, side: fn(&(usize, usize)) -> usize| -> Option<Vec<String>> {
        keys.iter()
            .map(|k| key_cell(row.get(side(k)).unwrap_or("")))
            .collect()
    };
    // The smaller file asks, the larger one answers.
    let b_asks = b.rows.len() <= a.rows.len();
    let (ask, answer, c_ask, c_answer) = if b_asks {
        (b, a, cb, ca)
    } else {
        (a, b, ca, cb)
    };
    let side_ask: fn(&(usize, usize)) -> usize = if b_asks { |k| k.1 } else { |k| k.0 };
    let side_answer: fn(&(usize, usize)) -> usize = if b_asks { |k| k.0 } else { |k| k.1 };
    let mut groups: HashMap<Vec<String>, Vec<(f64, f64, usize)>> = HashMap::new();
    let (ax, ay) = (
        &answer.table.columns[c_answer.0],
        &answer.table.columns[c_answer.1],
    );
    for (r, row) in answer.rows.iter().enumerate() {
        let (x, y) = (ax[r], ay[r]);
        if let (true, Some(g)) = (x.is_finite() && y.is_finite(), group(row, side_answer)) {
            groups.entry(g).or_default().push((x, y, r));
        }
    }
    // The usual spacing of the answering points, for the farthest match:
    // a point far from every row of the other file is not on it.
    let spacing = {
        let mut steps: Vec<f64> = groups
            .values()
            .flat_map(|p| {
                p.windows(2)
                    .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            })
            .filter(|d| *d > 0.0)
            .collect();
        steps.sort_by(f64::total_cmp);
        steps.get(steps.len() / 2).copied()?
    };
    let limit = 10.0 * spacing;
    // Where each point falls along the line of the other file, when that
    // file has a chainage: a switch given as a point has its own PK and
    // offset, which are those of the point on the track.
    let lines = chainage_column(answer, &groups, c_answer).map(|c| Lines::new(answer, &groups, c));
    let trees: HashMap<Vec<String>, Tree> =
        groups.into_iter().map(|(g, p)| (g, Tree::new(p))).collect();
    let (qx, qy) = (&ask.table.columns[c_ask.0], &ask.table.columns[c_ask.1]);
    // The track a point is measured on may be named by another column than
    // the one both files share (`track` and `measured_on`): every column
    // of the asking file whose values are all values of a key is tried.
    let ask_keys: Vec<usize> = keys.iter().map(side_ask).collect();
    let mut pairings: Vec<(Option<String>, Vec<usize>)> = vec![(None, ask_keys.clone())];
    if lines.is_some() {
        for (ki, k) in keys.iter().enumerate() {
            let values: std::collections::HashSet<String> = answer
                .rows
                .iter()
                .filter_map(|row| key_cell(row.get(side_answer(k)).unwrap_or("")))
                .collect();
            for (j, name) in ask.header.iter().enumerate() {
                if ask_keys.contains(&j) || pairings.len() > 2 {
                    continue;
                }
                let cells: Vec<String> = ask
                    .rows
                    .iter()
                    .filter_map(|row| key_cell(row.get(j).unwrap_or("")))
                    .collect();
                let distinct: std::collections::HashSet<&String> = cells.iter().collect();
                if 2 * cells.len() >= ask.rows.len()
                    && distinct.len() >= 2
                    && distinct.iter().all(|v| values.contains(*v))
                {
                    let mut with = ask_keys.clone();
                    with[ki] = j;
                    pairings.push((Some(name.clone()), with));
                }
            }
        }
    }
    let nearest = |r: usize, cols: &[usize]| -> Option<(usize, f64)> {
        let (x, y) = (qx[r], qy[r]);
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let row = ask.rows.row(r);
        let g: Option<Vec<String>> = cols
            .iter()
            .map(|&c| key_cell(row.get(c).unwrap_or("")))
            .collect();
        let (m, d2) = trees.get(&g?)?.nearest(x, y)?;
        let d = d2.sqrt();
        (d <= limit).then_some((m, d))
    };
    // For each pairing, the position along the line and the side of each
    // asking row; a pairing that places fewer than half the rows is left
    // out, and of the others only the best is kept.
    // (suffix of the column names, (chainage, side) per row, score)
    let mut along: Vec<(String, Vec<Placed>, usize)> = Vec::new();
    let mut along_names = Vec::new();
    if let Some(lines) = &lines {
        let chainage = &answer.table.names[lines.chainage];
        for (by, cols) in &pairings {
            let at: Vec<Placed> = (0..ask.rows.len())
                .map(|r| {
                    let (m, _) = nearest(r, cols)?;
                    lines.project(m, (qx[r], qy[r]))
                })
                .collect();
            if 2 * at.iter().flatten().count() < ask.rows.len() {
                continue;
            }
            // How well it gives a column of the asking file: the share of
            // rows where some column is within a tenth of the spacing of
            // the chainage there.
            let close = |c: &Vec<f64>| {
                at.iter()
                    .zip(c)
                    .filter(|(p, v)| p.is_some_and(|p| (p.0 - **v).abs() <= 0.1 * spacing))
                    .count()
            };
            let score = (0..ask.table.columns.len())
                .filter(|&c| c != c_ask.0 && c != c_ask.1)
                .map(|c| close(&ask.table.columns[c]))
                .max()
                .unwrap_or(0);
            let suffix = by.as_ref().map_or(String::new(), |b| format!(" by {b}"));
            along.push((suffix, at, score));
        }
        // Several pairings: the one that gives a column of the file, when
        // one gives one for most rows, or the shared keys.
        let best = along
            .iter()
            .enumerate()
            .filter(|(_, p)| 2 * p.2 >= ask.rows.len())
            .max_by_key(|(i, p)| (p.2, std::cmp::Reverse(*i)))
            .map_or(0, |(i, _)| i);
        if !along.is_empty() {
            let kept = along.swap_remove(best);
            along = vec![kept];
        }
        for (suffix, _, _) in &along {
            along_names.push(format!("{chainage} along line{suffix}"));
            along_names.push(format!("side of line{suffix}"));
        }
    }
    let extra: Vec<usize> = (0..b.header.len())
        .filter(|j| !keys.iter().any(|k| k.1 == *j))
        .collect();
    let mut header = a.header.clone();
    for &j in &extra {
        let name = &b.header[j];
        header.push(if a.header.contains(name) {
            format!("{name} ({b_name})")
        } else {
            name.clone()
        });
    }
    header.extend(along_names.iter().cloned());
    let mut distances = Vec::new();
    let mut rows = crate::TextRows::new();
    for r in 0..ask.rows.len() {
        let Some((m, d)) = nearest(r, &ask_keys) else {
            continue;
        };
        distances.push(d);
        let (ra, rb) = if b_asks { (m, r) } else { (r, m) };
        let (row_a, row_b) = (a.rows.row(ra), b.rows.row(rb));
        let mut out: Vec<&str> = (0..a.header.len())
            .map(|c| row_a.get(c).unwrap_or(""))
            .chain(extra.iter().map(|&j| row_b.get(j).unwrap_or("")))
            .collect();
        let mut placed: Vec<String> = Vec::new();
        for (_, at, _) in &along {
            match at[r] {
                Some((c, side)) => {
                    placed.push(format!("{c:.4}"));
                    placed.push(format!("{side:.4}"));
                }
                None => placed.extend([String::new(), String::new()]),
            }
        }
        out.extend(placed.iter().map(String::as_str));
        rows.push(out);
    }
    // Most points of the asking file must lie on the other one.
    if rows.is_empty() || 2 * rows.len() < ask.rows.len() {
        return None;
    }
    distances.sort_by(f64::total_cmp);
    let mut names: Vec<String> = keys.iter().map(|k| a.header[k.0].clone()).collect();
    let (na, nb) = (&a.table.names, &b.table.names);
    names.push(format!(
        "({}, {}) ~ ({}, {})",
        na[ca.0], na[ca.1], nb[cb.0], nb[cb.1]
    ));
    let joined = Joined {
        keys: names,
        matched: rows.len(),
        rows: ask.rows.len(),
        repeated: 0,
        median_distance: Some(distances[distances.len() / 2]),
        along: along_names,
    };
    Some((build_table(header, rows, Vec::new()), joined))
}

/// Up to five column names, for an error message.
fn some_columns(names: &[String]) -> String {
    let mut out = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 5 {
        out.push_str(&format!(" and {} more", names.len() - 5));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(header: &[&str], rows: &[&[&str]]) -> Loaded {
        build_table(
            header.iter().map(|s| s.to_string()).collect(),
            rows.iter()
                .map(|r| r.iter().map(|s| s.to_string()).collect())
                .collect(),
            Vec::new(),
        )
    }

    #[test]
    fn matches_rows_on_the_shared_columns() {
        let a = loaded(
            &["line", "pk", "radius"],
            &[
                &["L1", "1.0", "300.5"],
                &["L1", "2.0", "310.2"],
                &["L2", "1.0", "0"],
            ],
        );
        let b = loaded(
            &["pk", "line", "radius", "cant"],
            &[
                &["2", "L1", "311.1", "0.1"],
                &["1", "L2", "0", "0"],
                &["9", "L3", "5", "1"],
            ],
        );
        let (j, how) = join(&a, &b, "measured").unwrap();
        assert_eq!(how.keys, ["line", "pk"]);
        assert_eq!((how.matched, how.rows, how.repeated), (2, 3, 0));
        assert_eq!(
            j.header,
            ["line", "pk", "radius", "radius (measured)", "cant"]
        );
        assert_eq!(j.rows.row(0), ["L1", "2.0", "310.2", "311.1", "0.1"]);
    }

    #[test]
    fn matches_points_to_the_nearest_point_of_the_other_file() {
        // A track every metre along a bend, and two switches given as
        // points a few centimetres off it, on the same track name.
        let mut track = Vec::new();
        for i in 0..200 {
            let t = i as f64 / 100.0;
            track.push(vec![
                "L1".to_string(),
                format!("{}", 1000 + i),
                format!("{:.3}", 100.0 * t.cos()),
                format!("{:.3}", 100.0 * t.sin()),
            ]);
        }
        let a = build_table(
            ["line", "pk", "coord_x", "coord_y"]
                .map(String::from)
                .to_vec(),
            track.into(),
            Vec::new(),
        );
        let point = |i: usize, dx: f64| {
            let t = i as f64 / 100.0;
            format!(
                "POINT ({:.3} {:.3})",
                100.0 * t.cos() + dx,
                100.0 * t.sin() - dx
            )
        };
        let b = loaded(
            &["line", "switch", "geom"],
            &[
                &["L1", "A1", &point(17, 0.05)],
                &["L1", "A2", &point(150, -0.08)],
                &["L1", "A3", "POINT (5000 5000)"],
            ],
        );
        let (j, how) = join(&a, &b, "switches").unwrap();
        assert_eq!(how.keys, ["line", "(coord_x, coord_y) ~ (geom#x, geom#y)"]);
        assert_eq!((how.matched, how.rows), (2, 3), "the far one is left out");
        assert!(how.median_distance.unwrap() < 0.12);
        assert_eq!(
            j.header,
            [
                "line",
                "pk",
                "coord_x",
                "coord_y",
                "switch",
                "geom",
                "pk along line",
                "side of line"
            ]
        );
        assert_eq!(&j.rows.row(0)[1], "1017");
        assert_eq!(&j.rows.row(1)[1], "1150");
        assert_eq!(how.along, ["pk along line", "side of line"]);
    }

    #[test]
    fn tells_where_points_fall_along_the_line_and_on_which_side() {
        // Two tracks of a ring, 4 m apart, a point every metre with its PK;
        // switches given as points with their own PK and offset, measured
        // on the track that `measured_on` names, not always their own.
        let mut track = Vec::new();
        for (via, radius) in [("1", 100.0), ("2", 104.0)] {
            for i in 0..300 {
                let t = i as f64 / radius;
                track.push(vec![
                    "L1".to_string(),
                    via.to_string(),
                    format!("{}", 1000 + i),
                    format!("{:.3}", radius * t.cos()),
                    format!("{:.3}", radius * t.sin()),
                ]);
            }
        }
        let a = build_table(
            ["line", "via", "pk", "coord_x", "coord_y"]
                .map(String::from)
                .to_vec(),
            track.into(),
            Vec::new(),
        );
        // Going the way the PK grows (anticlockwise), outwards is right.
        let switch = |on: i32, pk: f64, offset: f64| {
            let radius = if on == 1 { 100.0 } else { 104.0 };
            let t = (pk - 1000.0) / radius;
            let r = radius + offset;
            format!("POINT ({:.4} {:.4})", r * t.cos(), r * t.sin())
        };
        let rows: Vec<Vec<String>> = [
            (1, 1, 1012.3, 0.75),
            (2, 1, 1050.6, 3.2),
            (2, 1, 1101.25, 3.9),
            (1, 2, 1150.5, -3.6),
            (2, 1, 1201.75, 2.95),
            (1, 2, 1240.1, -4.1),
        ]
        .iter()
        .map(|&(via, on, pk, off): &(i32, i32, f64, f64)| {
            vec![
                "L1".to_string(),
                via.to_string(),
                on.to_string(),
                format!("{pk}"),
                format!("{off}"),
                switch(on, pk, off),
            ]
        })
        .collect();
        let b = build_table(
            ["line", "via", "measured_on", "pk", "offset", "geom"]
                .map(String::from)
                .to_vec(),
            rows.into(),
            Vec::new(),
        );
        let (j, how) = join(&b, &a, "track").unwrap();
        assert_eq!(how.keys[..2], ["line", "via"]);
        assert_eq!(
            how.along,
            [
                "pk along line by measured_on",
                "side of line by measured_on"
            ]
        );
        let col = |n: &str| j.header.iter().position(|h| h == n).unwrap();
        for row in &j.rows {
            let pk: f64 = row[col("pk")].parse().unwrap();
            let off: f64 = row[col("offset")].parse().unwrap();
            let along: f64 = row[col("pk along line by measured_on")].parse().unwrap();
            let side: f64 = row[col("side of line by measured_on")].parse().unwrap();
            // Chords of 1 m on a 100 m radius are 1 mm inside the arc.
            assert!((along - pk).abs() < 0.05, "{along} vs {pk}");
            assert!((side - off).abs() < 0.01, "{side} vs {off}");
        }
    }

    #[test]
    fn needs_a_shared_column() {
        let a = loaded(&["x"], &[&["1"]]);
        let b = loaded(&["y"], &[&["1"]]);
        assert!(join(&a, &b, "other").is_err());
    }

    #[test]
    fn matches_a_key_named_with_other_capitals() {
        let a = loaded(&["ID", "qty"], &[&["1", "2"], &["2", "3"]]);
        let b = loaded(&["id", "price"], &[&["2", "5"], &["1", "4"]]);
        let (t, joined) = join(&a, &b, "prices").unwrap();
        assert_eq!(joined.keys, ["ID"]);
        assert_eq!(t.header, ["ID", "qty", "price"]);
        assert_eq!(joined.matched, 2);
    }
}
