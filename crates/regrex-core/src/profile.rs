//! What each column of a table is for, worked out before any search.
//!
//! A formula search treats every column as a measurement. Real tables also
//! hold columns that say *which* formula applies (a curve type, a tax
//! regime), columns that split the rows into independent groups (a line, a
//! device, an account), a column that orders the rows of each group (a
//! chainage, a timestamp), codes and identifiers. [`profile`] tells them
//! apart with cheap counting, no search and no AI, so that the scan can
//! use each column for what it is and people (or an AI reading the result)
//! see how the table was understood.

use crate::scan::Table;
use std::collections::HashMap;

/// What a column is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    /// One value (or none): nothing to explain, nothing it explains.
    Constant,
    /// Two values: on/off, yes/no, a direction.
    Flag,
    /// Part of the key that splits the rows into independent sequences
    /// (a line and track, a device, an account).
    GroupKey,
    /// Orders the rows within each group, with a near-regular step (a
    /// chainage every metre, a timestamp every second).
    Order,
    /// A few values that hold over long runs of rows and decide which
    /// formula applies (a curve type, a mode, a regime).
    Regime,
    /// A code or label with a moderate number of values (a product code,
    /// a station name).
    Code,
    /// Almost one value per row, or per few rows: names an object.
    Identifier,
    /// A number with many values: a target or an input of formulas.
    Measurement,
}

impl Role {
    /// The role in one word, for reports.
    pub fn name(self) -> &'static str {
        match self {
            Role::Constant => "constant",
            Role::Flag => "flag",
            Role::GroupKey => "group key",
            Role::Order => "order",
            Role::Regime => "regime",
            Role::Code => "code",
            Role::Identifier => "identifier",
            Role::Measurement => "measurement",
        }
    }
}

/// What [`profile`] found about one column.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnProfile {
    /// What the column is used for.
    pub role: Role,
    /// Whether the column holds text read as categories (see
    /// [`Table::labels`]).
    pub category: bool,
    /// Rows with a value.
    pub present: usize,
    /// Different values.
    pub distinct: usize,
    /// Average number of consecutive rows with the same value, along the
    /// order axis within each group, when the table has one.
    pub mean_run: Option<f64>,
}

/// How a table is laid out, and what each column is for.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// One entry per column of the table.
    pub columns: Vec<ColumnProfile>,
    /// Columns whose values together split the rows into independent
    /// sequences; empty when the whole table is one sequence or has no
    /// order.
    pub groups: Vec<usize>,
    /// The column that orders the rows within each group, if any.
    pub order: Option<usize>,
}

impl Profile {
    /// The role of column `i`.
    pub fn role(&self, i: usize) -> Option<Role> {
        self.columns.get(i).map(|c| c.role)
    }

    /// Columns with the given role.
    pub fn with_role(&self, role: Role) -> Vec<usize> {
        (0..self.columns.len())
            .filter(|&i| self.columns[i].role == role)
            .collect()
    }

    /// The rows sorted by group and then by the order column, or `None`
    /// when the table has no order column. Rows missing the order value
    /// are left out.
    pub fn sorted_rows(&self, table: &Table) -> Option<Vec<usize>> {
        let order = self.order?;
        Some(sorted_rows(table, &self.groups, order))
    }

    /// The group (index into [`Profile::groups`] combinations) of each row,
    /// numbered in order of first appearance; all 0 without groups.
    pub fn group_of_rows(&self, table: &Table) -> Vec<usize> {
        group_ids(table, &self.groups)
    }
}

/// A text column with at most this many labels can be a regime.
const MAX_REGIME_VALUES: usize = 50;
/// A regime holds its value over this many rows on average.
const MIN_REGIME_RUN: f64 = 5.0;
/// A group key has at most this many values.
const MAX_GROUP_VALUES: usize = 1000;
/// Rows that may repeat a (group, order) pair: exports have a few.
const MAX_DUPLICATE_SHARE: f64 = 0.01;
/// Share of steps along the order axis that must equal the usual step.
const MIN_REGULAR_STEPS: f64 = 0.5;
/// At most this many key columns are combined.
const MAX_GROUP_COLUMNS: usize = 3;
/// Numeric columns with at most this many different whole numbers are
/// codes or regimes rather than measurements (text columns can have more).
const MAX_CODE_VALUES: usize = 12;

/// Works out what each column of `table` is for, and the table's groups
/// and order column. Cheap: a few passes of counting per column.
pub fn profile(table: &Table) -> Profile {
    let n = table.columns.len();
    let counts: Vec<(usize, usize)> = table
        .columns
        .iter()
        .map(|c| {
            let present = c.iter().filter(|v| v.is_finite()).count();
            (present, distinct(c))
        })
        .collect();
    let mut columns: Vec<ColumnProfile> = (0..n)
        .map(|i| {
            let (present, distinct) = counts[i];
            ColumnProfile {
                role: Role::Measurement,
                category: table.is_category(i),
                present,
                distinct,
                mean_run: None,
            }
        })
        .collect();

    let (groups, order) = find_structure(table, &columns);
    let sorted = order.map(|o| sorted_rows(table, &groups, o));
    let group_of = group_ids(table, &groups);

    for (i, col) in columns.iter_mut().enumerate() {
        col.mean_run = sorted
            .as_ref()
            .map(|rows| mean_run(&table.columns[i], rows, &group_of));
        col.role = if col.distinct <= 1 {
            Role::Constant
        } else if groups.contains(&i) {
            Role::GroupKey
        } else if order == Some(i) {
            Role::Order
        } else if col.distinct == 2
            && !(col.category && col.mean_run.is_some_and(|r| r >= MIN_REGIME_RUN))
        {
            // Text with two values that holds over runs of rows (slope or
            // vertical curve) is a regime; anything else with two values
            // is a flag.
            Role::Flag
        } else if col.category || is_code(&table.columns[i], col.distinct) {
            if col.distinct * 2 > col.present
                && (col.category || looks_like_ids(&table.columns[i], col.distinct))
            {
                Role::Identifier
            } else if col.distinct * 2 > col.present {
                // A spread of whole numbers on a small table (weights in
                // whole kilos) is measured (#551).
                Role::Measurement
            } else if col.distinct <= MAX_REGIME_VALUES
                && col.mean_run.is_none_or(|r| r >= MIN_REGIME_RUN)
            {
                Role::Regime
            } else {
                Role::Code
            }
        } else {
            Role::Measurement
        };
    }
    Profile {
        columns,
        groups,
        order,
    }
}

/// Number of different finite values.
fn distinct(x: &[f64]) -> usize {
    let mut seen: HashMap<u64, ()> = HashMap::new();
    for v in x.iter().filter(|v| v.is_finite()) {
        seen.insert(key(*v), ());
    }
    seen.len()
}

/// A hashable key for a value (`-0.0` and `0.0` are the same).
fn key(v: f64) -> u64 {
    if v == 0.0 {
        0
    } else {
        v.to_bits()
    }
}

/// Whether a numeric column looks like a code: few different whole numbers.
fn is_code(x: &[f64], distinct: usize) -> bool {
    distinct <= MAX_CODE_VALUES && whole_numbers(x)
}

/// Whether whole numbers with few repeats look like identifiers: nearly
/// consecutive (`1, 2, 3, 5, 6`), or codes of five digits or more
/// (`10234, 10871`), not a spread of measured values (`50, 62, 71`).
fn looks_like_ids(x: &[f64], distinct: usize) -> bool {
    let (lo, hi) = x
        .iter()
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    hi - lo < 2.0 * distinct as f64 || lo.abs().min(hi.abs()) >= 10_000.0
}

/// Whether every value is a whole number.
fn whole_numbers(x: &[f64]) -> bool {
    x.iter().filter(|v| v.is_finite()).all(|v| v.fract() == 0.0)
}

/// The group keys and the order column, if the table has them.
///
/// The order column is a numeric column that is (almost) unique within
/// groups and whose sorted values advance by a near-regular step: a
/// chainage every metre, a timestamp every second. The groups are the
/// fewest low-cardinality columns that make it unique.
fn find_structure(table: &Table, columns: &[ColumnProfile]) -> (Vec<usize>, Option<usize>) {
    let n_rows = table.n_rows();
    if n_rows < 10 {
        return (Vec::new(), None);
    }
    let key_candidates: Vec<usize> = (0..columns.len())
        .filter(|&i| {
            let c = &columns[i];
            c.distinct >= 2
                && c.distinct <= MAX_GROUP_VALUES
                && c.present * 10 >= n_rows * 9
                && (c.category || whole_numbers(&table.columns[i]))
        })
        .collect();
    let mut codes: Vec<Option<Codes>> = vec![None; columns.len()];
    for &k in &key_candidates {
        codes[k] = Some(Codes::of(&table.columns[k]));
    }
    let mut best: Option<(f64, Vec<usize>, usize)> = None;
    for (o, c) in columns.iter().enumerate() {
        if c.category || c.present * 10 < n_rows * 9 || c.distinct * 20 < c.present {
            continue;
        }
        let groups = group_keys(table, o, &key_candidates, &codes);
        let Some(groups) = groups else { continue };
        // A group holds rows: keys that leave most rows alone in theirs
        // (29 groups of 30 rows) group nothing.
        if !groups.is_empty() {
            let n_groups = group_ids(table, &groups).iter().max().map_or(1, |m| m + 1);
            if n_groups * 2 > n_rows {
                continue;
            }
        }
        let regular = regular_steps(table, &groups, o);
        if regular < MIN_REGULAR_STEPS {
            continue;
        }
        // The more regular step; then an axis within groups (a chainage
        // per track) over one that runs through the whole table (a row
        // counter).
        let score = regular + 0.01 * groups.len() as f64;
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, groups, o));
        }
    }
    match best {
        Some((_, groups, o)) => {
            let groups = with_block_columns(table, groups, o, &key_candidates, columns);
            (groups, Some(o))
        }
        None => (Vec::new(), None),
    }
}

/// `groups` plus the key candidates whose every value fills one block of
/// rows per group: when tracks 1 and 2 already make the chainage unique,
/// the line (one block of rows per line on each track) is a group key too.
fn with_block_columns(
    table: &Table,
    mut groups: Vec<usize>,
    order: usize,
    candidates: &[usize],
    columns: &[ColumnProfile],
) -> Vec<usize> {
    let rows = sorted_rows(table, &groups, order);
    let group_of = group_ids(table, &groups);
    let n_groups = group_of.iter().max().map_or(1, |m| m + 1);
    let o = &table.columns[order];
    let step = usual_step(table, &rows, &group_of, order);
    let mut same = SameStep::default();
    for &c in candidates {
        if c == order || groups.contains(&c) {
            continue;
        }
        let x = &table.columns[c];
        let (mut runs, mut seamless) = (1, 0);
        for w in rows.windows(2) {
            if group_of[w[0]] != group_of[w[1]] {
                runs += 1;
            } else if x[w[0]] != x[w[1]] {
                runs += 1;
                // The order goes on with its usual step across the change:
                // a section of one sequence (an interlocking area along a
                // line), not a separate sequence.
                if step.is_some_and(|s| same.is(o[w[1]] - o[w[0]], s)) {
                    seamless += 1;
                }
            }
        }
        let changes = runs - n_groups;
        // A block per value and group at most (a value present on only
        // some groups makes fewer), and a jump of the order at each block.
        if runs <= columns[c].distinct.max(1) * n_groups
            && runs < rows.len() / 20
            && seamless * 10 <= changes
        {
            groups.push(c);
        }
    }
    groups.sort_unstable();
    groups
}

/// The fewest of `candidates` that, with column `order`, identify nearly
/// every row; `None` if no such set of up to [`MAX_GROUP_COLUMNS`] exists.
/// `codes` holds the [`Codes`] of each candidate.
fn group_keys(
    table: &Table,
    order: usize,
    candidates: &[usize],
    codes: &[Option<Codes>],
) -> Option<Vec<usize>> {
    // The rows with an order value, each in a class of the rows that share
    // its order value and chosen group values so far: the rows less the
    // classes are the duplicates (as [`duplicates`] counts them).
    let x = &table.columns[order];
    let rows: Vec<usize> = (0..table.n_rows()).filter(|&r| x[r].is_finite()).collect();
    let order_codes = Codes::of(x);
    // Numbered again from 0 over the rows kept: a missing order value has
    // a code too, which none of them takes.
    let mut dense: HashMap<u32, u32> = HashMap::new();
    let mut class: Vec<u32> = rows
        .iter()
        .map(|&r| {
            let next = dense.len() as u32;
            *dense.entry(order_codes.ids[r]).or_insert(next)
        })
        .collect();
    let mut classes = dense.len() as u32;
    let mut chosen: Vec<usize> = Vec::new();
    let mut dups = rows.len() - classes as usize;
    let allowed = (MAX_DUPLICATE_SHARE * table.n_rows() as f64) as usize;
    while dups > allowed {
        if chosen.len() >= MAX_GROUP_COLUMNS {
            return None;
        }
        let next: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|c| !chosen.contains(c) && *c != order)
            .collect();
        let with = |pairs: &mut Pairs, c: usize| {
            let ids = codes[c].as_ref().expect("codes of every candidate");
            let split = pairs.count(&class, classes, &rows, ids);
            (rows.len() - split, c)
        };
        // On a wide table, the candidates on all cores.
        #[cfg(feature = "parallel")]
        let (d, c) = {
            use rayon::prelude::*;
            next.into_par_iter()
                .map_init(Pairs::default, with)
                .min_by_key(|&(d, c)| (d, c))?
        };
        #[cfg(not(feature = "parallel"))]
        let (d, c) = {
            let mut pairs = Pairs::default();
            next.into_iter()
                .map(|c| with(&mut pairs, c))
                .min_by_key(|&(d, c)| (d, c))?
        };
        if d >= dups {
            return None;
        }
        let ids = codes[c].as_ref().expect("codes of every candidate");
        (class, classes) = Pairs::renumber(&class, &rows, ids);
        chosen.push(c);
        dups = d;
    }
    chosen.sort_unstable();
    Some(chosen)
}

/// Each row's value in a column as a number from 0, the same for equal
/// values (by [`key`], so `-0.0` is `0.0`).
#[derive(Clone)]
struct Codes {
    ids: Vec<u32>,
    count: u32,
}

impl Codes {
    fn of(x: &[f64]) -> Codes {
        let mut seen: HashMap<u64, u32> = HashMap::new();
        let ids = x
            .iter()
            .map(|&v| {
                let next = seen.len() as u32;
                *seen.entry(key(v)).or_insert(next)
            })
            .collect();
        Codes {
            ids,
            count: seen.len() as u32,
        }
    }
}

/// Room to count the different (class, code) pairs of rows, kept between
/// counts so a wide table's million counts allocate nothing.
#[derive(Default)]
struct Pairs {
    /// For each pair, the count it was last seen in (with few pairs).
    seen: Vec<u32>,
    round: u32,
    /// The pairs themselves, sorted (with many).
    sorted: Vec<u64>,
}

/// Pairs above which [`Pairs`] sorts them instead of marking each.
const MARKED_PAIRS: usize = 1 << 20;

impl Pairs {
    /// How many different (class, code) pairs `rows` have.
    fn count(&mut self, class: &[u32], classes: u32, rows: &[usize], codes: &Codes) -> usize {
        let room = classes as usize * codes.count as usize;
        if room <= MARKED_PAIRS {
            if self.seen.len() < room {
                self.seen.resize(room, 0);
            }
            self.round = self.round.wrapping_add(1);
            if self.round == 0 {
                self.seen.iter_mut().for_each(|s| *s = 0);
                self.round = 1;
            }
            let mut different = 0;
            for (&k, &r) in class.iter().zip(rows) {
                let pair = k as usize * codes.count as usize + codes.ids[r] as usize;
                if self.seen[pair] != self.round {
                    self.seen[pair] = self.round;
                    different += 1;
                }
            }
            different
        } else {
            self.sorted.clear();
            self.sorted.extend(
                class
                    .iter()
                    .zip(rows)
                    .map(|(&k, &r)| (k as u64) << 32 | codes.ids[r] as u64),
            );
            self.sorted.sort_unstable();
            self.sorted.dedup();
            self.sorted.len()
        }
    }

    /// The classes of `rows` split by `codes`, numbered from 0.
    fn renumber(class: &[u32], rows: &[usize], codes: &Codes) -> (Vec<u32>, u32) {
        let mut ids: HashMap<u64, u32> = HashMap::new();
        let class = class
            .iter()
            .zip(rows)
            .map(|(&k, &r)| {
                let next = ids.len() as u32;
                *ids.entry((k as u64) << 32 | codes.ids[r] as u64)
                    .or_insert(next)
            })
            .collect();
        (class, ids.len() as u32)
    }
}

/// Rows whose (group values, order value) appeared before: the rows with
/// an order value, less the different keys among them. [`group_keys`]
/// counts them by classes of rows; this is what it must agree with.
#[cfg(test)]
fn duplicates(table: &Table, groups: &[usize], order: usize) -> usize {
    debug_assert!(groups.len() <= MAX_GROUP_COLUMNS);
    // Keys as long as the columns they hold: sorting shorter keys of a
    // million rows takes a fraction of the time.
    match groups.len() {
        0 => duplicates_of::<1>(table, groups, order),
        1 => duplicates_of::<2>(table, groups, order),
        2 => duplicates_of::<3>(table, groups, order),
        _ => duplicates_of::<{ MAX_GROUP_COLUMNS + 1 }>(table, groups, order),
    }
}

/// [`duplicates`] with keys of `N` values: the groups, then the order.
#[cfg(test)]
fn duplicates_of<const N: usize>(table: &Table, groups: &[usize], order: usize) -> usize {
    debug_assert!(groups.len() < N);
    let x = &table.columns[order];
    let mut keys: Vec<[u64; N]> = (0..table.n_rows())
        .filter(|&r| x[r].is_finite())
        .map(|r| {
            let mut k = [0; N];
            for (slot, &g) in k.iter_mut().zip(groups) {
                *slot = key(table.columns[g][r]);
            }
            k[groups.len()] = key(x[r]);
            k
        })
        .collect();
    let rows = keys.len();
    keys.sort_unstable();
    keys.dedup();
    rows - keys.len()
}

/// The values of up to [`MAX_GROUP_COLUMNS`] group columns and one more
/// column of a row, as a key that needs no allocation.
type GroupKey = [u64; MAX_GROUP_COLUMNS + 1];

/// The [`GroupKey`] of row `r` for `groups`, the last places left at 0.
fn group_key(table: &Table, groups: &[usize], r: usize) -> GroupKey {
    let mut k = [0; MAX_GROUP_COLUMNS + 1];
    for (slot, &g) in k.iter_mut().zip(groups) {
        *slot = key(table.columns[g][r]);
    }
    k
}

/// Share of consecutive steps of `order` (sorted within each group) equal
/// to the most common step, or 0 when it is surely below
/// [`MIN_REGULAR_STEPS`] (the only use of a share that low).
fn regular_steps(table: &Table, groups: &[usize], order: usize) -> f64 {
    let rows = sorted_rows(table, groups, order);
    let group_of = group_ids(table, groups);
    if !maybe_regular(table, &rows, &group_of, order) {
        return 0.0;
    }
    step_counts(table, &rows, &group_of, order)
        .map_or(0.0, |(_, most, total)| most as f64 / total as f64)
}

/// Whether the most common step of [`step_counts`] could be at least
/// [`MIN_REGULAR_STEPS`] of the steps, told without rounding every step
/// (which takes most of the time on a column of a million different
/// values). Steps that round to the same 10 significant digits are within
/// a billionth of each other, so they fall in one run of the sorted steps
/// where each is that close to the next: the largest such run bounds the
/// count of the most common rounded step.
fn maybe_regular(table: &Table, rows: &[usize], group_of: &[usize], order: usize) -> bool {
    let x = &table.columns[order];
    let mut steps: Vec<f64> = rows
        .windows(2)
        .filter(|w| group_of[w[0]] == group_of[w[1]])
        .map(|w| x[w[1]] - x[w[0]])
        .filter(|&s| s != 0.0)
        .collect();
    if steps.is_empty() {
        return false;
    }
    steps.sort_unstable_by(f64::total_cmp);
    let close = |a: f64, b: f64| (b - a).abs() <= 2e-9 * a.abs().max(b.abs());
    let (mut run, mut largest) = (1, 1);
    for w in steps.windows(2) {
        run = if close(w[0], w[1]) { run + 1 } else { 1 };
        largest = largest.max(run);
    }
    largest as f64 >= MIN_REGULAR_STEPS * steps.len() as f64
}

/// The most common step of `order` along `rows` within groups.
fn usual_step(table: &Table, rows: &[usize], group_of: &[usize], order: usize) -> Option<f64> {
    step_counts(table, rows, group_of, order).map(|(step, _, _)| step)
}

/// The most common nonzero step, how many steps equal it, and how many
/// nonzero steps there are.
fn step_counts(
    table: &Table,
    rows: &[usize],
    group_of: &[usize],
    order: usize,
) -> Option<(f64, usize, usize)> {
    let x = &table.columns[order];
    let mut steps: HashMap<u64, usize> = HashMap::new();
    let mut rounded: HashMap<u64, u64> = HashMap::new();
    let mut total = 0;
    for w in rows.windows(2) {
        if group_of[w[0]] != group_of[w[1]] {
            continue;
        }
        let step = x[w[1]] - x[w[0]];
        if step == 0.0 {
            continue;
        }
        // Steps repeat on a regular axis: each one is rounded once.
        let rounded = *rounded
            .entry(step.to_bits())
            .or_insert_with(|| key(round_step(step)));
        *steps.entry(rounded).or_default() += 1;
        total += 1;
    }
    let (&k, &most) = steps
        .iter()
        .max_by_key(|&(k, n)| (*n, std::cmp::Reverse(*k)))?;
    Some((f64::from_bits(k), most, total))
}

/// A step rounded to 9 significant digits, so that floating point noise in
/// the steps of a regular axis (0.1, 0.30000000000000004) disappears.
fn round_step(step: f64) -> f64 {
    format!("{step:.9e}").parse().unwrap_or(step)
}

/// Whether a step rounds to a given one ([`round_step`]), each different
/// step rounded once.
#[derive(Default)]
struct SameStep(HashMap<u64, f64>);

impl SameStep {
    fn is(&mut self, a: f64, b: f64) -> bool {
        *self.0.entry(a.to_bits()).or_insert_with(|| round_step(a)) == b
    }
}

/// Group number of each row, in order of first appearance.
fn group_ids(table: &Table, groups: &[usize]) -> Vec<usize> {
    if groups.is_empty() {
        return vec![0; table.n_rows()];
    }
    if groups.len() > MAX_GROUP_COLUMNS + 1 {
        // More group columns than a key holds (block columns added to the
        // groups found): keys of any length.
        let mut ids: HashMap<Vec<u64>, usize> = HashMap::new();
        return (0..table.n_rows())
            .map(|r| {
                let k: Vec<u64> = groups.iter().map(|&g| key(table.columns[g][r])).collect();
                let next = ids.len();
                *ids.entry(k).or_insert(next)
            })
            .collect();
    }
    let mut ids: HashMap<GroupKey, usize> = HashMap::new();
    (0..table.n_rows())
        .map(|r| {
            let next = ids.len();
            *ids.entry(group_key(table, groups, r)).or_insert(next)
        })
        .collect()
}

/// Rows sorted by group (in order of first appearance) and then by `order`;
/// rows without an order value are left out.
fn sorted_rows(table: &Table, groups: &[usize], order: usize) -> Vec<usize> {
    let group_of = group_ids(table, groups);
    let x = &table.columns[order];
    let mut rows: Vec<usize> = (0..table.n_rows()).filter(|&r| x[r].is_finite()).collect();
    rows.sort_by(|&a, &b| {
        group_of[a]
            .cmp(&group_of[b])
            .then(x[a].total_cmp(&x[b]))
            .then(a.cmp(&b))
    });
    rows
}

/// Average length of runs of equal values along `rows`, a run ending at a
/// change of value or of group. Missing values count as a value.
fn mean_run(x: &[f64], rows: &[usize], group_of: &[usize]) -> f64 {
    if rows.is_empty() {
        return 0.0;
    }
    let mut runs = 1;
    for w in rows.windows(2) {
        let (a, b) = (x[w[0]], x[w[1]]);
        let same = a == b || a.is_nan() && b.is_nan();
        if !same || group_of[w[0]] != group_of[w[1]] {
            runs += 1;
        }
    }
    rows.len() as f64 / runs as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_of_rows_count_the_duplicates_as_sorting_keys_does() {
        // #416: group_keys splits classes of rows instead of sorting a key
        // per row; on few values, with gaps and both zeros.
        let mut seed = 7u64;
        let mut next = |m: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        for _ in 0..30 {
            let columns: Vec<Vec<f64>> = (0..5)
                .map(|_| {
                    (0..60)
                        .map(|_| match next(12) {
                            0 => f64::NAN,
                            1 => -0.0,
                            v => v as f64,
                        })
                        .collect()
                })
                .collect();
            let table = Table {
                names: (0..5).map(|i| format!("c{i}")).collect(),
                columns,
                ..Table::default()
            };
            let codes: Vec<Codes> = table.columns.iter().map(|c| Codes::of(c)).collect();
            for order in 0..5 {
                let x = &table.columns[order];
                let rows: Vec<usize> = (0..60).filter(|&r| x[r].is_finite()).collect();
                let mut class: Vec<u32> = rows.iter().map(|&r| codes[order].ids[r]).collect();
                let mut groups = Vec::new();
                for g in (0..5).filter(|&g| g != order).take(MAX_GROUP_COLUMNS) {
                    let split = Pairs::default().count(&class, 60, &rows, &codes[g]);
                    // So many classes that the pairs are sorted, not marked.
                    let sorted = Pairs::default().count(&class, 1 << 20, &rows, &codes[g]);
                    assert_eq!(split, sorted);
                    groups.push(g);
                    assert_eq!(rows.len() - split, duplicates(&table, &groups, order));
                    class = Pairs::renumber(&class, &rows, &codes[g]).0;
                }
            }
        }
    }

    /// Two tracks of 200 metres, with a curve type in runs, a measurement
    /// and an id per row.
    fn track() -> Table {
        let mut track = Vec::new();
        let mut pk = Vec::new();
        let mut kind = Vec::new();
        let mut radius = Vec::new();
        let mut id = Vec::new();
        for t in 0..2 {
            for m in 0..200 {
                track.push(t as f64);
                // The second track is listed backwards.
                pk.push(if t == 0 { 1000 + m } else { 1199 - m } as f64);
                let k = (m / 25) % 3;
                kind.push(k as f64);
                radius.push(if k == 0 { 0.0 } else { 300.5 + (m % 7) as f64 });
                id.push((t * 200 + m) as f64 * 1.5);
            }
        }
        Table {
            names: ["track", "pk", "kind", "radius", "id"]
                .map(String::from)
                .to_vec(),
            columns: vec![track, pk, kind, radius, id],
            labels: vec![
                Some(vec!["1".into(), "2".into()]),
                None,
                Some(vec![
                    "Straight".into(),
                    "Clothoid".into(),
                    "Circular".into(),
                ]),
                None,
                None,
            ],
            ..Table::default()
        }
    }

    #[test]
    fn steps_with_rounding_noise_are_regular_and_scattered_ones_are_not() {
        // 0.1 added up: the steps differ in their last bits.
        let mut x = vec![0.0];
        for _ in 0..500 {
            x.push(x.last().unwrap() + 0.1);
        }
        // Scattered values: sorted, their steps are all different.
        let y: Vec<f64> = (0..501u64)
            .map(|i| ((i as f64).sin() * 43_758.545_3).fract().abs() * 100.0)
            .collect();
        let t = Table {
            names: vec!["x".into(), "y".into()],
            columns: vec![x, y],
            ..Table::default()
        };
        let rows = sorted_rows(&t, &[], 0);
        let group_of = group_ids(&t, &[]);
        assert!(maybe_regular(&t, &rows, &group_of, 0));
        assert!(regular_steps(&t, &[], 0) > 0.99);
        assert_eq!(regular_steps(&t, &[], 1), 0.0);
    }

    #[test]
    fn finds_groups_order_and_regimes() {
        let t = track();
        let p = profile(&t);
        assert_eq!(p.groups, vec![0]);
        assert_eq!(p.order, Some(1));
        let roles: Vec<Role> = p.columns.iter().map(|c| c.role).collect();
        assert_eq!(
            roles,
            [
                Role::GroupKey,
                Role::Order,
                Role::Regime,
                Role::Measurement,
                Role::Measurement
            ]
        );
        let rows = p.sorted_rows(&t).unwrap();
        assert_eq!(rows[200], 399, "the second track starts at its lowest pk");
        assert!(p.columns[2].mean_run.unwrap() >= 20.0);
    }

    #[test]
    fn whole_kilos_on_a_small_table_are_measured() {
        // Weights in whole kilos are no identifier; a row number and codes
        // of five digits are (#551).
        let t = Table {
            names: ["w", "n", "code"].map(String::from).to_vec(),
            columns: vec![
                vec![50.0, 62.0, 71.0, 83.0, 95.0, 58.0, 77.0],
                vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0],
                vec![
                    10234.0, 10871.0, 12002.0, 19913.0, 15550.0, 11111.0, 17070.0,
                ],
            ],
            ..Table::default()
        };
        let roles: Vec<Role> = profile(&t).columns.iter().map(|c| c.role).collect();
        assert_eq!(
            roles,
            [Role::Measurement, Role::Identifier, Role::Identifier]
        );
    }

    #[test]
    fn a_shuffled_category_is_a_code_not_a_regime() {
        let mut t = track();
        // Same labels, but changing at every row.
        t.columns[2] = (0..400).map(|r| ((r * 7) % 3) as f64).collect();
        let p = profile(&t);
        assert_eq!(p.columns[2].role, Role::Code);
    }

    #[test]
    fn keys_that_leave_rows_alone_are_no_groups() {
        // A price per row, nearly all different, and a small count: no
        // group holds more than a row or two.
        let price: Vec<f64> = (0..30).map(|i| f64::from((i * 37) % 97 + 1)).collect();
        let qty: Vec<f64> = (0..30).map(|i| f64::from(i % 9 + 1)).collect();
        let amount: Vec<f64> = price.iter().zip(&qty).map(|(p, q)| p * q).collect();
        let t = Table {
            names: vec!["qty".into(), "price".into(), "amount".into()],
            columns: vec![qty, price, amount],
            ..Table::default()
        };
        assert!(profile(&t).groups.is_empty());
    }

    #[test]
    fn a_table_without_order_has_no_groups() {
        let t = Table {
            names: vec!["a".into(), "b".into(), "c".into()],
            columns: vec![
                (0..50).map(|i| (((i * 37) % 101) as f64).sqrt()).collect(),
                (0..50).map(|i| (i % 4) as f64).collect(),
                (0..50).map(|i| (i % 2) as f64).collect(),
            ],
            ..Table::default()
        };
        let p = profile(&t);
        assert_eq!(p.order, None);
        assert!(p.groups.is_empty());
        assert_eq!(p.columns[1].role, Role::Regime);
        assert_eq!(p.columns[2].role, Role::Flag);
    }
}
