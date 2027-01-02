//! Rules behind yes/no columns and categories.
//!
//! A flag or a category is often set by a condition on other columns rather
//! than computed: `adult_male = 1 when who = man`, `alone = 1 when sibsp = 0
//! and parch = 0`, `late = 1 when delivered > due`, `band = low when
//! income < 20000; mid when 20000 <= income < 50000; high when income >=
//! 50000`. The formula search skips such columns (their values are labels or
//! 0 and 1), so they are looked for here, from the simplest rule up:
//!
//! 1. one column: its values map to the labels (`who = man` gives 1), or
//!    the labels follow each other along it (thresholds, found by dynamic
//!    programming on a sample of rows);
//! 2. for flags, a difference of two columns above a threshold (`x > y`);
//! 3. for flags, two conditions that must both hold (each the tightest
//!    one that every row of the flag meets);
//! 4. for categories, one label set apart by a condition and the others
//!    by one column (`child when age < 16; otherwise man when sex = male;
//!    woman when sex = female`).
//!
//! Every rule is checked on all rows and kept only when it holds on nearly
//! all of them. Rules between two text columns are left to the text
//! relations, and a number column with a formula per category to the scan.

use crate::expr::format_number;
use crate::scan::Table;

/// A rule that sets a flag or a category.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// The column set by the rule.
    pub column: usize,
    /// The rule, with column names and labels: `1 when who = man, else 0`.
    pub text: String,
    /// The columns the rule reads, in the order they appear in it.
    pub inputs: Vec<usize>,
    /// Rows where it holds.
    pub matched: usize,
    /// Rows where the column and every input the rule needs are known.
    pub checked: usize,
    /// Rows (from 0) that break it.
    pub wrong: Vec<usize>,
}

/// Labels a category may have to be looked at.
const MAX_LABELS: usize = 8;
/// Values a column may have to be read as keys (`pclass in {1, 3}`).
const MAX_KEYS: usize = 12;
/// Values of a text column from which the text relations look at it
/// (`set by`), so a rule would say the same.
const TEXT_SET_KEYS: usize = 10;
/// Rows a rule on two columns must be checked on: with fewer, two
/// conditions fit by chance.
const MIN_ROWS_TWO: usize = 100;
/// Rows each label must have: with fewer, any column splits them.
const MIN_CLASS: usize = 5;
/// Rows a label must have when the others are cut along one column on
/// every row (grades, with a few A's).
const MIN_RARE_CLASS: usize = 2;
/// Rows a rule must be checked on.
const MIN_ROWS: usize = 20;
/// Share of the checked rows a rule may break on (cells typed wrong).
const MAX_WRONG: f64 = 0.01;
/// Share of the rows of the rarest label a rule may get wrong.
const MAX_WRONG_OF_CLASS: f64 = 0.1;
/// Rows thresholds are looked for on, before checking every row.
const SAMPLE: usize = 4000;
/// Sample rows a pair of columns is first tried on.
const PREFILTER: usize = 256;
/// Conditions tried in pairs for a flag, the most telling first.
const MAX_ATOMS: usize = 200;
/// Rows per key a map from one column must have on average.
const ROWS_PER_KEY: usize = 5;

/// Whether columns `a` and `b` are the same text column, or numbers read
/// out of it (`note` and `note#count`, `geom#x` and `geom#y`): one is
/// computed from the other, so a rule between them always holds.
fn read_from_same_text(table: &Table, a: usize, b: usize) -> bool {
    let (na, nb) = (&table.names[a], &table.names[b]);
    if !(na.contains('#') || nb.contains('#')) {
        return false;
    }
    let base = |n: &str| n.split('#').next().unwrap_or(n).to_string();
    base(na) == base(nb)
}

/// Every rule that sets a flag or a category of `table`.
///
/// `skip` lists columns not to explain (copies, identifiers).
pub fn find_rules(table: &Table, skip: &[usize]) -> Vec<Rule> {
    let n = table.n_rows();
    if n < MIN_ROWS {
        return Vec::new();
    }
    let sample = spread(n, SAMPLE);
    let cols: Vec<Column> = (0..table.columns.len())
        .map(|i| Column::new(table, i, &sample))
        .collect();
    let mut out: Vec<Rule> = Vec::new();
    for t in 0..cols.len() {
        if skip.contains(&t) {
            continue;
        }
        let target = &cols[t];
        let k = target.values.len();
        let flag = !target.category && k == 2;
        // A number of a few values set in tiers of another column (a
        // shipping rate by bands of weight, #537).
        let tiers = !target.category && (3..=MAX_LABELS).contains(&k);
        if !(flag || tiers || target.category && (2..=MAX_LABELS).contains(&k)) {
            continue;
        }
        let y: Vec<Option<usize>> = table.columns[t].iter().map(|&v| target.key(v)).collect();
        let mut counts = vec![0usize; k];
        for c in y.iter().flatten() {
            counts[*c] += 1;
        }
        // A grade with a few rows (4 A's of 150) is kept when the labels
        // are cuts of one column on every row: with three labels or more,
        // such exact cuts do not come by chance (#611).
        let rare = counts.iter().any(|&c| c < MIN_CLASS);
        if rare && (k < 3 || counts.iter().any(|&c| c < MIN_RARE_CLASS) || tiers) {
            continue;
        }
        if !in_many_runs(&y, k, &counts) {
            continue;
        }
        // A column set by this one (adult_male by who) would explain it
        // in a circle, a code that holds the label (`L3|1` for line `L3`)
        // says nothing new, and neither does a number read out of the
        // same text (`note#count` from `note`).
        let excluded: Vec<usize> = (0..cols.len())
            .filter(|&c| {
                c != t
                    && (set_by(table, &cols, t, c)
                        || holds_label(table, t, c)
                        || read_from_same_text(table, t, c))
            })
            .collect();
        let ctx = Ctx {
            table,
            cols: &cols,
            target: t,
            y: &y,
            k,
            sample: &sample,
            excluded: &excluded,
        };
        // One to one with a column that is not a flag: a category the scan
        // already explains (pclass by class), or a code and its name.
        if (0..cols.len())
            .any(|c| c != t && (target.category || cols[c].distinct > 2) && ctx.one_to_one(c))
        {
            continue;
        }
        if rare {
            let rule = (0..cols.len())
                .filter(|&c| c != t && !excluded.contains(&c) && cols[c].distinct > MAX_KEYS)
                .filter_map(|c| ctx.thresholds(c, None))
                .find(|r| r.wrong.is_empty() && r.checked >= MIN_ROWS_TWO);
            out.extend(rule);
            continue;
        }
        if tiers {
            // Only exact cuts of one column of many values: a few numbers
            // also follow any column by chance, or as codes.
            let rule = (0..cols.len())
                .filter(|&c| c != t && !excluded.contains(&c) && cols[c].distinct > MAX_KEYS)
                .filter_map(|c| ctx.thresholds(c, None))
                .filter(|r| r.wrong.is_empty())
                .find_map(|r| ctx.accept(r));
            out.extend(rule);
            continue;
        }
        let rule = ctx
            .one_column()
            // A yes/no label set by one column above another (`late = yes
            // when delivered > due`) is a flag too (#607).
            .or_else(|| if k == 2 { ctx.difference() } else { None })
            // Two conditions for a yes/no label too (`vip = yes when spend
            // >= 1000 and visits >= 10`, #628).
            .or_else(|| if k == 2 { ctx.both() } else { ctx.one_apart() });
        if let Some(rule) = rule {
            out.push(rule);
        }
    }
    // A flag that is a copy of another flag is said once, for the later
    // column.
    let pairs: Vec<(usize, usize)> = out
        .iter()
        .filter(|r| r.inputs.len() == 1 && r.wrong.is_empty())
        .map(|r| (r.column, r.inputs[0]))
        .collect();
    out.retain(|r| {
        !(r.inputs.len() == 1
            && r.wrong.is_empty()
            && r.inputs[0] > r.column
            && pairs.contains(&(r.inputs[0], r.column)))
    });
    out
}

/// A column seen as keys: its distinct values (when there are few) and
/// how it is shown.
struct Column {
    category: bool,
    timestamp: bool,
    /// Distinct values, sorted; empty when there are more than
    /// [`MAX_KEYS`].
    values: Vec<f64>,
    /// Number of distinct values (up to [`MAX_KEYS`] + 1).
    distinct: usize,
    min: f64,
    max: f64,
    /// Whether the values only go up, or only down, along the rows.
    sorted: bool,
    /// Index of each row's value among `values` ([`NO_KEY`] when missing),
    /// for columns with few values.
    keys: Vec<u8>,
    /// Sample rows with a value, sorted by it, for columns compared with
    /// thresholds.
    order: Vec<usize>,
}

/// Key of a missing cell.
const NO_KEY: u8 = u8::MAX;

impl Column {
    fn new(table: &Table, i: usize, sample: &[usize]) -> Self {
        let col = &table.columns[i];
        let mut values: Vec<f64> = Vec::new();
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for &v in col.iter().filter(|v| v.is_finite()) {
            min = min.min(v);
            max = max.max(v);
            if values.len() <= MAX_KEYS && !values.contains(&v) {
                values.push(v);
            }
        }
        let distinct = values.len();
        if distinct > MAX_KEYS {
            values.clear();
        }
        values.sort_by(f64::total_cmp);
        let known: Vec<f64> = col.iter().copied().filter(|v| v.is_finite()).collect();
        let sorted =
            known.windows(2).all(|w| w[1] >= w[0]) || known.windows(2).all(|w| w[1] <= w[0]);
        let mut c = Column {
            category: table.is_category(i),
            timestamp: table.is_timestamp(i),
            values,
            distinct,
            min,
            max,
            sorted,
            keys: Vec::new(),
            order: Vec::new(),
        };
        if !c.values.is_empty() {
            c.keys = col
                .iter()
                .map(|&v| c.key(v).map_or(NO_KEY, |k| k as u8))
                .collect();
        }
        if c.ordered() {
            c.order = sample
                .iter()
                .copied()
                .filter(|&r| col[r].is_finite())
                .collect();
            c.order.sort_by(|&a, &b| col[a].total_cmp(&col[b]));
        }
        c
    }

    /// Index of `v` among the distinct values.
    fn key(&self, v: f64) -> Option<usize> {
        if !v.is_finite() {
            return None;
        }
        self.values.binary_search_by(|x| x.total_cmp(&v)).ok()
    }

    /// Whether the column can be compared with thresholds: a number that
    /// does not just follow the order of the rows (a row number splits any
    /// table sorted by a category).
    fn ordered(&self) -> bool {
        !self.category && !self.timestamp && self.distinct > 2 && !self.sorted
    }
}

struct Ctx<'a> {
    table: &'a Table,
    cols: &'a [Column],
    target: usize,
    /// Label of each row (index into the target's values).
    y: &'a [Option<usize>],
    k: usize,
    sample: &'a [usize],
    /// Columns not to use as inputs.
    excluded: &'a [usize],
}

impl Ctx<'_> {
    fn name(&self, c: usize) -> &str {
        &self.table.names[c]
    }

    fn show(&self, c: usize, v: f64) -> String {
        self.table
            .label(c, v)
            .map_or_else(|| format_number(v), str::to_string)
    }

    fn label(&self, class: usize) -> String {
        self.show(self.target, self.cols[self.target].values[class])
    }

    fn n(&self) -> usize {
        self.y.len()
    }

    /// Wrong rows allowed among `checked`.
    fn allowed(&self, checked: usize, rarest: usize) -> usize {
        let by_rows = (MAX_WRONG * checked as f64).floor() as usize;
        let by_class = (MAX_WRONG_OF_CLASS * rarest as f64).floor() as usize;
        // One typo among 100 rows or more is allowed even when a label has
        // fewer than 10 rows (8 A's among 300 grades), so that the rule is
        // found and the row that breaks it shown (#624).
        let by_class = if checked >= MIN_ROWS_TWO {
            by_class.max(1)
        } else {
            by_class
        };
        by_rows.min(by_class)
    }

    /// Keeps `rule` if it holds on enough rows.
    fn accept(&self, rule: Rule) -> Option<Rule> {
        self.accept_from(rule, MIN_ROWS_TWO)
    }

    /// [`Ctx::accept`] with the rows a rule on two columns needs.
    fn accept_from(&self, rule: Rule, min_rows_two: usize) -> Option<Rule> {
        let mut counts = vec![0usize; self.k];
        for (r, y) in self.y.iter().enumerate() {
            if let Some(c) = y {
                if rule_rows_known(self, &rule, r) {
                    counts[*c] += 1;
                }
            }
        }
        let rarest = counts.iter().copied().min().unwrap_or(0);
        // Two conditions can be tuned to the rows: they must hold on all.
        let two = rule.inputs.len() > 1;
        if two && !rule.wrong.is_empty() {
            return None;
        }
        let min_rows = if two { min_rows_two } else { MIN_ROWS };
        (rule.checked >= min_rows
            && rarest >= MIN_CLASS
            && rule.wrong.len() <= self.allowed(rule.checked, rarest))
        .then_some(rule)
    }

    /// The value index of column `c` on row `r`, for columns with few
    /// values.
    fn key(&self, c: usize, r: usize) -> Option<usize> {
        match self.cols[c].keys.get(r) {
            Some(&k) if k != NO_KEY => Some(k as usize),
            _ => None,
        }
    }

    /// The best rule on one column: a map from its values, or thresholds
    /// along it.
    fn one_column(&self) -> Option<Rule> {
        let mut best: Option<Rule> = None;
        for c in 0..self.cols.len() {
            if c == self.target || self.excluded.contains(&c) {
                continue;
            }
            for rule in [
                self.map(c, None),
                self.thresholds(c, None),
                self.remainder(c),
            ]
            .into_iter()
            .flatten()
            {
                if best
                    .as_ref()
                    .is_none_or(|b| rule.wrong.len() < b.wrong.len())
                {
                    best = Some(rule);
                }
            }
        }
        self.accept(best?)
    }

    /// Whether each value of column `c` goes with one label and each label
    /// with one value.
    fn one_to_one(&self, c: usize) -> bool {
        let keys = self.cols[c].values.len();
        if keys != self.k {
            return false;
        }
        let mut pair = vec![None; keys];
        let mut back = vec![None; self.k];
        for r in 0..self.n() {
            if let (Some(x), Some(y)) = (self.key(c, r), self.y[r]) {
                if *pair[x].get_or_insert(y) != y || *back[y].get_or_insert(x) != x {
                    return false;
                }
            }
        }
        true
    }

    /// The labels as a function of the values of column `c`, on the rows
    /// of `rows` (all when `None`).
    fn map(&self, c: usize, rows: Option<&[bool]>) -> Option<Rule> {
        let (input, target) = (&self.cols[c], &self.cols[self.target]);
        let keys = input.values.len();
        if keys < 2 {
            return None;
        }
        // Two text columns are the text relations' business.
        if input.category && target.category && keys >= TEXT_SET_KEYS {
            return None;
        }
        let mut counts = vec![vec![0usize; self.k]; keys];
        let mut checked = 0;
        for r in 0..self.n() {
            if rows.is_some_and(|m| !m[r]) {
                continue;
            }
            if let (Some(x), Some(y)) = (self.key(c, r), self.y[r]) {
                counts[x][y] += 1;
                checked += 1;
            }
        }
        if checked < ROWS_PER_KEY * keys {
            return None;
        }
        let assign: Vec<Option<usize>> = counts
            .iter()
            .map(|row| {
                let total: usize = row.iter().sum();
                (total > 0).then(|| {
                    (0..self.k)
                        .max_by_key(|&j| (row[j], usize::MAX - j))
                        .unwrap()
                })
            })
            .collect();
        let used: Vec<usize> = {
            let mut u: Vec<usize> = assign.iter().flatten().copied().collect();
            u.sort_unstable();
            u.dedup();
            u
        };
        let wanted = match rows {
            None => self.k,
            Some(m) => {
                let mut u: Vec<usize> = (0..self.n())
                    .filter(|&r| m[r])
                    .filter_map(|r| self.y[r])
                    .collect();
                u.sort_unstable();
                u.dedup();
                u.len()
            }
        };
        if used.len() < wanted.max(2) {
            return None;
        }
        let wrong: Vec<usize> = (0..self.n())
            .filter(|&r| rows.is_none_or(|m| m[r]))
            .filter(|&r| match (self.key(c, r), self.y[r]) {
                (Some(x), Some(y)) => assign[x] != Some(y),
                _ => false,
            })
            .collect();
        let name = self.name(c);
        let values_of = |class: usize| -> Vec<String> {
            (0..keys)
                .filter(|&x| assign[x] == Some(class))
                .map(|x| self.show(c, input.values[x]))
                .collect()
        };
        let text = if self.k == 2 && rows.is_none() {
            let (yes, no) = self.positive();
            let (set, other) = (values_of(yes), values_of(no));
            let cond = if set.len() <= other.len() {
                in_set(name, &set)
            } else {
                not_in_set(name, &other)
            };
            format!("{} when {cond}, else {}", self.label(yes), self.label(no))
        } else {
            used.iter()
                .map(|&class| {
                    format!(
                        "{} when {}",
                        self.label(class),
                        in_set(name, &values_of(class))
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        Some(Rule {
            column: self.target,
            text,
            inputs: vec![c],
            matched: checked - wrong.len(),
            checked,
            wrong,
        })
    }

    /// A flag set by the remainder of a whole number (`odd = 1 when n mod
    /// 2 = 1, else 0`; every seventh day, every tenth order).
    fn remainder(&self, c: usize) -> Option<Rule> {
        if self.k != 2 || self.cols[c].category || self.cols[c].timestamp {
            return None;
        }
        let x = &self.table.columns[c];
        let whole = |v: f64| v.fract() == 0.0 && v.abs() < 1e15;
        if (0..self.n()).any(|r| x[r].is_finite() && !whole(x[r])) {
            return None;
        }
        let (yes, no) = self.positive();
        let mut best: Option<Rule> = None;
        for d in [2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 10.0] {
            for v in 0..d as usize {
                let (mut checked, mut wrong) = (0, Vec::new());
                for r in 0..self.n() {
                    let Some(y) = self.y[r] else { continue };
                    if !x[r].is_finite() {
                        continue;
                    }
                    checked += 1;
                    let hit = crate::expr::BinaryOp::Mod.apply(x[r], d) == v as f64;
                    if (y == yes) != hit {
                        wrong.push(r);
                    }
                }
                if best.as_ref().is_none_or(|b| wrong.len() < b.wrong.len()) {
                    best = Some(Rule {
                        column: self.target,
                        text: format!(
                            "{} when {} mod {} = {v}, else {}",
                            self.label(yes),
                            self.name(c),
                            format_number(d),
                            self.label(no)
                        ),
                        inputs: vec![c],
                        matched: checked - wrong.len(),
                        checked,
                        wrong,
                    });
                }
            }
        }
        best
    }

    /// Which label a condition is said for: `1`, `true` or `yes` if there
    /// is one, else the rarer label. Returns (said, other).
    fn positive(&self) -> (usize, usize) {
        let yes = (0..2).find(|&j| {
            let l = self.label(j).to_lowercase();
            matches!(l.as_str(), "1" | "true" | "yes" | "y" | "si" | "sí" | "t")
        });
        let yes = yes.unwrap_or_else(|| {
            let ones = self.y.iter().filter(|y| **y == Some(1)).count();
            let zeros = self.y.iter().filter(|y| **y == Some(0)).count();
            usize::from(ones <= zeros)
        });
        (yes, 1 - yes)
    }

    /// Labels that follow each other along column `c` (or along
    /// `values` when given, named `name`), with the best cut points.
    fn thresholds(&self, c: usize, rows: Option<&[bool]>) -> Option<Rule> {
        if !self.cols[c].ordered() {
            return None;
        }
        let x = &self.table.columns[c];
        let cuts = self.cuts(self.cols[c].order.iter().map(|&r| (x[r], r)), rows)?;
        self.threshold_rule(&cuts, |r| x[r], self.name(c).to_string(), vec![c], rows)
    }

    /// Cut points along `value` that best split the labels, from a sample
    /// of rows: (label of each stretch, cut before each stretch after the
    /// first).
    /// `sorted` gives (value, row) by increasing value.
    fn cuts(
        &self,
        sorted: impl Iterator<Item = (f64, usize)>,
        rows: Option<&[bool]>,
    ) -> Option<Cuts> {
        let pts: Vec<(f64, usize)> = sorted
            .filter(|&(v, r)| v.is_finite() && rows.is_none_or(|m| m[r]))
            .filter_map(|(v, r)| Some((v, self.y[r]?)))
            .collect();
        if pts.len() < MIN_ROWS {
            return None;
        }
        // Groups of equal values, with the count of each label.
        let mut xs: Vec<f64> = Vec::new();
        let mut cnt: Vec<Vec<u32>> = Vec::new();
        for &(v, y) in &pts {
            if xs.last() != Some(&v) {
                xs.push(v);
                cnt.push(vec![0; self.k]);
            }
            cnt.last_mut().unwrap()[y] += 1;
        }
        let labels: Vec<usize> = (0..self.k)
            .filter(|&j| cnt.iter().any(|g| g[j] > 0))
            .collect();
        let k = labels.len();
        let m = xs.len();
        if k < 2 || m < k {
            return None;
        }
        // Order the labels by their median value.
        let mut order: Vec<(f64, usize)> = labels
            .iter()
            .map(|&j| {
                let v: Vec<f64> = pts.iter().filter(|p| p.1 == j).map(|p| p.0).collect();
                (v[v.len() / 2], j)
            })
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let order: Vec<usize> = order.into_iter().map(|o| o.1).collect();
        // prefix[p] = rows in groups 0..p; of_label[j][p] the same for label j.
        let mut prefix = vec![0u32; m + 1];
        let mut of_label = vec![vec![0u32; m + 1]; self.k];
        for g in 0..m {
            prefix[g + 1] = prefix[g] + cnt[g].iter().sum::<u32>();
            for j in 0..self.k {
                of_label[j][g + 1] = of_label[j][g] + cnt[g][j];
            }
        }
        // best[i][p]: fewest rows off when groups 0..p hold the first i+1
        // labels of `order`, each on at least one group.
        let inf = u32::MAX / 2;
        let mut best = vec![vec![inf; m + 1]; k];
        let mut from = vec![vec![0usize; m + 1]; k];
        let first = order[0];
        for p in 1..=m {
            best[0][p] = prefix[p] - of_label[first][p];
        }
        for i in 1..k {
            let j = order[i];
            let mut run = (inf as i64, 0usize);
            for p in i + 1..=m {
                let q = p - 1;
                if best[i - 1][q] < inf {
                    let v = best[i - 1][q] as i64 - prefix[q] as i64 + of_label[j][q] as i64;
                    if v < run.0 {
                        run = (v, q);
                    }
                }
                if run.0 < inf as i64 {
                    best[i][p] = (prefix[p] as i64 - of_label[j][p] as i64 + run.0) as u32;
                    from[i][p] = run.1;
                }
            }
        }
        // Walk back to the cut points.
        let mut bounds = Vec::new();
        let mut p = m;
        for i in (1..k).rev() {
            let q = from[i][p];
            bounds.push(q);
            p = q;
        }
        bounds.reverse();
        let thresholds = bounds
            .iter()
            .map(|&q| nice_between(xs[q - 1], xs[q]))
            .collect();
        Some(Cuts {
            labels: order,
            thresholds,
        })
    }

    /// The rule for `cuts` along `value`, checked on every row.
    fn threshold_rule(
        &self,
        cuts: &Cuts,
        value: impl Fn(usize) -> f64,
        name: String,
        inputs: Vec<usize>,
        rows: Option<&[bool]>,
    ) -> Option<Rule> {
        let stretch = |v: f64| cuts.thresholds.iter().filter(|&&t| v >= t).count();
        let mut checked = 0;
        let mut wrong = Vec::new();
        for r in 0..self.n() {
            if rows.is_some_and(|m| !m[r]) {
                continue;
            }
            let v = value(r);
            let Some(y) = self.y[r] else { continue };
            if !v.is_finite() {
                continue;
            }
            checked += 1;
            if cuts.labels[stretch(v)] != y {
                wrong.push(r);
            }
        }
        let t = |i: usize| format_number(cuts.thresholds[i]);
        let last = cuts.labels.len() - 1;
        let text = if cuts.labels.len() == 2 && rows.is_none() {
            let (yes, no) = self.positive();
            let cond = if cuts.labels[1] == yes {
                format!("{name} >= {}", t(0))
            } else {
                format!("{name} < {}", t(0))
            };
            format!("{} when {cond}, else {}", self.label(yes), self.label(no))
        } else {
            cuts.labels
                .iter()
                .enumerate()
                .map(|(i, &l)| {
                    let cond = if i == 0 {
                        format!("{name} < {}", t(0))
                    } else if i == last {
                        format!("{name} >= {}", t(i - 1))
                    } else {
                        format!("{} <= {name} < {}", t(i - 1), t(i))
                    };
                    format!("{} when {cond}", self.label(l))
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        Some(Rule {
            column: self.target,
            text,
            inputs,
            matched: checked - wrong.len(),
            checked,
            wrong,
        })
    }

    /// A flag set by one column being above another: `late = 1 when
    /// delivered > due`.
    fn difference(&self) -> Option<Rule> {
        let numeric: Vec<usize> = (0..self.cols.len())
            .filter(|&c| c != self.target && !self.excluded.contains(&c))
            .filter(|&c| !self.cols[c].category && self.cols[c].distinct > 2)
            .collect();
        let unit = |c: usize| self.table.unit(c);
        let mut best: Option<Rule> = None;
        for (i, &a) in numeric.iter().enumerate() {
            for &b in &numeric[i + 1..] {
                if unit(a) != unit(b) || self.cols[a].timestamp != self.cols[b].timestamp {
                    continue;
                }
                let (xa, xb) = (&self.table.columns[a], &self.table.columns[b]);
                let d = |r: usize| xa[r] - xb[r];
                // Most pairs show on a few rows that the sign of the
                // difference does not follow the flag.
                if !self.sign_follows(&d) {
                    continue;
                }
                let mut sorted: Vec<(f64, usize)> = self
                    .sample
                    .iter()
                    .map(|&r| (d(r), r))
                    .filter(|p| p.0.is_finite())
                    .collect();
                sorted.sort_by(|p, q| p.0.total_cmp(&q.0));
                let Some(cuts) = self.cuts(sorted.into_iter(), None) else {
                    continue;
                };
                if cuts.labels.len() != 2 {
                    continue;
                }
                // Only `a > b` or `a >= b`: other thresholds on a difference
                // are rarely meant and often chance. A cut at the smallest
                // difference above 0 (1 day late, with whole days) is
                // `a > b` (#607).
                let t = cuts.thresholds[0];
                let rows = self.table.n_rows();
                let strict = t > 0.0 && !(0..rows).any(|r| d(r) > 0.0 && d(r) < t);
                if t != 0.0 && !strict {
                    continue;
                }
                let Some(mut rule) = self.threshold_rule(&cuts, d, String::new(), vec![a, b], None)
                else {
                    continue;
                };
                let (yes, no) = self.positive();
                let (na, nb) = (self.name(a), self.name(b));
                let cond = match (cuts.labels[1] == yes, strict) {
                    (true, false) => format!("{na} >= {nb}"),
                    (false, false) => format!("{nb} > {na}"),
                    (true, true) => format!("{na} > {nb}"),
                    (false, true) => format!("{nb} >= {na}"),
                };
                rule.text = format!("{} when {cond}, else {}", self.label(yes), self.label(no));
                if best
                    .as_ref()
                    .is_none_or(|b| rule.wrong.len() < b.wrong.len())
                {
                    best = Some(rule);
                }
            }
        }
        // `a > b` has nothing to tune, unlike two thresholds: it needs
        // no more rows than a rule on one column (#486).
        self.accept_from(best?, MIN_ROWS)
    }

    /// Whether the sign of `d` goes with the flag on nearly all of a few
    /// sample rows, one way or the other.
    fn sign_follows(&self, d: &impl Fn(usize) -> f64) -> bool {
        let (mut same, mut total) = (0usize, 0usize);
        for &r in self.sample.iter().take(PREFILTER) {
            let (v, Some(y)) = (d(r), self.y[r]) else {
                continue;
            };
            if !v.is_finite() || v == 0.0 {
                continue;
            }
            total += 1;
            same += usize::from((v > 0.0) == (y == 1));
        }
        total > 0 && (same.max(total - same) as f64) >= 0.95 * total as f64
    }

    /// The tightest condition on column `c` that every row of label `yes`
    /// meets, with the rows where it holds. A row with `c` missing never
    /// meets it.
    fn necessary(&self, c: usize, yes: usize) -> Option<Atom> {
        let col = &self.cols[c];
        let x = &self.table.columns[c];
        let rows_yes = (0..self.n()).filter(|&r| self.y[r] == Some(yes));
        if col.ordered() {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for r in rows_yes {
                let v = x[r];
                if !v.is_finite() {
                    return None;
                }
                lo = lo.min(v);
                hi = hi.max(v);
            }
            if lo <= col.min && hi >= col.max {
                return None;
            }
            // Nicer bounds where no row falls between.
            let below = x
                .iter()
                .copied()
                .filter(|&v| v < lo)
                .fold(f64::NEG_INFINITY, f64::max);
            let above = x
                .iter()
                .copied()
                .filter(|&v| v > hi)
                .fold(f64::INFINITY, f64::min);
            let name = self.name(c);
            let (text, test): (String, Box<dyn Fn(f64) -> bool>) = if lo == hi {
                (
                    format!("{name} = {}", format_number(lo)),
                    Box::new(move |v| v == lo),
                )
            } else if lo <= col.min {
                let t = nice_between(hi, above);
                (
                    format!("{name} < {}", format_number(t)),
                    Box::new(move |v| v < t),
                )
            } else if hi >= col.max {
                let t = nice_between(below, lo);
                (
                    format!("{name} >= {}", format_number(t)),
                    Box::new(move |v| v >= t),
                )
            } else {
                // A range closed on both sides fits a few rows by chance.
                return None;
            };
            let holds = x.iter().map(|&v| v.is_finite() && test(v)).collect();
            return Some(Atom {
                column: c,
                text,
                holds,
            });
        }
        let keys = col.values.len();
        if keys < 2 || col.category && self.cols[self.target].category {
            return None;
        }
        let mut seen = vec![false; keys];
        for r in rows_yes {
            seen[self.key(c, r)?] = true;
        }
        if seen.iter().all(|&s| s) {
            return None;
        }
        let set: Vec<String> = (0..keys)
            .filter(|&j| seen[j])
            .map(|j| self.show(c, col.values[j]))
            .collect();
        let other: Vec<String> = (0..keys)
            .filter(|&j| !seen[j])
            .map(|j| self.show(c, col.values[j]))
            .collect();
        let name = self.name(c);
        let text = if set.len() <= other.len() {
            in_set(name, &set)
        } else {
            not_in_set(name, &other)
        };
        let holds = (0..self.n())
            .map(|r| self.key(c, r).is_some_and(|j| seen[j]))
            .collect();
        Some(Atom {
            column: c,
            text,
            holds,
        })
    }

    /// A flag set by two conditions that must both hold: `alone = 1 when
    /// sibsp = 0 and parch = 0`.
    fn both(&self) -> Option<Rule> {
        let (yes, no) = self.positive();
        for said in [yes, no] {
            let other = 1 - said;
            // Each condition holds on every row of `said`; a pair is the
            // rule when no row of the other label meets both. Rows of the
            // other label where each holds, as bits.
            let mut atoms: Vec<(Atom, Vec<u64>, u32)> = (0..self.cols.len())
                .filter(|&c| c != self.target && !self.excluded.contains(&c))
                .filter_map(|c| self.necessary(c, said))
                .map(|atom| {
                    let mut bits = vec![0u64; self.n().div_ceil(64)];
                    for r in 0..self.n() {
                        if atom.holds[r] && self.y[r] == Some(other) {
                            bits[r / 64] |= 1 << (r % 64);
                        }
                    }
                    let count = bits.iter().map(|w| w.count_ones()).sum();
                    (atom, bits, count)
                })
                .collect();
            atoms.sort_by_key(|a| a.2);
            atoms.truncate(MAX_ATOMS);
            for (i, (a, abits, _)) in atoms.iter().enumerate() {
                for (b, bbits, _) in &atoms[i + 1..] {
                    if abits.iter().zip(bbits).any(|(x, y)| x & y != 0) {
                        continue;
                    }
                    let checked = self.y.iter().flatten().count();
                    let rule = Rule {
                        column: self.target,
                        text: format!(
                            "{} when {} and {}, else {}",
                            self.label(said),
                            a.text,
                            b.text,
                            self.label(other)
                        ),
                        inputs: vec![a.column, b.column],
                        matched: checked,
                        checked,
                        wrong: Vec::new(),
                    };
                    return self.accept(rule);
                }
            }
        }
        None
    }

    /// A category with one label set apart by a condition and the others
    /// set by one column.
    fn one_apart(&self) -> Option<Rule> {
        let mut best: Option<Rule> = None;
        for label in 0..self.k {
            for c in 0..self.cols.len() {
                if c == self.target || self.excluded.contains(&c) {
                    continue;
                }
                let Some(atom) = self.necessary(c, label) else {
                    continue;
                };
                let off = (0..self.n())
                    .filter(|&r| self.y[r].is_some_and(|y| y != label) && atom.holds[r])
                    .count();
                if off > 0 {
                    continue;
                }
                let rest: Vec<bool> = (0..self.n()).map(|r| !atom.holds[r]).collect();
                for d in 0..self.cols.len() {
                    if d == self.target || d == c || self.excluded.contains(&d) {
                        continue;
                    }
                    for inner in [self.map(d, Some(&rest)), self.thresholds(d, Some(&rest))]
                        .into_iter()
                        .flatten()
                    {
                        if best
                            .as_ref()
                            .is_some_and(|b| b.wrong.len() <= inner.wrong.len())
                        {
                            continue;
                        }
                        let apart = (0..self.n())
                            .filter(|&r| atom.holds[r] && self.y[r].is_some())
                            .count();
                        best = Some(Rule {
                            column: self.target,
                            text: format!(
                                "{} when {}; otherwise {}",
                                self.label(label),
                                atom.text,
                                inner.text
                            ),
                            inputs: vec![c, d],
                            matched: inner.matched + apart,
                            checked: inner.checked + apart,
                            wrong: inner.wrong,
                        });
                    }
                }
            }
        }
        self.accept(best?)
    }
}

/// Whether each label comes in at least [`MIN_CLASS`] separate runs of
/// rows (a label with fewer rows, in as many runs as it has rows). In a log or a table sorted by the label, rows that follow each
/// other are alike in every column, so a label in a few long runs is told
/// apart by many columns by chance (a state that switched once, while the
/// train was past some point).
fn in_many_runs(y: &[Option<usize>], k: usize, counts: &[usize]) -> bool {
    let mut runs = vec![0usize; k];
    let mut last = None;
    for &v in y.iter().flatten() {
        if last != Some(v) {
            runs[v] += 1;
            last = Some(v);
        }
    }
    runs.iter()
        .zip(counts)
        .all(|(&r, &n)| r >= MIN_CLASS.min(n))
}

/// Whether column `c` (with few values) is set by column `t` but does not
/// set it: each value of `t` goes with one value of `c` on nearly every
/// row, and `c` has fewer values.
fn set_by(table: &Table, cols: &[Column], t: usize, c: usize) -> bool {
    let (kt, kc) = (cols[t].values.len(), cols[c].values.len());
    if kc < 2 || kc >= kt {
        return false;
    }
    let mut counts = vec![vec![0usize; kc]; kt];
    let mut total = 0;
    for (&a, &b) in table.columns[t].iter().zip(&table.columns[c]) {
        if let (Some(i), Some(j)) = (cols[t].key(a), cols[c].key(b)) {
            counts[i][j] += 1;
            total += 1;
        }
    }
    let usual: usize = counts
        .iter()
        .map(|r| r.iter().copied().max().unwrap_or(0))
        .sum();
    total > 0 && usual as f64 >= (1.0 - MAX_WRONG) * total as f64
}

/// Whether the text of category `c` holds the label of `t` on nearly every
/// row: `L3|1` and line `L3`.
fn holds_label(table: &Table, t: usize, c: usize) -> bool {
    if !table.is_category(c) {
        return false;
    }
    let (mut total, mut holds) = (0usize, 0usize);
    for (&a, &b) in table.columns[t].iter().zip(&table.columns[c]) {
        let (Some(code), true) = (table.label(c, b), a.is_finite()) else {
            continue;
        };
        let label = table
            .label(t, a)
            .map_or_else(|| format_number(a), str::to_string);
        total += 1;
        holds += usize::from(code.contains(&label));
    }
    total > 0 && holds as f64 >= (1.0 - MAX_WRONG) * total as f64
}

/// Whether every input `rule` reads is known on row `r` (for counting the
/// rows of each label).
fn rule_rows_known(ctx: &Ctx<'_>, rule: &Rule, r: usize) -> bool {
    rule.inputs.len() > 1
        || rule
            .inputs
            .iter()
            .all(|&c| ctx.table.columns[c][r].is_finite())
}

/// Cut points along a column.
struct Cuts {
    /// Label of each stretch, from the lowest values up.
    labels: Vec<usize>,
    /// Where each stretch after the first starts.
    thresholds: Vec<f64>,
}

/// A condition on one column and the rows where it holds.
struct Atom {
    column: usize,
    text: String,
    holds: Vec<bool>,
}

fn in_set(name: &str, values: &[String]) -> String {
    match values {
        [one] => format!("{name} = {one}"),
        _ => format!("{name} in {{{}}}", values.join(", ")),
    }
}

fn not_in_set(name: &str, values: &[String]) -> String {
    match values {
        [one] => format!("{name} != {one}"),
        _ => format!("{name} not in {{{}}}", values.join(", ")),
    }
}

/// The roundest number `t` with `a < t <= b`.
fn nice_between(a: f64, b: f64) -> f64 {
    if !a.is_finite() {
        return b;
    }
    if !b.is_finite() || b <= a {
        return b;
    }
    if a < 0.0 && b >= 0.0 {
        return 0.0;
    }
    let mut exp = b.abs().max(a.abs()).log10().ceil() as i32 + 1;
    while exp > -12 {
        for step in [1.0, 0.5] {
            let s = step * 10f64.powi(exp);
            let t = ((a / s).floor() + 1.0) * s;
            // Round away the binary noise of `0.1 * 3`.
            let t = if exp < 0 {
                let d = 10f64.powi(-exp + 1);
                (t * d).round() / d
            } else {
                t
            };
            if t > a && t <= b {
                return t;
            }
        }
        exp -= 1;
    }
    b
}

/// About `size` rows spread over `n`.
fn spread(n: usize, size: usize) -> Vec<usize> {
    let step = n.div_ceil(size.max(1)).max(1);
    (0..n).step_by(step).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(names: &[&str], columns: Vec<Vec<f64>>, labels: Vec<Option<Vec<&str>>>) -> Table {
        let n = names.len();
        Table {
            names: names.iter().map(|s| s.to_string()).collect(),
            columns,
            decimals: vec![None; n],
            units: Vec::new(),
            timestamps: Vec::new(),
            labels: labels
                .into_iter()
                .map(|l| l.map(|v| v.into_iter().map(String::from).collect()))
                .collect(),
        }
    }

    /// A small deterministic generator.
    fn lcg(seed: &mut u64) -> f64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    }

    fn texts(t: &Table) -> Vec<String> {
        find_rules(t, &[])
            .iter()
            .map(|r| format!("{} = {}", t.names[r.column], r.text))
            .collect()
    }

    #[test]
    fn a_flag_set_by_comparing_two_columns_on_a_few_rows() {
        // reorder = 1 when demand > stock, on 60 rows (#486).
        let mut seed = 4u64;
        let (mut demand, mut stock) = (vec![], vec![]);
        for _ in 0..60 {
            demand.push((1.0 + 200.0 * lcg(&mut seed)).round() + 0.5);
            stock.push((500.0 * lcg(&mut seed)).round());
        }
        let reorder: Vec<f64> = demand
            .iter()
            .zip(&stock)
            .map(|(d, s)| f64::from(u8::from(d > s)))
            .collect();
        let t = table(
            &["demand", "stock", "reorder"],
            vec![demand, stock, reorder],
            vec![None, None, None],
        );
        assert!(
            texts(&t).contains(&"reorder = 1 when demand >= stock, else 0".to_string()),
            "{:?}",
            texts(&t)
        );
    }

    #[test]
    fn a_yes_no_label_set_by_comparing_whole_numbers() {
        // late = yes when delivered > due, with whole days: the cut falls
        // at 1 day late, not at 0 (#607).
        let mut seed = 9u64;
        let (mut due, mut done) = (vec![], vec![]);
        for _ in 0..200 {
            let d = (1.0 + 29.0 * lcg(&mut seed)).round();
            due.push(d);
            done.push(d + (10.0 * lcg(&mut seed)).round() - 5.0);
        }
        let late: Vec<f64> = due
            .iter()
            .zip(&done)
            .map(|(d, e)| f64::from(u8::from(e > d)))
            .collect();
        let t = table(
            &["due", "delivered", "late"],
            vec![due, done, late],
            vec![None, None, Some(vec!["no", "yes"])],
        );
        assert!(
            texts(&t).contains(&"late = yes when delivered > due, else no".to_string()),
            "{:?}",
            texts(&t)
        );
    }

    #[test]
    fn grades_with_a_few_top_marks() {
        // 150 students, 4 of them with an A (#611).
        let mut seed = 17u64;
        let total: Vec<f64> = (0..150)
            .map(|i| {
                if i % 37 == 5 {
                    91.0 + (i % 7) as f64
                } else {
                    (40.0 + 49.0 * lcg(&mut seed)).round()
                }
            })
            .collect();
        let grade: Vec<f64> = total
            .iter()
            .map(|&t| {
                if t >= 90.0 {
                    0.0
                } else if t >= 75.0 {
                    1.0
                } else if t >= 60.0 {
                    2.0
                } else {
                    3.0
                }
            })
            .collect();
        let t = table(
            &["total", "grade"],
            vec![total, grade],
            vec![None, Some(vec!["A", "B", "C", "F"])],
        );
        assert!(
            texts(&t).contains(
                &"grade = F when total < 60; C when 60 <= total < 75; B when 75 <= total < 90; A when total >= 90"
                    .to_string()
            ),
            "{:?}",
            texts(&t)
        );
        // One grade typed wrong, with 6 A's: the rule is still found, with
        // its row (#624).
        let mut seed = 23u64;
        let total: Vec<f64> = (0..150)
            .map(|i| {
                if i % 25 == 5 {
                    91.0 + (i % 7) as f64
                } else {
                    (40.0 + 49.0 * lcg(&mut seed)).round()
                }
            })
            .collect();
        let mut grade: Vec<f64> = total
            .iter()
            .map(|&t| {
                if t >= 90.0 {
                    0.0
                } else if t >= 60.0 {
                    1.0
                } else {
                    2.0
                }
            })
            .collect();
        grade[10] = if grade[10] == 1.0 { 2.0 } else { 1.0 };
        let one_wrong = table(
            &["total", "grade"],
            vec![total, grade],
            vec![None, Some(vec!["A", "B", "F"])],
        );
        let rules = find_rules(&one_wrong, &[]);
        assert_eq!(rules.len(), 1, "{rules:?}");
        assert_eq!(rules[0].wrong, [10]);
        // Labels that are no cuts of the total, with a rare one, say nothing.
        let mut seed = 3u64;
        let noise: Vec<f64> = (0..150)
            .map(|i| {
                if i % 50 == 7 {
                    0.0
                } else {
                    1.0 + (3.0 * lcg(&mut seed)).floor()
                }
            })
            .collect();
        let t = table(
            &["total", "grade"],
            vec![t.columns[0].clone(), noise],
            vec![None, Some(vec!["A", "B", "C", "F"])],
        );
        assert!(texts(&t).is_empty(), "{:?}", texts(&t));
    }

    #[test]
    fn a_yes_no_label_set_by_two_conditions() {
        // vip = yes when spend >= 1000 and visits >= 10 (#628).
        let mut seed = 31u64;
        let (mut spend, mut visits) = (vec![], vec![]);
        for _ in 0..300 {
            spend.push((3000.0 * lcg(&mut seed)).round());
            visits.push((30.0 * lcg(&mut seed)).round());
        }
        let vip: Vec<f64> = spend
            .iter()
            .zip(&visits)
            .map(|(&s, &v)| f64::from(u8::from(s >= 1000.0 && v >= 10.0)))
            .collect();
        let t = table(
            &["spend", "visits", "vip"],
            vec![spend, visits, vip],
            vec![None, None, Some(vec!["no", "yes"])],
        );
        let found = texts(&t);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("vip = yes when "), "{found:?}");
        assert!(
            found[0].contains("spend >= 1000") && found[0].contains("visits >= 10"),
            "{found:?}"
        );
        assert!(found[0].ends_with(", else no"), "{found:?}");
    }

    #[test]
    fn a_flag_set_by_a_remainder() {
        let n: Vec<f64> = (0..60).map(|i| ((i * 37 + 11) % 1000) as f64).collect();
        let odd: Vec<f64> = n.iter().map(|v| v % 2.0).collect();
        let t = table(&["n", "odd"], vec![n, odd], vec![None, None]);
        let rules = find_rules(&t, &[]);
        let r = rules.iter().find(|r| r.column == 1).expect("odd");
        assert_eq!(r.text, "1 when n mod 2 = 1, else 0");
    }

    #[test]
    fn finds_flags_and_categories_set_by_conditions() {
        let mut s = 7;
        let n = 400;
        let (mut age, mut sex, mut who, mut adult, mut sib, mut par, mut alone) =
            (vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
        for _ in 0..n {
            let a = (lcg(&mut s) * 70.0).floor() + 1.0;
            let m = f64::from(lcg(&mut s) < 0.5);
            let w = if a < 16.0 {
                2.0
            } else if m == 1.0 {
                0.0
            } else {
                1.0
            };
            let b = (lcg(&mut s) * 3.0).floor();
            let p = (lcg(&mut s) * 2.5).floor();
            age.push(a);
            sex.push(m);
            who.push(w);
            adult.push(f64::from(w == 0.0));
            sib.push(b);
            par.push(p);
            alone.push(f64::from(b == 0.0 && p == 0.0));
        }
        let t = table(
            &["age", "sex", "who", "adult_male", "sibsp", "parch", "alone"],
            vec![age, sex, who, adult, sib, par, alone],
            vec![
                None,
                Some(vec!["female", "male"]),
                Some(vec!["man", "woman", "child"]),
                None,
                None,
                None,
                None,
            ],
        );
        let found = texts(&t);
        assert!(
            found.contains(&"adult_male = 1 when who = man, else 0".to_string()),
            "{found:?}"
        );
        assert!(
            found.contains(&"alone = 1 when sibsp = 0 and parch = 0, else 0".to_string()),
            "{found:?}"
        );
        assert!(
            found.contains(
                &"who = child when age < 16; otherwise man when sex = male; woman when sex = female"
                    .to_string()
            ),
            "{found:?}"
        );
    }

    #[test]
    fn no_rule_links_a_number_to_the_text_it_was_read_from() {
        // note holds ok, "urgent, call" or nothing; note#count is the
        // length of that list, so it always follows note.
        let mut s = 5;
        let n = 200;
        let (mut note, mut count, mut other) = (vec![], vec![], vec![]);
        for _ in 0..n {
            let label = (lcg(&mut s) * 2.0).floor();
            note.push(label);
            count.push(label + 1.0);
            other.push((lcg(&mut s) * 10.0).floor());
        }
        let t = table(
            &["note", "note#count", "qty"],
            vec![note, count, other],
            vec![Some(vec!["ok", "urgent, call"]), None, None],
        );
        let found = texts(&t);
        assert!(found.iter().all(|r| !r.contains("note")), "{found:?}");
    }

    #[test]
    fn finds_bands_and_comparisons() {
        let mut s = 3;
        let n = 500;
        let (mut income, mut band, mut due, mut done, mut late) =
            (vec![], vec![], vec![], vec![], vec![]);
        for _ in 0..n {
            let i = (lcg(&mut s) * 90000.0).round() + 1000.0;
            income.push(i);
            band.push(if i < 20000.0 {
                1.0
            } else if i < 50000.0 {
                2.0
            } else {
                0.0
            });
            let d = (lcg(&mut s) * 100.0).round();
            let e = d + (lcg(&mut s) * 20.0).round() - 12.0;
            due.push(d);
            done.push(e);
            late.push(f64::from(e > d));
        }
        let t = table(
            &["income", "band", "due", "delivered", "late"],
            vec![income, band, due, done, late],
            vec![None, Some(vec!["high", "low", "mid"]), None, None, None],
        );
        let found = texts(&t);
        assert!(
            found.contains(
                &"band = low when income < 20000; mid when 20000 <= income < 50000; high when income >= 50000"
                    .to_string()
            ),
            "{found:?}"
        );
        assert!(
            found.contains(&"late = 1 when delivered > due, else 0".to_string()),
            "{found:?}"
        );
    }

    #[test]
    fn unrelated_columns_give_no_rule() {
        let mut s = 11;
        let n = 300;
        let cols: Vec<Vec<f64>> = (0..5)
            .map(|j| {
                (0..n)
                    .map(|_| {
                        if j < 2 {
                            f64::from(lcg(&mut s) < 0.4)
                        } else {
                            (lcg(&mut s) * 50.0).round()
                        }
                    })
                    .collect()
            })
            .collect();
        let t = table(&["a", "b", "c", "d", "e"], cols, vec![None; 5]);
        assert!(texts(&t).is_empty(), "{:?}", texts(&t));
    }

    #[test]
    fn a_rate_in_bands_of_weight() {
        // shipping = 4.5 up to 1 kg, 7.9 up to 5, 12.5 up to 10, else 19.9
        // (#537).
        let mut seed = 5u64;
        let (mut weight, mut rate) = (Vec::new(), Vec::new());
        for i in 0..80 {
            let (lo, hi) = [(0.1, 1.0), (1.0, 5.0), (5.0, 10.0), (10.0, 30.0)][i % 4];
            let w = ((lo + (hi - lo) * lcg(&mut seed)) * 10.0f64).round() / 10.0;
            weight.push(w);
            rate.push(if w <= 1.0 {
                4.5
            } else if w <= 5.0 {
                7.9
            } else if w <= 10.0 {
                12.5
            } else {
                19.9
            });
        }
        let t = table(
            &["weight", "shipping"],
            vec![weight, rate],
            vec![None, None],
        );
        let rules = find_rules(&t, &[]);
        let rule = rules.iter().find(|r| r.column == 1).expect("a rule");
        assert!(rule.text.starts_with("4.5 when weight < "), "{}", rule.text);
        assert!(rule.wrong.is_empty());
        // Nor the other way around: a weight of 60 values has no rule.
        assert!(!rules.iter().any(|r| r.column == 0));
    }

    #[test]
    fn round_thresholds() {
        assert_eq!(nice_between(15.0, 16.0), 16.0);
        assert_eq!(nice_between(19873.0, 20012.0), 20000.0);
        assert_eq!(nice_between(0.27, 0.34), 0.3);
        assert_eq!(nice_between(-2.0, 3.0), 0.0);
        assert_eq!(nice_between(2.0, 2.5), 2.5);
    }
}
