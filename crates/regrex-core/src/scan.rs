//! Dataset scanning: find which columns are computed from other columns.
//!
//! For every numeric column, the scanner searches for a formula over the
//! other columns that reproduces it. Real exports often contain a few rows
//! that do not follow the rule (manual edits, special cases, typos), so the
//! scan is robust: it searches on several subsets of rows, keeps the formula
//! that matches the most rows, and reports the rows that break it.

use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::progress::{Explanation, NearMiss, Rejection, ScanEvent};
use crate::search::{search, SearchConfig};
use crate::units::Unit;

/// A table of numeric columns. Missing or non-numeric cells are `NaN`.
#[derive(Debug, Clone, Default)]
pub struct Table {
    /// Column names, used in formulas.
    pub names: Vec<String>,
    /// Column values; all columns have the same length.
    pub columns: Vec<Vec<f64>>,
    /// Number of decimals each column is written with, when known (for
    /// example from a CSV file). Used to tolerate rounding.
    pub decimals: Vec<Option<u32>>,
    /// Unit of each column, when known (for example from a header like
    /// `speed (m/s)`). May be empty or shorter than `columns`.
    pub units: Vec<Option<Unit>>,
    /// Whether each column holds dates or times of day, which are positions
    /// on a scale with an arbitrary zero (26 million minutes since 1970).
    /// Such a column only tolerates its own rounding, never a relative
    /// error, which would let `dropoff = pickup + fare` match within half an
    /// hour. May be empty or shorter than `columns`.
    pub timestamps: Vec<bool>,
    /// For columns read from text, the label of each value: the column
    /// holds `0, 1, 2…` (`NaN` when missing) and `labels[i][v]` is the text
    /// of value `v`. Such a column is a category: it can tell rows apart
    /// (which formula applies, which group a row is in) but is never the
    /// target or an input of a formula, since its numbers are arbitrary.
    /// May be empty or shorter than `columns`.
    pub labels: Vec<Option<Vec<String>>>,
}

impl Table {
    /// Number of rows.
    pub fn n_rows(&self) -> usize {
        self.columns.first().map_or(0, Vec::len)
    }

    /// Unit of column `i`, if known.
    pub fn unit(&self, i: usize) -> Option<Unit> {
        self.units.get(i).copied().flatten()
    }

    /// Whether column `i` holds dates or times (see [`Table::timestamps`]).
    pub fn is_timestamp(&self, i: usize) -> bool {
        self.timestamps.get(i).copied().unwrap_or(false)
    }

    /// Fills in [`Table::decimals`] for columns where it is unknown, from
    /// their values: the fewest decimals (up to 10) that write every value
    /// exactly, as for a column read from a CSV file. Columns that need more
    /// (results of a computation, like `0.1 * pi`) stay unknown.
    pub fn infer_decimals(&mut self) {
        self.decimals.resize(self.columns.len(), None);
        for (d, column) in self.decimals.iter_mut().zip(&self.columns) {
            if d.is_none() {
                *d = infer_decimals(column);
            }
        }
    }

    /// Whether column `i` holds categories read from text (see
    /// [`Table::labels`]).
    pub fn is_category(&self, i: usize) -> bool {
        self.labels.get(i).is_some_and(Option::is_some)
    }

    /// The text of value `v` of column `i`, for categories.
    pub fn label(&self, i: usize, v: f64) -> Option<&str> {
        let labels = self.labels.get(i)?.as_ref()?;
        (v >= 0.0 && v.fract() == 0.0)
            .then(|| labels.get(v as usize))
            .flatten()
            .map(String::as_str)
    }

    /// Removes column `i`.
    pub fn remove_column(&mut self, i: usize) {
        self.names.remove(i);
        self.columns.remove(i);
        if i < self.decimals.len() {
            self.decimals.remove(i);
        }
        if i < self.units.len() {
            self.units.remove(i);
        }
        if i < self.timestamps.len() {
            self.timestamps.remove(i);
        }
        if i < self.labels.len() {
            self.labels.remove(i);
        }
    }
}

/// The fewest decimals (up to 10) that write every finite value of
/// `values` exactly, or `None` when there are no such values or they need
/// more (or are too large for the decimals to be told apart).
pub fn infer_decimals(values: &[f64]) -> Option<u32> {
    let present: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if present.is_empty() {
        return None;
    }
    (0..=10u32).find(|&d| {
        let scale = 10f64.powi(d as i32);
        present.iter().all(|&v| {
            let scaled = v * scale;
            // Beyond 2^50 every float is a whole number: no evidence.
            scaled.abs() < 1e15 && (scaled - scaled.round()).abs() <= 1e-6
        })
    })
}

/// Settings for [`scan`] and [`explain_column`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ScanConfig {
    /// Settings for each search. Scanning uses smaller formulas than a
    /// single search by default, because it runs one search per column.
    pub search: SearchConfig,
    /// A column is reported as derived when its formula matches at least
    /// this fraction of rows.
    pub min_match: f64,
    /// Relative tolerance for a row to match when the column's decimals are
    /// unknown.
    pub rel_tolerance: f64,
    /// About this many other columns are considered as inputs: the ones
    /// that predict the column best, and sometimes one more (see
    /// [`inputs_tried`]).
    pub max_inputs: usize,
    /// Rows per subset when searching robustly.
    pub subset_rows: usize,
    /// When no formula fits every row, the search is also run on this many
    /// small random samples of rows, which are likely to miss a few wrong
    /// rows that spoil the larger subsets. 0 turns it off (faster).
    pub small_samples: usize,
    /// Integer operators tried for columns of whole numbers, as in
    /// `a + b * ((x + c) div d)`. Empty turns them off.
    pub integer_ops: Vec<BinaryOp>,
    /// At most this many formulas per column, the main one included: rows
    /// that break it may follow a second formula (another tax rate), a
    /// third, and so on. 1 keeps only the main formula.
    pub max_formulas: usize,
    /// How far the scan looks (see [`Depth`]). Set by
    /// [`ScanConfig::with_depth`] together with the settings it implies.
    pub depth: Depth,
}

/// How far a scan looks, from a quick look to a thorough one. Each depth
/// is a set of the other settings ([`ScanConfig::with_depth`]); the
/// settings can still be changed one by one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Depth {
    /// Seconds rather than minutes: formulas of up to 4 nodes, one formula
    /// per column, and none of the long searches that run when nothing
    /// simple fits (sums and quotients of many terms, splitting a formula
    /// in two, formulas per category, robust searches on small samples).
    /// For a first look, and for AI agents that need an answer fast.
    Fast,
    /// The default: formulas of up to 5 nodes, two formulas per column and
    /// every search.
    #[default]
    Normal,
    /// Every search of the normal depth, then, for the columns it leaves
    /// unexplained or explains with many exceptions, a second search with
    /// formulas one node longer, two fitted constants inside a formula, one
    /// more input and three formulas per column. Several times slower on
    /// tables where many columns have no formula.
    Deep,
}

impl Depth {
    /// Every depth, from the quickest.
    pub const ALL: [Depth; 3] = [Depth::Fast, Depth::Normal, Depth::Deep];

    /// `fast`, `normal` or `deep`.
    pub fn as_str(self) -> &'static str {
        match self {
            Depth::Fast => "fast",
            Depth::Normal => "normal",
            Depth::Deep => "deep",
        }
    }
}

impl std::str::FromStr for Depth {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Depth::ALL
            .into_iter()
            .find(|d| d.as_str().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| format!("depth must be fast, normal or deep, got {s:?}"))
    }
}

impl std::fmt::Display for Depth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ScanConfig {
    /// The settings of a scan of the given depth.
    pub fn with_depth(depth: Depth) -> Self {
        let mut c = ScanConfig {
            depth,
            ..ScanConfig::default()
        };
        if depth == Depth::Fast {
            c = c.fast_look();
        }
        c
    }

    /// These settings, limited as in [`Depth::Fast`].
    pub(crate) fn fast_look(&self) -> ScanConfig {
        let mut c = self.clone();
        c.depth = Depth::Fast;
        c.search.max_size = c.search.max_size.min(4);
        c.search.decompose = false;
        c.small_samples = 0;
        c
    }

    /// The settings of the second search of [`Depth::Deep`], for a column
    /// the first one did not explain well.
    pub(crate) fn deeper(&self) -> Option<ScanConfig> {
        (self.depth == Depth::Deep).then(|| {
            let mut c = self.clone();
            c.depth = Depth::Normal;
            c.search.max_size = (c.search.max_size + 1).min(9);
            c.search.max_params = c.search.max_params.max(2);
            c.max_inputs += 1;
            c.max_formulas = c.max_formulas.max(3);
            c
        })
    }

    /// Whether the long searches that run when nothing simple fits are
    /// left out ([`Depth::Fast`]).
    pub(crate) fn quick_look(&self) -> bool {
        self.depth == Depth::Fast
    }

    /// Whether the values are taken to be measured with noise: a relative
    /// tolerance of [`NOISY_TOLERANCE`] or more was asked for
    /// (`--tolerance 0.02`). Then a formula that holds on most rows is not
    /// the end of the search: the long searches still run, and keep what
    /// holds on clearly more rows.
    pub(crate) fn noisy(&self) -> bool {
        self.rel_tolerance >= NOISY_TOLERANCE
    }
}

/// Relative tolerance from which [`ScanConfig::noisy`] holds.
const NOISY_TOLERANCE: f64 = 1e-3;

/// Share of the rows a later, longer formula must hold on beyond the one
/// found so far to replace it, on noisy values: a few rows more is only
/// noise. A formula no longer than it replaces it with any row more.
const NOISY_MARGIN: f64 = 0.01;

/// Share of its rows a formula may lose when an input that barely varies
/// is left out of it (see `explain_column`).
const STAND_IN_LOSS: f64 = 0.02;

/// Inputs that barely vary left out in turn at most.
const STAND_IN_ROUNDS: usize = 3;

/// Share of the rows the formula found so far misses that a later, longer
/// one must also hold on, on noisy values. With `mob * T * kb` missing 50
/// rows, a longer fit of it that holds on 11 of them is only noise.
const NOISY_LEFT: f64 = 1.0 / 3.0;

impl Default for ScanConfig {
    fn default() -> Self {
        ScanConfig {
            search: SearchConfig {
                max_size: 5,
                max_params: 1,
                ..SearchConfig::default()
            },
            min_match: 0.9,
            rel_tolerance: 1e-6,
            max_inputs: 5,
            subset_rows: 40,
            small_samples: 4,
            integer_ops: BinaryOp::INTEGER.to_vec(),
            max_formulas: 2,
            depth: Depth::Normal,
        }
    }
}

/// A column explained by a formula over other columns.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DerivedColumn {
    /// Index of the derived column.
    pub target: usize,
    /// The formula; `Expr::Var(i)` refers to column `i` of the table.
    pub formula: Expr,
    /// The formula written with column names.
    pub formula_text: String,
    /// Columns used by the formula, in increasing order.
    pub inputs: Vec<usize>,
    /// Weighted complexity of the formula.
    pub complexity: usize,
    /// Rows where the formula reproduces the value.
    pub matched: usize,
    /// Rows that could be checked (no missing values).
    pub checked: usize,
    /// Rows that do not follow the formula, in increasing order.
    pub exceptions: Vec<usize>,
    /// A second formula followed by many of the exceptions, when the column
    /// mixes two kinds of rows (two tax rates, two price lists).
    pub other: Option<OtherFormula>,
    /// Further formulas, after `other`, for the rows that follow neither
    /// (a third tax rate), up to [`ScanConfig::max_formulas`] in all.
    pub more: Vec<OtherFormula>,
    /// Whether the column is a copy of another one (see [`find_copies`]):
    /// the formula is that column, maybe shifted or scaled, as in `id`,
    /// `serial + 1` or `1000 * km`.
    pub copy: bool,
    /// A formula per value of a regime column, when the column has one (see
    /// [`crate::regime`]). `formula` is then the formula of the largest
    /// piece with fixed constants, and `formula_text` sums up every piece.
    pub regime: Option<crate::regime::RegimeFormula>,
    /// Whether the formula links each row to the previous one in the order
    /// of the table, as in a running total or a
    /// chainage measured along coordinates. `formula` is then no formula of
    /// one row, and `formula_text` says what holds.
    pub steps: bool,
    /// For an approximate relation, the largest error on the rows it
    /// matched (a gradient given with 4 decimals next to heights computed
    /// with 15); `None` when it holds exactly, up to rounding.
    pub within: Option<f64>,
    /// How the column is written when it is not plain rounding of the
    /// formula (truncated, rounded up, in steps): see [`crate::rounding`].
    /// `formula_text` then ends with it, and only rows that break it are
    /// exceptions.
    pub rounding: Option<crate::rounding::Rounding>,
    /// Inputs of the formula whose values barely vary (a latitude, a year):
    /// they may stand in for a constant, soaking up an error instead of
    /// meaning anything. The confidence says so.
    pub near_constant: Vec<String>,
}

impl DerivedColumn {
    /// A column given by `formula` on `matched` of `checked` rows, with
    /// nothing else known: no exceptions, no other formula, no regime. The
    /// inputs and complexity are read from the formula, which is written
    /// with `names`. For formulas read back from a saved report, and for
    /// tests; scans build their own.
    pub fn new(
        target: usize,
        formula: Expr,
        names: &[String],
        matched: usize,
        checked: usize,
    ) -> Self {
        let mut inputs = formula.vars();
        inputs.sort_unstable();
        inputs.dedup();
        DerivedColumn {
            target,
            formula_text: formula.display_with(names).to_string(),
            complexity: formula.complexity(),
            formula,
            inputs,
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
}

impl DerivedColumn {
    /// `other`, then each of `more`.
    pub fn other_formulas(&self) -> impl Iterator<Item = &OtherFormula> {
        self.other.iter().chain(&self.more)
    }

    /// Whether row `r` follows one of the other formulas, so it is no
    /// mistake.
    pub fn in_other_formula(&self, r: usize) -> bool {
        self.other_formulas()
            .any(|o| o.rows.binary_search(&r).is_ok())
    }
}

/// A second formula for some rows of a derived column.
#[derive(Debug, Clone)]
pub struct OtherFormula {
    /// The formula; `Expr::Var(i)` refers to column `i` of the table.
    pub formula: Expr,
    /// The formula written with column names.
    pub formula_text: String,
    /// Rows that follow it (all of them exceptions of the main formula).
    pub rows: Vec<usize>,
    /// A rule on another column that tells these rows apart, if one exists.
    pub split: Option<Split>,
}

/// A rule on one column that separates the rows of the second formula from
/// those of the main one, such as `year >= 2024` or `region = 3`.
#[derive(Debug, Clone, PartialEq)]
pub struct Split {
    /// The column the rule is about.
    pub column: usize,
    /// The condition the rows of the second formula meet.
    pub condition: Condition,
    /// Fraction of the rows of both formulas the rule classifies correctly.
    pub accuracy: f64,
    /// For a column of categories, the text of the values in
    /// [`Condition::OneOf`].
    pub labels: Vec<String>,
}

/// A condition on the values of one column.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// The value is at most this.
    AtMost(f64),
    /// The value is at least this.
    AtLeast(f64),
    /// The value is one of these (for columns with few different values).
    OneOf(Vec<f64>),
}

impl Split {
    /// The rule written with column names, such as `year >= 2024`.
    pub fn text(&self, names: &[String]) -> String {
        let name = &names[self.column];
        match &self.condition {
            Condition::AtMost(v) => format!("{name} <= {}", crate::expr::format_number(*v)),
            Condition::AtLeast(v) => format!("{name} >= {}", crate::expr::format_number(*v)),
            Condition::OneOf(_) if !self.labels.is_empty() && self.labels.len() == 1 => {
                format!("{name} = {}", self.labels[0])
            }
            Condition::OneOf(_) if !self.labels.is_empty() => {
                format!("{name} in {{{}}}", self.labels.join(", "))
            }
            Condition::OneOf(values) if values.len() == 1 => {
                format!("{name} = {}", crate::expr::format_number(values[0]))
            }
            Condition::OneOf(values) => {
                let list: Vec<String> = values
                    .iter()
                    .map(|v| crate::expr::format_number(*v))
                    .collect();
                format!("{name} in {{{}}}", list.join(", "))
            }
        }
    }
}

impl DerivedColumn {
    /// Fraction of checked rows that follow the formula.
    pub fn match_ratio(&self) -> f64 {
        if self.checked == 0 {
            0.0
        } else {
            self.matched as f64 / self.checked as f64
        }
    }
}

/// Scans every column and returns those that can be computed from others.
///
/// Columns are scanned in parallel when the `parallel` feature is enabled;
/// the result is ordered by column index.
pub fn scan(table: &Table, config: &ScanConfig) -> Vec<DerivedColumn> {
    scan_until(table, config).0
}

/// [`scan`], with the columns left out because the scan was stopped
/// ([`ScanConfig::stop`]).
pub(crate) fn scan_until(table: &Table, config: &ScanConfig) -> (Vec<DerivedColumn>, Vec<usize>) {
    // Copies of other columns are found first, cheaply: they need no search
    // and are left out as inputs, so they do not take the place of others.
    let copies = find_copies(table, config);
    let profile = crate::profile::profile(table);
    let stop = &config.search.stop;
    // Each column's formula, and whether its search was stopped.
    let explain = |t: usize| {
        if stop.is_stopped() {
            return (None, true);
        }
        let found = explain_column_in(table, t, config, &copies, &profile);
        (found, stop.is_stopped())
    };
    #[cfg(feature = "parallel")]
    let all: Vec<(Option<DerivedColumn>, bool)> = {
        use rayon::prelude::*;
        (0..table.columns.len())
            .into_par_iter()
            .map(explain)
            .collect()
    };
    #[cfg(not(feature = "parallel"))]
    let all: Vec<(Option<DerivedColumn>, bool)> = (0..table.columns.len()).map(explain).collect();
    let mut found = Vec::new();
    let mut stopped = Vec::new();
    for (t, (d, s)) in all.into_iter().enumerate() {
        found.extend(d);
        if s {
            stopped.push(t);
        }
    }
    drop_rounded_restatements(table, &mut found);
    drop_read_back_from_shares(table, &mut found);
    break_cycles(table, config, &copies, &profile, &mut found, &|t, skip| {
        explain_column_in(table, t, config, skip, &profile)
    });
    solve_for_the_result(table, config, &profile, &mut found);
    (found, stopped)
}

/// Like [`explain_column`], with the copies found by [`find_copies`] on the
/// same table: a copy is returned as is, and copies are not used as inputs
/// (the column they copy is).
///
/// Works out the table's [`crate::profile::Profile`] on every call; when
/// explaining many columns of one table, compute it once and call
/// [`explain_column_in`].
pub fn explain_column_with_copies(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
) -> Option<DerivedColumn> {
    let profile = crate::profile::profile(table);
    explain_column_in(table, target, config, copies, &profile)
}

/// Like [`explain_column_with_copies`], with the table's profile: when no
/// single formula explains the column, a formula per value of a regime
/// column is tried (see [`crate::regime`]).
pub fn explain_column_in(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
    profile: &crate::profile::Profile,
) -> Option<DerivedColumn> {
    if let Some(copy) = copies.get(target).and_then(Option::as_ref) {
        return Some(copy.clone());
    }
    let skip: Vec<bool> = copies.iter().map(Option::is_some).collect();
    let explain = |config: &ScanConfig| {
        let go_on = || !config.search.stop.is_stopped();
        let found = explain_column_skipping(table, target, config, &skip);
        let found = carried_over_instead(table, target, config, profile, &skip, found);
        // A formula of the row's own columns that leaves many rows to
        // another one may be a link to the rows before (a record so far).
        let steps = || crate::steps::explain_by_steps(table, target, config, profile, &skip);
        let found = match found {
            Some(d) if !explained_well(Some(&d)) && go_on() => {
                Some(steps().filter(|s| explained_well(Some(s))).unwrap_or(d))
            }
            found => found,
        };
        // A rank among all rows (a leaderboard position).
        let rank = || crate::steps::rank(table, target, config, profile, &skip);
        let found = match found {
            Some(d) if !explained_well(Some(&d)) && go_on() => {
                Some(rank().filter(|s| explained_well(Some(s))).unwrap_or(d))
            }
            found => found,
        };
        found
            .or_else(|| go_on().then(steps).flatten())
            .or_else(|| go_on().then(rank).flatten())
            .or_else(|| {
                go_on()
                    .then(|| {
                        crate::regime::explain_by_regime(table, target, config, profile, &skip)
                    })
                    .flatten()
            })
    };
    let found = explain(config);
    match config.deeper() {
        Some(deeper) if !explained_well(found.as_ref()) && !config.search.stop.is_stopped() => {
            let other = explain(&deeper).filter(|d| !curve_fitting(d));
            if rows_explained(other.as_ref(), &[]) > rows_explained(found.as_ref(), &[]) {
                other
            } else {
                found
            }
        }
        _ => found,
    }
}

/// Whether a formula was found and the rows it misses are few enough to be
/// mistakes in the data rather than a sign that a longer formula is needed.
pub(crate) fn explained_well(found: Option<&DerivedColumn>) -> bool {
    found.is_some_and(|d| d.exceptions.len() as f64 <= 0.05 * d.checked as f64)
}

/// The explanation of a column by the first search of [`Depth::Deep`] or
/// by its deeper search (`deeper`), whichever explains more rows.
pub(crate) fn better_of(first: Explanation, mut deeper: Explanation) -> Explanation {
    if deeper.found.as_ref().is_some_and(curve_fitting) {
        deeper.found = None;
    }
    if rows_explained(deeper.found.as_ref(), &deeper.near_misses)
        > rows_explained(first.found.as_ref(), &first.near_misses)
    {
        deeper
    } else {
        first
    }
}

/// Whether a formula of the deeper search of [`Depth::Deep`] nests one
/// transcendental function in another (`exp(sin(year))`): with formulas
/// that long and two fitted constants, such shapes follow a column that
/// takes a few values per input value without any law behind it.
fn curve_fitting(d: &DerivedColumn) -> bool {
    nests_transcendentals(&d.formula)
        || d.other
            .iter()
            .chain(&d.more)
            .any(|o| nests_transcendentals(&o.formula))
}

/// Rows a search explains: those its formula matches, or else those of its
/// best near miss. The rows of a formula always count more.
fn rows_explained(found: Option<&DerivedColumn>, near_misses: &[NearMiss]) -> usize {
    found.map_or(0, |d| d.matched + d.checked) + near_misses.first().map_or(0, |m| m.matched)
}

/// Like [`explain_column_with_copies`], keeping the formulas it rejects
/// ([`NearMiss`]) and telling `on_event` what the search is doing.
pub fn explain_column_detailed(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
    on_event: &dyn Fn(ScanEvent),
) -> Explanation {
    if let Some(copy) = copies.get(target).and_then(Option::as_ref) {
        on_event(ScanEvent::Done {
            target,
            found: true,
            near_misses: 0,
        });
        return Explanation {
            found: Some(copy.clone()),
            near_misses: Vec::new(),
        };
    }
    let profile = crate::profile::profile(table);
    explain_column_detailed_in(table, target, config, copies, &profile, on_event)
}

/// Like [`explain_column_detailed`], with the table's profile: when no
/// single formula explains the column, a formula between consecutive rows
/// or per value of a regime column is tried, as in [`explain_column_in`].
pub fn explain_column_detailed_in(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
    profile: &crate::profile::Profile,
    on_event: &dyn Fn(ScanEvent),
) -> Explanation {
    if let Some(copy) = copies.get(target).and_then(Option::as_ref) {
        on_event(ScanEvent::Done {
            target,
            found: true,
            near_misses: 0,
        });
        return Explanation {
            found: Some(copy.clone()),
            near_misses: Vec::new(),
        };
    }
    let skip: Vec<bool> = copies.iter().map(Option::is_some).collect();
    // Done is told once, at the end, with what was finally found.
    let quiet = |event: ScanEvent| {
        if !matches!(event, ScanEvent::Done { .. }) {
            on_event(event);
        }
    };
    let explain = |config: &ScanConfig| {
        let mut e = explain_column_events(table, target, config, &skip, &quiet);
        e.found = carried_over_instead(table, target, config, profile, &skip, e.found.take());
        // A formula of the row's own columns that leaves many rows to
        // another one may be a link to the rows before (a record so far).
        if e.found.as_ref().is_some_and(|d| !explained_well(Some(d)))
            && !config.search.stop.is_stopped()
        {
            if let Some(s) = crate::steps::explain_by_steps(table, target, config, profile, &skip)
                .filter(|s| explained_well(Some(s)))
                .or_else(|| {
                    crate::steps::rank(table, target, config, profile, &skip)
                        .filter(|s| explained_well(Some(s)))
                })
            {
                e.found = Some(s);
                e.near_misses.clear();
            }
        }
        if e.found.is_none() && !config.search.stop.is_stopped() {
            e.found = crate::steps::explain_by_steps(table, target, config, profile, &skip)
                .or_else(|| crate::steps::rank(table, target, config, profile, &skip))
                .or_else(|| {
                    crate::regime::explain_by_regime(table, target, config, profile, &skip)
                });
            if e.found.is_some() {
                // The formulas it came close to are beaten by the one found.
                e.near_misses.clear();
            }
        }
        e
    };
    let mut e = explain(config);
    if let Some(deeper) = config.deeper() {
        if !explained_well(e.found.as_ref()) && !config.search.stop.is_stopped() {
            e = better_of(e, explain(&deeper));
        }
    }
    on_event(ScanEvent::Done {
        target,
        found: e.found.is_some(),
        near_misses: e.near_misses.len(),
    });
    e
}

/// What [`scan_detailed`] finds.
#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    /// Columns that can be computed from others, by column index.
    pub derived: Vec<DerivedColumn>,
    /// Formulas found but not reported, by column index and then most rows
    /// matched first.
    pub near_misses: Vec<NearMiss>,
    /// Columns whose search was stopped or never started because the scan
    /// was stopped ([`SearchConfig::stop`]), in increasing order. A formula
    /// found for one of them holds, but may not be the simplest.
    pub stopped: Vec<usize>,
}

/// Like [`scan`], also keeping the formulas it rejects ([`NearMiss`]) and
/// telling `on_event` what each search is doing. With the `parallel`
/// feature, events of different columns arrive interleaved, from several
/// threads.
pub fn scan_detailed(
    table: &Table,
    config: &ScanConfig,
    on_event: &(dyn Fn(ScanEvent) + Sync),
) -> ScanResult {
    let copies = find_copies(table, config);
    let profile = crate::profile::profile(table);
    let stop = &config.search.stop;
    // Each column's search, and whether it was stopped.
    let explain = |t: usize| {
        if stop.is_stopped() {
            return (Explanation::default(), true);
        }
        let e = explain_column_detailed_in(table, t, config, &copies, &profile, on_event);
        (e, stop.is_stopped())
    };
    #[cfg(feature = "parallel")]
    let all: Vec<(Explanation, bool)> = {
        use rayon::prelude::*;
        (0..table.columns.len())
            .into_par_iter()
            .map(explain)
            .collect()
    };
    #[cfg(not(feature = "parallel"))]
    let all: Vec<(Explanation, bool)> = (0..table.columns.len()).map(explain).collect();
    let mut out = ScanResult::default();
    for (t, (e, stopped)) in all.into_iter().enumerate() {
        out.derived.extend(e.found);
        out.near_misses.extend(e.near_misses);
        if stopped {
            out.stopped.push(t);
        }
    }
    drop_rounded_restatements(table, &mut out.derived);
    drop_read_back_from_shares(table, &mut out.derived);
    break_cycles(
        table,
        config,
        &copies,
        &profile,
        &mut out.derived,
        &|t, skip| explain_column_detailed_in(table, t, config, skip, &profile, &|_| {}).found,
    );
    solve_for_the_result(table, config, &profile, &mut out.derived);
    drop_restated_near_misses(&out.derived, &mut out.near_misses);
    out
}

/// Leaves out a formula for a column read back from its share of the
/// total (`sales = 11473 * sin(0.01 * share)` or `sales = 99 * share` for
/// `share = 100 * sales / total of sales`, #592): the share is the
/// computed one.
fn drop_read_back_from_shares(table: &Table, found: &mut Vec<DerivedColumn>) {
    let shares: Vec<(usize, usize)> = found
        .iter()
        .filter(|e| {
            e.steps
                && e.inputs.len() == 1
                && e.formula_text
                    .ends_with(&format!("/ total of {}", table.names[e.inputs[0]]))
        })
        .map(|e| (e.target, e.inputs[0]))
        .collect();
    found.retain(|d| {
        d.steps
            || d.copy
            || !shares
                .iter()
                .any(|&(share, of)| of == d.target && d.inputs.contains(&share))
    });
}

/// Leaves out a near miss over exactly the columns of a formula found
/// (`m3 = (m2 + 0.001) / ratio23` for `ratio23 = m2 / m3`): the same
/// relation solved for another column, worse, not a second finding (#489).
fn drop_restated_near_misses(found: &[DerivedColumn], near_misses: &mut Vec<NearMiss>) {
    let columns = |target: usize, inputs: &[usize]| {
        let mut c = inputs.to_vec();
        c.push(target);
        c.sort_unstable();
        c.dedup();
        c
    };
    let relations: Vec<Vec<usize>> = found
        .iter()
        .filter(|d| !d.copy && d.regime.is_none())
        .map(|d| columns(d.target, &d.inputs))
        .collect();
    near_misses.retain(|m| !relations.contains(&columns(m.target, &m.inputs)));
}

/// Whether `d` only reads columns computed from its own target (`net =
/// gross - vat`, with `vat = 0.21 * net` and `gross = net + vat`): a cycle
/// that says nothing of where the target comes from (#464).
fn in_a_cycle(d: &DerivedColumn, found: &[DerivedColumn]) -> bool {
    let columns = |d: &DerivedColumn| {
        let mut c = d.inputs.clone();
        c.push(d.target);
        c.sort_unstable();
        c
    };
    let own = columns(d);
    // Another form of the same relation (`price = subtotal / quantity` for
    // `subtotal = price * quantity`) is no cycle; a relation of its own
    // that reads the target (`vat = 0.21 * net`) is.
    let mut other_relation = false;
    let all = !d.copy
        && !d.inputs.is_empty()
        && d.inputs.iter().all(|&c| {
            found.iter().any(|e| {
                let reads = e.target == c && e.inputs.contains(&d.target);
                if reads && columns(e) != own {
                    other_relation = true;
                }
                reads
            })
        });
    all && other_relation
}

/// The columns of a formula, its target among them, sorted.
fn relation_columns(d: &DerivedColumn) -> Vec<usize> {
    let mut c = d.inputs.clone();
    c.push(d.target);
    c.sort_unstable();
    c
}

/// Share of rows on the commonest value for [`untangle`] to search a
/// column again as one relation found twice.
const UNTANGLE_COMMON_SHARE: f64 = 0.2;

/// Share of the finite values equal to the commonest one.
fn commonest_share(x: &[f64]) -> f64 {
    let mut v: Vec<f64> = x.iter().copied().filter(|v| v.is_finite()).collect();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let (mut best, mut run) = (1, 1);
    for w in v.windows(2) {
        run = if w[0] == w[1] { run + 1 } else { 1 };
        best = best.max(run);
    }
    best as f64 / v.len() as f64
}

/// Two found formulas that read each other, searched again apart (#511):
///
/// - One relation found twice, for two of its columns (`pay = rate *
///   (hours + 0.5 * overtime)` and `overtime = 2 * (pay / rate - hours)`):
///   the second column may have a formula of its own without the first
///   (`overtime = max(hours - 40, 0)`), which then takes the place of the
///   restatement.
/// - A formula that holds on only some rows and reads a column whose exact
///   formula reads it back (`hours = 4.4 * log(rate / pay)^2 - 20.5` on 82
///   of 90 rows, for `pay` from `hours`): it only bends the exact one
///   around. It is searched again without that column, and dropped when
///   nothing else explains it.
fn untangle(
    table: &Table,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
    found: &mut Vec<DerivedColumn>,
    explain: &Explain,
) {
    let exact = |d: &DerivedColumn| d.matched == d.checked && d.checked > 0;
    // A formula that holds on only some rows, of some of the columns of an
    // exact relation and split (if at all) by one of them, is that relation
    // with a column left out (`unit_price = 1.111 * total / qty` on 53 of 80
    // rows, a second formula where qty <= 49, for `total = qty * unit_price
    // * (1 - discount_rate)`): dropped (#526).
    let left_out = |d: &DerivedColumn, found: &[DerivedColumn]| {
        let own = relation_columns(d);
        let split = d
            .other
            .as_ref()
            .and_then(|o| o.split.as_ref())
            .map(|s| s.column);
        // A link to the row before (`opening = previous closing`, broken
        // on a few rows) is no relation with a column left out (#562).
        !d.copy
            && !d.steps
            && !exact(d)
            && d.regime.is_none()
            && found.iter().any(|e| {
                let cols = relation_columns(e);
                e.target != d.target
                    && !e.copy
                    && e.regime.is_none()
                    && exact(e)
                    && e.inputs.contains(&d.target)
                    && cols.len() > own.len()
                    && own.iter().all(|c| cols.contains(c))
                    && split.is_none_or(|c| cols.contains(&c))
            })
    };
    let dropped: Vec<usize> = found
        .iter()
        .filter(|d| left_out(d, found))
        .map(|d| d.target)
        .collect();
    found.retain(|d| !dropped.contains(&d.target));
    let mut i = 0;
    while i < found.len() {
        if config.search.stop.is_stopped() {
            return;
        }
        let d = found[i].clone();
        if d.copy {
            i += 1;
            continue;
        }
        let own = relation_columns(&d);
        // Only a column that sits on one value on many rows (an overtime of
        // 0) is likely to have a formula of its own, of a bend or a cap:
        // searching every other form again costs too much.
        let same = found.iter().find(|e| {
            commonest_share(&table.columns[d.target]) >= UNTANGLE_COMMON_SHARE
                && e.target != d.target
                && !e.copy
                && exact(e)
                && e.inputs.contains(&d.target)
                && relation_columns(e) == own
        });
        // A second formula set by a rule (`vat = 0.1 * net where year >=
        // 2023`) is a change of regime, not a bent curve.
        let ruled = d.regime.is_some() || d.other.as_ref().is_some_and(|o| o.split.is_some());
        // Nor is a link to the row before, broken on a few rows (#562).
        let bent = if exact(&d) || ruled || d.steps {
            None
        } else {
            found.iter().find(|e| {
                e.target != d.target
                    && !e.copy
                    && exact(e)
                    && d.inputs.contains(&e.target)
                    && e.inputs.contains(&d.target)
                    && relation_columns(e) != own
            })
        };
        let is_same = same.is_some();
        let Some(other) = same.or(bent).cloned() else {
            i += 1;
            continue;
        };
        let mut skip = copies.to_vec();
        if skip[other.target].is_none() {
            skip[other.target] = Some(other.clone());
        }
        // For one relation found twice, only a formula of fewer of its
        // columns, all of them given, takes the restatement's place: any
        // other is a second relation put together from the first.
        let given = |c: &usize| !found.iter().any(|e| e.target == *c && !e.copy);
        let again = explain(d.target, &skip).filter(|n| {
            explained_well(Some(n))
                && !n.inputs.contains(&other.target)
                && (exact(n) || !exact(&d))
                && (!is_same || n.inputs.iter().all(|c| own.contains(c) && given(c)))
        });
        match again {
            Some(n) => {
                found[i] = n;
                i += 1;
            }
            None if !is_same => {
                found.remove(i);
            }
            None => i += 1,
        }
    }
}

/// Searches one column again, with some columns left out as copies.
type Explain<'a> = dyn Fn(usize, &[Option<DerivedColumn>]) -> Option<DerivedColumn> + 'a;

/// For a column explained only in a cycle, searches again without the
/// columns computed from it: the column itself, and the columns of a few
/// values not explained yet (a discount), whose formula
/// [`solve_for_the_result`] may then turn around for it (#464).
fn break_cycles(
    table: &Table,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
    profile: &crate::profile::Profile,
    found: &mut Vec<DerivedColumn>,
    explain: &Explain,
) {
    use crate::profile::Role;
    untangle(table, config, copies, found, explain);
    let mut cycles: Vec<usize> = found
        .iter()
        .filter(|d| in_a_cycle(d, found))
        .map(|d| d.target)
        .collect();
    // A column with no formula of its own, read by a chain of two found
    // formulas (`vat = 0.21 * net`, `gross = net + vat`): its own formula
    // was left as a restatement of the chain (`net = gross - vat`).
    for t in 0..table.columns.len() {
        let measurement = profile
            .columns
            .get(t)
            .is_some_and(|p| p.role == Role::Measurement);
        if !measurement || table.is_category(t) || found.iter().any(|d| d.target == t) {
            continue;
        }
        let readers: Vec<&DerivedColumn> = found
            .iter()
            .filter(|d| !d.copy && d.inputs.contains(&t))
            .collect();
        let chain = readers
            .iter()
            .any(|a| readers.iter().any(|b| b.inputs.contains(&a.target)));
        if chain {
            cycles.push(t);
        }
    }
    // A column with no formula among whose inputs is a found formula of
    // some of the others (`avg = (hw + midterm + final) / 3` for `grade =
    // 0.2 * hw + 0.3 * midterm + 0.5 * final`): the found one only blurs
    // the search, and is left out of it (#482).
    let mut redundant: Vec<usize> = Vec::new();
    for t in 0..table.columns.len() {
        let measurement = profile
            .columns
            .get(t)
            .is_some_and(|p| p.role == Role::Measurement);
        if !measurement
            || table.is_category(t)
            || cycles.contains(&t)
            || found.iter().any(|d| d.target == t)
        {
            continue;
        }
        let tried = inputs_tried(table, t, config, copies);
        let blurs = found.iter().any(|d| {
            !d.copy
                && d.inputs.len() >= 2
                && tried.contains(&d.target)
                && !d.inputs.contains(&t)
                && d.inputs.iter().all(|c| tried.contains(c))
        });
        if blurs {
            redundant.push(t);
        }
    }
    for t in redundant {
        if config.search.stop.is_stopped() {
            return;
        }
        let tried = inputs_tried(table, t, config, copies);
        let mut skip = copies.to_vec();
        for d in found.iter() {
            if !d.copy
                && d.inputs.len() >= 2
                && tried.contains(&d.target)
                && !d.inputs.contains(&t)
                && d.inputs.iter().all(|c| tried.contains(c))
                && skip[d.target].is_none()
            {
                skip[d.target] = Some(d.clone());
            }
        }
        if let Some(d) = explain(t, &skip).filter(|d| explained_well(Some(d))) {
            found.push(d);
            continue;
        }
        // Or a column of a few values that reads it (`hw`, 0 to 10), for
        // [`solve_for_the_result`] to turn around.
        let explained: Vec<usize> = found.iter().map(|d| d.target).collect();
        for u in 0..table.columns.len() {
            let few = profile
                .columns
                .get(u)
                .is_some_and(|p| matches!(p.role, Role::Regime | Role::Flag | Role::Code));
            if u == t || !few || explained.contains(&u) || skip[u].is_some() {
                continue;
            }
            if let Some(d) =
                explain(u, &skip).filter(|d| d.inputs.contains(&t) && explained_well(Some(d)))
            {
                found.push(d);
                break;
            }
        }
    }
    for t in cycles {
        if config.search.stop.is_stopped() {
            return;
        }
        let own = found.iter().position(|d| d.target == t);
        // Every column computed from it, not only those it reads.
        let downstream: Vec<usize> = found
            .iter()
            .filter(|e| e.target != t && e.inputs.contains(&t))
            .map(|e| e.target)
            .collect();
        let mut skip = copies.to_vec();
        for &c in &downstream {
            if skip[c].is_none() {
                skip[c] = found.iter().find(|e| e.target == c).cloned();
            }
        }
        // A formula of its own must be no worse than the one in the cycle:
        // an exact `gbp = 0.86 * eur` does not give way to a curve of the
        // row number within 0.01 (#524).
        let no_worse = |d: &DerivedColumn| {
            own.is_none_or(|i| {
                let old = &found[i];
                d.matched >= old.matched && (d.within.is_none() || old.within.is_some())
            })
        };
        if let Some(d) = explain(t, &skip).filter(|d| explained_well(Some(d)) && no_worse(d)) {
            match own {
                Some(i) => found[i] = d,
                None => found.push(d),
            }
            continue;
        }
        let explained: Vec<usize> = found.iter().map(|d| d.target).collect();
        for u in 0..table.columns.len() {
            let few = profile
                .columns
                .get(u)
                .is_some_and(|p| matches!(p.role, Role::Regime | Role::Flag | Role::Code));
            if u == t || !few || explained.contains(&u) || downstream.contains(&u) {
                continue;
            }
            if let Some(d) = explain(u, &skip).filter(|d| d.inputs.contains(&t)) {
                found.push(d);
            }
        }
        // A column whose inputs are each an exact formula of it alone
        // (`usd = 1.08 * eur`, `gbp = 0.86 * eur` for `eur = 0.515 * (usd +
        // gbp)`) is where they come from: it is an input (#524).
        if let Some(i) = found.iter().position(|d| d.target == t && !d.copy) {
            let source = found[i].inputs.iter().all(|&c| {
                found
                    .iter()
                    .any(|e| e.target == c && !e.copy && e.matched == e.checked && e.inputs == [t])
            });
            if source {
                found.remove(i);
            }
        }
    }
    found.sort_by_key(|d| d.target);
}

/// A formula for a column with a few values (a discount of 0, 5 or 10 %,
/// read as a regime or a flag) is turned around for the measurement it
/// reads when that one has no formula of its own: the amount is the
/// computed column, the discount an input (#436). Only when the formula,
/// solved, holds on as many rows.
fn solve_for_the_result(
    table: &Table,
    config: &ScanConfig,
    profile: &crate::profile::Profile,
    found: &mut Vec<DerivedColumn>,
) {
    use crate::profile::Role;
    let explained: Vec<usize> = found
        .iter()
        .filter(|d| !in_a_cycle(d, found))
        .map(|d| d.target)
        .collect();
    let cyclic: Vec<bool> = found.iter().map(|d| in_a_cycle(d, found)).collect();
    let mut solved_for = Vec::new();
    for d in found.iter_mut() {
        let role = profile.columns.get(d.target).map(|p| p.role);
        if !matches!(role, Some(Role::Regime | Role::Flag | Role::Code))
            || d.copy
            || d.steps
            || d.regime.is_some()
            || d.other.is_some()
            || table.is_category(d.target)
        {
            continue;
        }
        // The measurement furthest right, as the report shows a relation.
        let Some(&x) = d.inputs.iter().rev().find(|&&c| {
            !explained.contains(&c)
                && !table.is_category(c)
                && profile
                    .columns
                    .get(c)
                    .is_some_and(|p| p.role == Role::Measurement)
        }) else {
            continue;
        };
        let Some(solved) = crate::solve::solve_for(&d.formula, d.target, x) else {
            continue;
        };
        let y = &table.columns[x];
        let rows: Vec<usize> = (0..table.n_rows())
            .filter(|&r| {
                y[r].is_finite()
                    && d.inputs.iter().all(|&c| table.columns[c][r].is_finite())
                    && table.columns[d.target][r].is_finite()
            })
            .collect();
        let tolerance = row_tolerance(table, x, config);
        let matched = matching_rows(&solved, table, &rows, y, &tolerance);
        if matched.len() < d.matched
            || (matched.len() as f64) < config.min_match * rows.len() as f64
        {
            continue;
        }
        *d = derived(table, x, solved, &rows, &matched);
        solved_for.push(x);
    }
    // The cycle that stood for a column now solved for gives way.
    let mut i = 0;
    found.retain(|d| {
        i += 1;
        !(cyclic[i - 1] && solved_for.contains(&d.target))
    });
    found.sort_by_key(|d| d.target);
    solve_for_the_left_out(table, config, found);
}

/// A formula that leaves out a column of another one's relation and only
/// holds within its rounding (`people = 1.15 * bill / each` for a whole
/// number, where the tip is 10, 15 or 20 %) gives way to that relation
/// solved for it: `people = bill * (tip_pct + 100) / (100 * each)`.
fn solve_for_the_left_out(table: &Table, config: &ScanConfig, found: &mut [DerivedColumn]) {
    let plain = |d: &DerivedColumn| {
        !d.copy && !d.steps && d.regime.is_none() && d.other.is_none() && d.within.is_none()
    };
    let targets: Vec<usize> = found.iter().map(|d| d.target).collect();
    for i in 0..found.len() {
        let d = &found[i];
        if !plain(d) || d.formula.num_params() > 0 {
            continue;
        }
        let t = d.target;
        let y = &table.columns[t];
        let rows: Vec<usize> = (0..table.n_rows())
            .filter(|&r| !d.exceptions.contains(&r) && y[r].is_finite())
            .collect();
        // Already exact, up to floating point: nothing left out.
        let hair = |r: usize| 1e-9 * y[r].abs().max(1.0);
        if matching_rows(&d.formula, table, &rows, y, &hair).len() == rows.len() {
            continue;
        }
        let replacement = found.iter().filter(|e| {
            e.target != t
                && plain(e)
                && explained_well(Some(e))
                && e.inputs.contains(&t)
                && d.inputs.iter().all(|c| e.inputs.contains(c) || *c == e.target)
                // It reads a column the formula left out (the tip), a
                // given one, not just a column computed from the same ones
                // (`vat = gross - net` for `vat = 0.21 * net`).
                && e.inputs.iter().any(|c| *c != t && !d.inputs.contains(c) && !targets.contains(c))
        });
        let mut best: Option<DerivedColumn> = None;
        for e in replacement {
            let Some(solved) = crate::solve::solve_for(&e.formula, e.target, t) else {
                continue;
            };
            let all: Vec<usize> = (0..table.n_rows()).filter(|&r| y[r].is_finite()).collect();
            let tolerance = row_tolerance(table, t, config);
            let matched = matching_rows(&solved, table, &all, y, &tolerance);
            if matched.len() >= d.matched && best.as_ref().is_none_or(|b| matched.len() > b.matched)
            {
                best = Some(derived(table, t, solved, &all, &matched));
            }
        }
        if let Some(b) = best {
            found[i] = b;
        }
    }
}

/// Leaves out a formula for a whole-number column that only holds once
/// rounded (`qty = total / (unit_price - discount)`, which gives 0.91 for
/// a quantity of 1) when another column's formula over the same columns
/// holds exactly
/// (`total = unit_price * (qty - qty * discount)`): both state one
/// relation, and only that one states it right.
pub(crate) fn drop_rounded_restatements(table: &Table, derived: &mut Vec<DerivedColumn>) {
    let columns = |d: &DerivedColumn| {
        let mut c = d.inputs.clone();
        c.push(d.target);
        c.sort_unstable();
        c
    };
    let exact = |d: &DerivedColumn| {
        let rows: Vec<usize> = (0..table.n_rows())
            .filter(|&r| !d.exceptions.contains(&r))
            .collect();
        let y = &table.columns[d.target];
        // Exact up to floating point: 12.5 * (3 - 3 * 0.1) is 33.75 only
        // within a hair.
        let hair = |r: usize| 1e-9 * y[r].abs().max(1.0);
        matching_rows(&d.formula, table, &rows, y, &hair).len() == rows.len()
    };
    let whole = |c: usize| table.decimals.get(c).copied().flatten() == Some(0);
    let exactly: Vec<bool> = derived.iter().map(exact).collect();
    let all_columns: Vec<Vec<usize>> = derived.iter().map(columns).collect();
    let drop: Vec<bool> = (0..derived.len())
        .map(|i| {
            whole(derived[i].target)
                && !exactly[i]
                && derived[i].rounding.is_none()
                && (0..derived.len()).any(|j| {
                    j != i
                        && exactly[j]
                        && derived[j].target != derived[i].target
                        && all_columns[j] == all_columns[i]
                })
        })
        .collect();
    let mut i = 0;
    derived.retain(|_| {
        i += 1;
        !drop[i - 1]
    });
}

/// The columns [`explain_column_with_copies`] tries as inputs of `target`,
/// in increasing order: empty when the column is not searched at all (a
/// constant, a flag or a copy). Lets a report answer "why was no formula
/// found for X": maybe the right inputs were not among these.
pub fn inputs_tried(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
) -> Vec<usize> {
    let searched = table
        .columns
        .get(target)
        .is_some_and(|y| distinct_values(y, 3) >= 3)
        && !table.is_category(target)
        && copies.get(target).is_none_or(Option::is_none);
    if !searched {
        return Vec::new();
    }
    let skip: Vec<bool> = copies.iter().map(Option::is_some).collect();
    select_inputs(table, target, config.max_inputs, &skip)
}

/// [`inputs_tried`] for each of `targets`, on all cores when the `parallel`
/// feature is on: on a wide table each takes a fraction of a second, which
/// a report of a hundred unexplained columns would otherwise add up.
pub fn inputs_tried_all(
    table: &Table,
    targets: &[usize],
    config: &ScanConfig,
    copies: &[Option<DerivedColumn>],
) -> Vec<Vec<usize>> {
    let tried = |&t: &usize| inputs_tried(table, t, config, copies);
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        targets.par_iter().map(tried).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        targets.iter().map(tried).collect()
    }
}

/// Scales tried between a column and its copy, besides 1: signs, powers of
/// ten (units such as km and m, euros and cents) and minutes and hours.
const COPY_SCALES: [f64; 18] = [
    1.0,
    -1.0,
    10.0,
    100.0,
    1e3,
    1e4,
    1e5,
    1e6,
    0.1,
    0.01,
    1e-3,
    1e-4,
    1e-5,
    1e-6,
    60.0,
    3600.0,
    1.0 / 60.0,
    1.0 / 3600.0,
];

/// Rows of the evenly spread sample compared before checking every row.
const COPY_SAMPLE_ROWS: usize = 16;

/// Finds the columns that are copies of an earlier column: the same values
/// (`idTren = coche0_numeroSerie`), shifted (`serial2 = serial1 + 1`),
/// negated or scaled by a power of ten, 60 or 3600 (`m = 1000 * km`),
/// in at least `config.min_match` of the rows. Returns, for each column,
/// the copy relation to the first column it copies, or `None`.
///
/// Wide exports are full of such columns. Finding them takes one quick
/// comparison per pair of columns, much less than a search, and reporting
/// them apart keeps them from burying the formulas that matter.
pub fn find_copies(table: &Table, config: &ScanConfig) -> Vec<Option<DerivedColumn>> {
    let n = table.columns.len();
    let mut out: Vec<Option<DerivedColumn>> = vec![None; n];
    // Columns that are not copies, in order: the ones copies are made of.
    let mut originals: Vec<usize> = Vec::new();
    for (j, slot) in out.iter_mut().enumerate() {
        // Flags and constants are neither copies nor worth copying, and
        // categories are compared by their labels, not their numbers.
        if distinct_values(&table.columns[j], 3) < 3 || table.is_category(j) {
            continue;
        }
        // The first original the column copies, as found one after the
        // other; on a wide table, the originals are tried on all cores.
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            *slot = originals
                .par_iter()
                .with_min_len(COPY_ORIGINALS_PER_TASK)
                .find_map_first(|&i| copy_relation(table, i, j, config));
        }
        #[cfg(not(feature = "parallel"))]
        {
            *slot = originals
                .iter()
                .find_map(|&i| copy_relation(table, i, j, config));
        }
        if slot.is_none() {
            originals.push(j);
        }
    }
    out
}

/// Originals [`find_copies`] tries on one core at a time: a few
/// microseconds each, too little to share out one by one.
#[cfg(feature = "parallel")]
const COPY_ORIGINALS_PER_TASK: usize = 32;

/// `y = a * x + b` with `a` in [`COPY_SCALES`], when it holds in enough rows.
fn copy_relation(table: &Table, x: usize, y: usize, config: &ScanConfig) -> Option<DerivedColumn> {
    let xs = &table.columns[x];
    let ys = &table.columns[y];
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| xs[r].is_finite() && ys[r].is_finite())
        .collect();
    let present = ys.iter().filter(|v| v.is_finite()).count();
    if rows.len() < MIN_UNUSUAL_ROWS || rows.len() * 10 < present * 8 {
        return None;
    }
    // A copy gives exactly the same values, up to floating point error: a
    // value within rounding (`0.01 * station` for `station div 100`) is an
    // value rounding: None,
    // approximation, left to the search.
    let tolerance = |r: usize| 1e-9 * ys[r].abs().max(1.0);
    let sample = spread(&rows, COPY_SAMPLE_ROWS);
    let needed = (sample.len() * 3).div_ceil(4);
    let Some((a, b)) = COPY_SCALES.iter().find_map(|&a| {
        let mut offsets: Vec<f64> = sample.iter().map(|&r| ys[r] - a * xs[r]).collect();
        offsets.sort_by(f64::total_cmp);
        let mut b = offsets[offsets.len() / 2];
        if b.abs() <= 1e-9 {
            b = 0.0;
        }
        let fits = sample
            .iter()
            .filter(|&&r| (a * xs[r] + b - ys[r]).abs() <= tolerance(r))
            .count()
            >= needed;
        fits.then_some((a, b))
    }) else {
        return about_the_same(table, x, y, config, &rows);
    };
    // `principal = payment - interest`, with the same payment on every
    // row, is a formula of two columns, not a copy of interest (#545).
    if b != 0.0 && constant_column_of(&constant_columns(table, y), b).is_some() {
        return None;
    }
    let mut formula = Expr::Var(x);
    if a == -1.0 {
        formula = Expr::unary(crate::expr::UnaryOp::Neg, formula);
    } else if a != 1.0 {
        formula = Expr::binary(BinaryOp::Mul, Expr::Const(a), formula);
    }
    if b != 0.0 {
        formula = Expr::binary(BinaryOp::Add, formula, Expr::Const(b));
    }
    let matched = matching_rows(&formula, table, &rows, ys, &tolerance);
    if (matched.len() as f64) < config.min_match * rows.len() as f64 {
        return None;
    }
    let mut found = derived(table, y, formula, &rows, &matched);
    found.copy = true;
    explains_more_than_the_usual_value(table, y, config, &rows, &found).then_some(found)
}

/// `y` is about `x`: the same point measured twice, a few centimetres
/// apart on coordinates kilometres wide. Both columns must be far from
/// zero for their spread (coordinates, not small measurements), and `y`
/// within a ten-thousandth of its range of `x` in enough rows.
fn about_the_same(
    table: &Table,
    x: usize,
    y: usize,
    config: &ScanConfig,
    rows: &[usize],
) -> Option<DerivedColumn> {
    if table.is_timestamp(x) || table.is_timestamp(y) {
        return None;
    }
    let (xs, ys) = (&table.columns[x], &table.columns[y]);
    let range = |c: &[f64]| {
        let (lo, hi) = rows
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &r| {
                (lo.min(c[r]), hi.max(c[r]))
            });
        (lo, hi - lo)
    };
    let ((ylo, yr), (xlo, xr)) = (range(ys), range(xs));
    // Far from zero: the values are at least ten times their range.
    if !(yr > 0.0 && xr > 0.0 && ylo.abs() >= 10.0 * yr && xlo.abs() >= 10.0 * xr) {
        return None;
    }
    let limit = 1e-4 * yr;
    let mut errors: Vec<(usize, f64)> = rows.iter().map(|&r| (r, (ys[r] - xs[r]).abs())).collect();
    let matched: Vec<usize> = errors
        .iter()
        .filter(|e| e.1 <= limit)
        .map(|e| e.0)
        .collect();
    if (matched.len() as f64) < config.min_match * rows.len() as f64 {
        return None;
    }
    errors.retain(|e| e.1 <= limit);
    let largest = errors.iter().map(|e| e.1).fold(0.0, f64::max);
    // Written with two significant digits, rounded up.
    let within = {
        let p = 10f64.powi(largest.log10().floor() as i32 - 1);
        (largest / p).ceil() * p
    };
    let mut found = derived(table, y, Expr::Var(x), rows, &matched);
    found.formula_text = format!(
        "about {} (within {})",
        table.names[x],
        crate::expr::format_number(within)
    );
    found.copy = true;
    found.within = Some(within);
    Some(found)
}

/// Looks for a formula that computes column `target` from the others.
pub fn explain_column(table: &Table, target: usize, config: &ScanConfig) -> Option<DerivedColumn> {
    explain_column_skipping(table, target, config, &[])
}

/// [`explain_column`] without the columns marked in `skip` as inputs.
pub(crate) fn explain_column_skipping(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    skip: &[bool],
) -> Option<DerivedColumn> {
    explain_column_events(table, target, config, skip, &|_| {}).found
}

/// `formula` with a fitted constant written to the digits the data was
/// made with, when that matches more rows: `2.20462 * weight_kg`, fitted
/// as 2.2046198, misses the rows its rounding puts just off (#280). Each
/// constant is tried at 1 to 8 significant digits; the fewest digits that
/// match the most rows win. `None` when no rounding matches more rows.
fn tighter_constants(
    table: &Table,
    target: usize,
    formula: &Expr,
    rows: &[usize],
    matched: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let mut constants = Vec::new();
    collect_constants(formula, &mut constants);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for &c in &constants {
        if c == 0.0 || c.fract() == 0.0 || (2.0 * c).fract() == 0.0 {
            continue;
        }
        let magnitude = c.abs().log10().floor() as i32;
        for digits in 1..=8 {
            let scale = 10f64.powi(digits - 1 - magnitude);
            let rounded = (c * scale).round() / scale;
            if rounded == c || rounded == 0.0 {
                continue;
            }
            let candidate = replace_constant(formula, c, rounded);
            let m = matching_rows(&candidate, table, rows, y, &tolerance);
            let to_beat = best.as_ref().map_or(matched.len(), |b| b.1.len());
            if m.len() > to_beat {
                best = Some((candidate, m));
            }
        }
    }
    // Constants that were made together are rounded together: `-0.10003 *
    // price * (member - 9.997)` is `-0.1 * price * (member - 10)`, which
    // neither constant gives alone (#552).
    if constants.len() >= 2 {
        for digits in 1..=8 {
            let mut candidate = formula.clone();
            for &c in &constants {
                if c == 0.0 || c.fract() == 0.0 || (2.0 * c).fract() == 0.0 {
                    continue;
                }
                let scale = 10f64.powi(digits - 1 - c.abs().log10().floor() as i32);
                let rounded = (c * scale).round() / scale;
                if rounded != 0.0 {
                    candidate = replace_constant(&candidate, c, rounded);
                }
            }
            if candidate == *formula {
                continue;
            }
            let m = matching_rows(&candidate, table, rows, y, &tolerance);
            let to_beat = best.as_ref().map_or(matched.len(), |b| b.1.len());
            if m.len() > to_beat {
                best = Some((candidate, m));
                break;
            }
        }
    }
    best
}

fn collect_constants(e: &Expr, out: &mut Vec<f64>) {
    match e {
        Expr::Const(c) => out.push(*c),
        Expr::Unary(_, a) => collect_constants(a, out),
        Expr::Binary(_, a, b) => {
            collect_constants(a, out);
            collect_constants(b, out);
        }
        Expr::Var(_) | Expr::Param(_) => {}
    }
}

fn replace_constant(e: &Expr, from: f64, to: f64) -> Expr {
    match e {
        Expr::Const(c) if *c == from => Expr::Const(to),
        Expr::Unary(op, a) => Expr::unary(*op, replace_constant(a, from, to)),
        Expr::Binary(op, a, b) => Expr::binary(
            *op,
            replace_constant(a, from, to),
            replace_constant(b, from, to),
        ),
        _ => e.clone(),
    }
}

/// The formula found for `target` checked on every row where its own
/// columns have values (#280): the search only used the rows where all
/// the inputs it tried have one, so an empty cell in a column the formula
/// doesn't use left its row out. The column is searched again with only
/// the formula's inputs; `None` unless that gives the same formula on
/// more rows.
fn on_all_its_rows(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    skip: &[bool],
    found: &DerivedColumn,
) -> Option<DerivedColumn> {
    if found.regime.is_some() || found.copy || config.search.stop.is_stopped() {
        return None;
    }
    let mut used = found.inputs.clone();
    for o in found.other.iter().chain(&found.more) {
        used.extend(o.formula.vars());
    }
    let y = &table.columns[target];
    let present = (0..table.n_rows())
        .filter(|&r| y[r].is_finite() && used.iter().all(|&c| table.columns[c][r].is_finite()))
        .count();
    if present <= found.checked {
        return None;
    }
    let only: Vec<bool> = (0..table.columns.len())
        .map(|c| skip.get(c).copied().unwrap_or(false) || c != target && !used.contains(&c))
        .collect();
    let mut ignored = Vec::new();
    let again = explain_column_inner(table, target, config, &only, &|_| {}, &mut ignored)?;
    (again.formula_text == found.formula_text && again.checked > found.checked).then_some(again)
}

/// [`explain_column_skipping`] that also keeps the formulas it rejects
/// ([`NearMiss`]) and tells `on_event` what it is doing.
fn explain_column_events(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    skip: &[bool],
    on_event: &dyn Fn(ScanEvent),
) -> Explanation {
    let mut near_misses = Vec::new();
    let mut found = explain_column_inner(table, target, config, skip, on_event, &mut near_misses);
    if let Some(d) = &found {
        if let Some(wider) = on_all_its_rows(table, target, config, skip, d) {
            found = Some(wider);
        }
    }
    near_misses.sort_by(|a: &NearMiss, b: &NearMiss| {
        b.matched
            .cmp(&a.matched)
            .then(a.complexity.cmp(&b.complexity))
    });
    near_misses.truncate(MAX_NEAR_MISSES);
    on_event(ScanEvent::Done {
        target,
        found: found.is_some(),
        near_misses: near_misses.len(),
    });
    Explanation { found, near_misses }
}

/// Near misses kept per column.
const MAX_NEAR_MISSES: usize = 3;

/// Share of rows (and of the rows that differ from the column's most
/// common value) a rejected formula must match to be kept as a near miss.
const NEAR_MISS_SHARE: f64 = 0.5;

/// Rows of each side compared to find the rule that tells where a near miss
/// holds: enough to find a category or a threshold, few enough to stay
/// quick on a large table.
const NEAR_MISS_SPLIT_ROWS: usize = 200;

fn explain_column_inner(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    skip: &[bool],
    on_event: &dyn Fn(ScanEvent),
    near_misses: &mut Vec<NearMiss>,
) -> Option<DerivedColumn> {
    let y_all = table.columns.get(target)?;
    // Constant columns and flags (two values) are not computed from others,
    // or not in a way a formula can show; any formula would be a fluke.
    // Categories hold arbitrary numbers for their labels.
    if distinct_values(y_all, 3) < 3 || table.is_category(target) {
        return None;
    }
    // On a very wide table, a column no other column follows is left out
    // before the search, which would take a second or more for each (#414).
    // A row total next to its parts is still looked for (#582).
    if unrelated_in_wide_table(table, target) {
        let rows: Vec<usize> = (0..table.n_rows())
            .filter(|&r| y_all[r].is_finite())
            .collect();
        let (formula, matched) = sum_of_a_run(table, target, &rows, config, skip, true)?;
        return Some(derived(table, target, formula, &rows, &matched));
    }
    let candidates_cols = select_inputs(table, target, config.max_inputs, skip);
    if candidates_cols.is_empty() {
        return None;
    }
    // Rows where the target and every candidate input are present.
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| {
            y_all[r].is_finite()
                && candidates_cols
                    .iter()
                    .all(|&c| table.columns[c][r].is_finite())
        })
        .collect();
    if rows.len() < 3 {
        return None;
    }
    on_event(ScanEvent::Started {
        target,
        inputs: candidates_cols.clone(),
        rows: rows.len(),
    });
    let tolerance = row_tolerance(table, target, config);
    // A linear map of two inputs (`0.9999997 * x - 5e-06 * y - 25`, a
    // change of coordinates) has more constants than the enumeration
    // fits; without it, a look-alike using a column that barely varies
    // can stay within tolerance and pass for the rule.
    let linear = crate::linear::linear_map(table, &candidates_cols, target, &rows, &tolerance)
        .filter(|(map, map_rows)| {
            // Like any fit that only stays within rounding, it means nothing
            // on a column of a few values or on a row number.
            let zero = |_: usize| 0.0;
            let present: Vec<usize> = (0..y_all.len()).filter(|&r| y_all[r].is_finite()).collect();
            matching_rows(map, table, map_rows, y_all, &zero).len() == map_rows.len()
                || !few_values_for(map, y_all, map_rows) && !evenly_spaced(y_all, &present)
        });
    let searched = best_formula(table, &candidates_cols, target, &rows, config);
    let mut from_map = searched.is_none();
    let (mut formula, mut matched) = match searched {
        Some(best) => best,
        None => match linear.clone() {
            Some(map) => map,
            // Too many parts for the search to see any (#582).
            None => sum_of_a_run(table, target, &rows, config, skip, false)?,
        },
    };
    formula = crate::simplify::abs_of_root_of_square(&crate::simplify::merge_like_terms(&formula));
    if let Some(sum) = crate::solve::uneven_weighted_sum(&formula) {
        formula = sum;
    }
    // A row total that is also a multiple of the average beside it is the
    // sum of its parts; the average is the total over their count (#582).
    if formula.vars().len() == 1 {
        if let Some((run, run_rows)) = sum_of_a_run(table, target, &rows, config, skip, true) {
            if run_rows.len() >= matched.len() {
                (formula, matched) = (run, run_rows);
                from_map = false;
            }
        }
    }
    if let Some((map, map_rows)) = linear {
        let error = |f: &Expr| crate::linear::median_error(f, table, &rows, y_all);
        // The map wins when it holds on more rows, or on as many with a
        // much smaller error than a formula that only stays within
        // tolerance.
        let better = map_rows.len() > matched.len()
            || map_rows.len() == matched.len() && {
                let zero = |_: usize| 0.0;
                let exact =
                    matching_rows(&formula, table, &matched, y_all, &zero).len() == matched.len();
                !exact && 4.0 * error(&map) < error(&formula)
            };
        if better && (map_rows.len() as f64) >= config.min_match * rows.len() as f64 {
            formula = map;
            matched = map_rows;
            from_map = true;
        }
    }
    // Too large for the enumeration, a sum of a few small terms may still
    // give the column (`G * m1 * m2 * (1/r2 - 1/r1)`).
    // Once the scan is stopped, the costly fallbacks below are skipped.
    // A fast scan leaves them all out.
    let stopped = || config.search.stop.is_stopped() || config.quick_look();
    // On noisy values, an approximation may hold on most rows: the long
    // searches still run while some rows are left, and a formula they find
    // must hold on clearly more rows.
    let noisy = config.noisy();
    let short =
        |m: usize| (m as f64) < config.min_match * rows.len() as f64 || noisy && m < rows.len();
    let more = |new: usize, new_formula: &Expr, old: usize, old_formula: &Expr| {
        let margin = if noisy {
            let n = rows.len() as f64;
            let left = (rows.len() - old.min(rows.len())) as f64;
            (NOISY_MARGIN * n).max(NOISY_LEFT * left).ceil() as usize
        } else {
            0
        };
        new > old + margin || new > old && new_formula.complexity() <= old_formula.complexity()
    };
    if short(matched.len()) && !stopped() {
        if let Some((sum, sum_rows)) =
            crate::sums::sparse_sum(table, &candidates_cols, target, &rows, config)
        {
            if more(sum_rows.len(), &sum, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &sum, &rows, sum_rows.len())
            {
                formula = sum;
                matched = sum_rows;
            }
        }
    }
    // A plain sum of many columns (`total = mon + tue + wed + thu + fri`),
    // of columns with a few values each.
    if short(matched.len()) && !stopped() {
        if let Some((sum, sum_rows)) = sum_of_columns(table, target, &rows, config, skip) {
            if more(sum_rows.len(), &sum, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &sum, &rows, sum_rows.len())
            {
                formula = sum;
                matched = sum_rows;
            }
        }
    }
    // An average weighted by a column of weights (`gpa = (cr1 * g1 + cr2 *
    // g2 + cr3 * g3) / credits`).
    if short(matched.len()) && !stopped() {
        if let Some((avg, avg_rows)) = weighted_average(table, target, &rows, config, skip) {
            if more(avg_rows.len(), &avg, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &avg, &rows, avg_rows.len())
            {
                formula = avg;
                matched = avg_rows;
            }
        }
    }
    // A quotient of two such sums (`(u + v) / (1 + u * v / c^2)`).
    if short(matched.len()) && !stopped() {
        if let Some((quotient, quotient_rows)) =
            crate::sums::sparse_quotient(table, &candidates_cols, target, &rows, config)
        {
            if more(quotient_rows.len(), &quotient, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &quotient, &rows, quotient_rows.len())
            {
                formula = quotient;
                matched = quotient_rows;
            }
        }
    }
    // A distance between two columns that cross each other (`gap =
    // abs(male_share - female_share)`).
    if short(matched.len()) && !stopped() {
        if let Some((abs, abs_rows)) =
            abs_difference(table, &candidates_cols, target, &rows, config)
        {
            if more(abs_rows.len(), &abs, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &abs, &rows, abs_rows.len())
            {
                formula = abs;
                matched = abs_rows;
            }
        }
    }
    // The larger or smaller of two columns, or a column held to a cap
    // (`winning = max(bid_a, bid_b)`, `paid = min(claim, 500)`). Tried even
    // after a match: `winning = bid_a + bid_b - losing` holds as well.
    if !stopped() {
        if let Some((pick, pick_rows)) =
            larger_or_smaller(table, &candidates_cols, target, &rows, config)
        {
            let simpler =
                pick_rows.len() >= matched.len() && pick.complexity() < formula.complexity();
            // With a cap, the rows at the cap match whatever the column: the
            // chance test looks at the others.
            let (checked, held) = match &pick {
                Expr::Binary(op, a, b)
                    if matches!((&**a, &**b), (Expr::Var(_), Expr::Const(_))) =>
                {
                    let (Expr::Var(c), Expr::Const(cap)) = (&**a, &**b) else {
                        unreachable!("checked")
                    };
                    let x = &table.columns[*c];
                    let tolerance = row_tolerance(table, target, config);
                    let off: Vec<usize> = rows
                        .iter()
                        .copied()
                        .filter(|&r| (op.apply(x[r], *cap) - cap).abs() > tolerance(r))
                        .collect();
                    let held = pick_rows
                        .iter()
                        .filter(|r| off.binary_search(r).is_ok())
                        .count();
                    (off, held)
                }
                _ => (rows.clone(), pick_rows.len()),
            };
            if (simpler || more(pick_rows.len(), &pick, matched.len(), &formula))
                && !matches_by_chance(table, target, config, &pick, &checked, held)
            {
                formula = pick;
                matched = pick_rows;
            }
        }
    }
    // A formula held at 0 where it would go below (`over = max(speed -
    // limit, 0)`): searched on the rows above 0, the chance test on them.
    if short(matched.len()) && !stopped() {
        if let Some((clipped, clipped_rows, above)) =
            clipped_at_zero(table, &candidates_cols, target, &rows, config)
        {
            let held = clipped_rows
                .iter()
                .filter(|r| above.binary_search(r).is_ok())
                .count();
            if more(clipped_rows.len(), &clipped, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &clipped, &above, held)
            {
                formula = clipped;
                matched = clipped_rows;
            }
        }
    }
    // Bands of one column: a line that bends at a few break points (tax in
    // bands of income).
    if short(matched.len()) && !stopped() {
        if let Some((banded, banded_rows)) =
            crate::bands::bands(table, &candidates_cols, target, &rows, config)
        {
            if more(banded_rows.len(), &banded, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &banded, &rows, banded_rows.len())
            {
                formula = banded;
                matched = banded_rows;
            }
        }
    }
    // Compounding over a number of periods held in a column (`principal *
    // (1 + rate_pct / 100)^years`).
    if short(matched.len()) && !stopped() {
        if let Some((grown, grown_rows)) =
            compounding(table, &candidates_cols, target, &rows, config)
        {
            if more(grown_rows.len(), &grown, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &grown, &rows, grown_rows.len())
            {
                formula = grown;
                matched = grown_rows;
            }
        }
    }
    // With few inputs, formulas without constants a size or two longer
    // (`sqrt(dx^2 + dy^2)`, `r1 * r2 / (r1 + r2)`), once per column.
    if short(matched.len()) && !stopped() {
        if let Some((longer, longer_rows)) =
            longer_plain(table, &candidates_cols, target, &rows, config)
        {
            if more(longer_rows.len(), &longer, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &longer, &rows, longer_rows.len())
            {
                formula = longer;
                matched = longer_rows;
            }
        }
    }
    // A product of two columns times a line in a third (`units *
    // unit_price * (1 - discount_pct / 100)`): too long for the search.
    if short(matched.len()) && !stopped() {
        if let Some((product, product_rows)) =
            scaled_product(table, &candidates_cols, target, &rows, config)
        {
            if more(product_rows.len(), &product, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &product, &rows, product_rows.len())
            {
                formula = product;
                matched = product_rows;
            }
        }
    }
    // A total split in proportion to weights (`pay_a = rent * room_a /
    // (room_a + room_b)`): too long for the search (#585).
    if short(matched.len()) && !stopped() {
        if let Some((share, share_rows)) =
            proportional_share(table, &candidates_cols, target, &rows, config)
        {
            if more(share_rows.len(), &share, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &share, &rows, share_rows.len())
            {
                formula = share;
                matched = share_rows;
            }
        }
    }
    // A function of such a sum (`sqrt(u^2 + 2 * G * M / r)`), after
    // `abs`, which is the root of a square (`abs(2 * share - 1)`, not
    // `sqrt(1 + 4 * share^2 - 4 * share)`).
    if short(matched.len()) && !stopped() {
        if let Some((function, function_rows)) =
            crate::sums::sparse_function_of_sum(table, &candidates_cols, target, &rows, config)
        {
            if more(function_rows.len(), &function, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &function, &rows, function_rows.len())
            {
                formula = function;
                matched = function_rows;
            }
        }
    }
    // Cosines and sines of an input, a product or a difference in such a
    // sum (`2 * U - 2 * U * cos(k * d)`).
    if short(matched.len()) && !stopped() {
        if let Some((waves, waves_rows)) =
            crate::sums::sparse_waves(table, &candidates_cols, target, &rows, config)
        {
            if more(waves_rows.len(), &waves, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &waves, &rows, waves_rows.len())
            {
                formula = waves;
                matched = waves_rows;
            }
        }
    }
    // Such a sum or quotient times a product of inputs (`m * c^2 / sqrt(1 -
    // v^2 / c^2)`).
    if short(matched.len()) && !stopped() {
        if let Some((scaled, scaled_rows)) =
            crate::sums::sparse_scaled(table, &candidates_cols, target, &rows, config)
        {
            if more(scaled_rows.len(), &scaled, matched.len(), &formula)
                && !matches_by_chance(table, target, config, &scaled, &rows, scaled_rows.len())
            {
                formula = scaled;
                matched = scaled_rows;
            }
        }
    }
    // An input that barely varies may only stand in for a constant
    // (`5.6e-10 * end * minutes * speed_kmh`, `end` a date, #394): the
    // formula without it wins when it holds on nearly as many rows.
    if !from_map && formula.has_vars() {
        let mut left_out: Vec<usize> = Vec::new();
        let mut current = formula.clone();
        // Left out in turn, as another may take its place (`start` for `end`).
        for _ in 0..STAND_IN_ROUNDS {
            let stand_ins = crate::linear::near_constant_inputs(table, &current, target, &matched);
            if stand_ins.is_empty() || stopped() {
                break;
            }
            left_out.extend(stand_ins);
            let without: Vec<usize> = candidates_cols
                .iter()
                .copied()
                .filter(|c| !left_out.contains(c))
                .collect();
            let Some((plain, plain_rows)) = best_formula(table, &without, target, &rows, config)
            else {
                break;
            };
            let lost = matched.len().saturating_sub(plain_rows.len());
            if !plain.has_vars() || lost as f64 > STAND_IN_LOSS * matched.len() as f64 {
                break;
            }
            current = plain.clone();
            if crate::linear::near_constant_inputs(table, &plain, target, &plain_rows).is_empty() {
                formula = plain;
                matched = plain_rows;
                break;
            }
        }
    }
    on_event(ScanEvent::Best {
        target,
        formula: formula.display_with(&table.names).to_string(),
        matched: matched.len(),
        checked: rows.len(),
    });
    let ratio = matched.len() as f64 / rows.len() as f64;
    // A plain sum of columns, with no constant, holds by chance no more
    // when it is long: a row total of 31 days on 25 rows (#582).
    let enough = |f: &Expr, m: &[usize]| {
        f.has_vars() && (m.len() > f.complexity() || plain_sum(f) && m.len() >= MIN_PLAIN_SUM_ROWS)
    };
    // Only when that value holds on a fair share of the rows: otherwise it
    // is just the commonest of many values (18 mpg on 6% of the cars), and
    // searching the rest is a second scan of the column for nothing.
    if !formula.has_vars() && matched.len() as f64 >= MIN_USUAL_SHARE * rows.len() as f64 {
        // The column mostly holds one value (0 on the straight parts of a
        // track, where a curve's cant is undefined): what do the others
        // follow?
        let usual = y_all[matched[0]];
        let others: Vec<usize> = rows
            .iter()
            .copied()
            .filter(|&r| matched.binary_search(&r).is_err())
            .collect();
        if others.len() > MIN_UNUSUAL_ROWS {
            on_event(ScanEvent::SecondFormula {
                target,
                rows: others.len(),
            });
            if let Some((other, other_rows)) =
                best_formula(table, &candidates_cols, target, &others, config)
            {
                near_misses.extend(near_miss(
                    table,
                    target,
                    config,
                    &other,
                    &others,
                    &other_rows,
                    Rejection::OtherValues {
                        usual,
                        rows: matched.len(),
                    },
                ));
            }
        }
    }
    if matched.len() < rows.len() {
        if let Some((f, m)) = tighter_constants(table, target, &formula, &rows, &matched, config) {
            (formula, matched) = (f, m);
        }
    }
    if !enough(&formula, &matched) {
        return None;
    }
    let formula = crate::constants::snap(
        table,
        target,
        formula,
        &matched,
        &row_tolerance(table, target, config),
    );
    // A named or short constant may hold on rows the fitted one missed.
    let matched = {
        let all = matching_rows(
            &formula,
            table,
            &rows,
            y_all,
            &row_tolerance(table, target, config),
        );
        if all.len() > matched.len() {
            all
        } else {
            matched
        }
    };
    let (formula, matched) = shorter_constants(table, target, formula, &rows, matched, config);
    let formula = named_constants(table, target, formula);
    let mut found = derived(table, target, formula, &rows, &matched);
    // A map fitted on two inputs beat every look-alike; its small terms
    // (a tiny rotation) are the rule, not a stand-in.
    let stand_ins = if from_map {
        Vec::new()
    } else {
        crate::linear::near_constant_inputs(table, &found.formula, target, &matched)
    };
    found.near_constant = stand_ins
        .into_iter()
        .map(|c| table.names[c].clone())
        .collect();
    // Rows that break the formula may follow another one: a second tax rate,
    // another product. Look for it when there are enough of them.
    // When the main formula holds on too few rows to share the column with
    // another (see `mixed` and `segmented` below), no second formula can
    // make it accepted: the search would only cost a second scan.
    let can_share = ratio >= MIN_PIECE_SHARE.min(MIN_SEGMENT_SHARE);
    if found.exceptions.len() >= MIN_OTHER_ROWS && config.max_formulas >= 2 && can_share {
        on_event(ScanEvent::SecondFormula {
            target,
            rows: found.exceptions.len(),
        });
        if let Some((other, other_rows)) =
            best_formula(table, &candidates_cols, target, &found.exceptions, config)
        {
            let split = split_rule(table, target, &matched, &other_rows);
            // Without a rule that tells the rows apart, only a formula as
            // simple as the main one is believable.
            let plausible = split.is_some() || other.complexity() <= found.complexity;
            // A second formula that stays within a few units of the column
            // on the main formula's rows too is the same relation fitted
            // again (`0.501 * (V3 + V5)` and `0.497 * (V3 + V5)` on the
            // heights of a terrain grid): the column only follows it
            // approximately, not by two rules.
            let tolerance = row_tolerance(table, target, config);
            let wide = |r: usize| SAME_RELATION_UNITS * tolerance(r);
            let again = matching_rows(&other, table, &matched, y_all, &wide).len() as f64
                >= SAME_RELATION_SHARE * matched.len() as f64;
            // With room for more formulas, this one only needs its share
            // of the rows left: half of them with two formulas in all, a
            // third with three.
            let slots = config.max_formulas - 1;
            if enough(&other, &other_rows)
                && other_rows.len() * (slots + 1) >= found.exceptions.len()
                && plausible
                && !again
            {
                found.other = Some(OtherFormula {
                    formula_text: other.display_with(&table.names).to_string(),
                    formula: other,
                    rows: other_rows,
                    split,
                });
            } else if enough(&other, &other_rows) && !plausible && !again {
                near_misses.extend(near_miss(
                    table,
                    target,
                    config,
                    &other,
                    &found.exceptions,
                    &other_rows,
                    Rejection::NoSplitRule {
                        main: found.formula_text.clone(),
                    },
                ));
            }
        }
        if found.other.is_some() {
            more_formulas(
                table,
                &candidates_cols,
                target,
                config,
                &mut found,
                on_event,
            );
        }
    }
    // A sensor missing on some trains reads 0 there and the real value
    // elsewhere: the main formula then only "explains" the zeros, so say
    // so plainly instead of showing a formula that happens to give 0.
    if found.other.as_ref().is_some_and(|o| o.split.is_some()) {
        if let Some(value) = usual_value(y_all, &matched) {
            let constant = Expr::Const(value);
            let tolerance = row_tolerance(table, target, config);
            let main_rows: Vec<usize> = rows
                .iter()
                .copied()
                .filter(|&r| !found.in_other_formula(r))
                .collect();
            let same = matching_rows(&constant, table, &main_rows, y_all, &tolerance);
            let other = found.other.take();
            let more = std::mem::take(&mut found.more);
            found = derived(table, target, constant, &rows, &same);
            found.other = other;
            found.more = more;
        }
    }
    let covered = found.matched + found.other_formulas().map(|o| o.rows.len()).sum::<usize>();
    let enough_rows =
        |n: usize| n >= MIN_OTHER_ROWS && n as f64 >= MIN_PIECE_SHARE * rows.len() as f64;
    // With few rows, a complicated formula can fit anything: require more
    // matching rows than the formula has parts. Two formulas together must
    // cover as many rows as one would, the main one a fair share of them,
    // and a rule on another column must tell their rows apart.
    let segmented =
        found.other.as_ref().is_some_and(|o| o.split.is_some()) && ratio >= MIN_SEGMENT_SHARE;
    // Without such a rule, every formula must be as simple as the main
    // one (checked when it was found), hold on a fair share of the rows,
    // and not by chance.
    let mixed = found.other.is_some()
        && enough_rows(found.matched)
        && found.other_formulas().all(|o| {
            enough_rows(o.rows.len())
                && !matches_by_chance(table, target, config, &o.formula, &rows, o.rows.len())
        })
        && !matches_by_chance(table, target, config, &found.formula, &rows, found.matched);
    let accepted = ratio >= config.min_match
        || (segmented || mixed) && covered as f64 >= config.min_match * rows.len() as f64;
    if !accepted {
        near_misses.extend(near_miss(
            table,
            target,
            config,
            &found.formula,
            &rows,
            &matched,
            Rejection::Coverage {
                needed: config.min_match,
            },
        ));
        return None;
    }
    if !explains_more_than_the_usual_value(table, target, config, &rows, &found) {
        near_misses.extend(near_miss(
            table,
            target,
            config,
            &formula_of(&found),
            &rows,
            &matched_of(&found, &rows),
            Rejection::UsualValue,
        ));
        return None;
    }
    // Written by another rule than plain rounding (truncated, rounded up,
    // in steps): say so, and keep as exceptions only the rows that break it.
    // An offset of half a unit is how the enumeration fits truncated or
    // rounded-up values: the same formula without it, with the rule, is
    // kept when it explains as many rows.
    Some(with_rounding_rule(table, found, &rows))
}

/// `found` with the rule its values are written by, when one other than
/// plain rounding (truncated, rounded up, in steps, within a margin)
/// explains more of `rows`; only the rows that break it stay exceptions.
pub(crate) fn with_rounding_rule(
    table: &Table,
    found: DerivedColumn,
    rows: &[usize],
) -> DerivedColumn {
    let line = without_fitted_shifts(&found.formula);
    let original = found.clone();
    let ruled = with_a_rule(table, found, rows);
    // A formula that holds only within a margin can come with shifts and a
    // scale near 1 that the fit tuned to the rounding: `1 * (eur /
    // eur_per_usd + 112065) - 112065, within 0.01` is `eur / eur_per_usd,
    // within 0.01` (#487).
    if let Some(x) = line.filter(|_| ruled.within.is_some()) {
        let plain = DerivedColumn {
            formula_text: x.display_with(&table.names).to_string(),
            complexity: x.complexity(),
            formula: x,
            matched: 0,
            rounding: None,
            within: None,
            ..original
        };
        let plain = with_a_rule(table, plain, rows);
        // On as many rows, within no wider a margin.
        let margin = |d: &DerivedColumn| d.within.unwrap_or(f64::INFINITY);
        if plain.within.is_some()
            && plain.matched >= ruled.matched
            && margin(&plain) <= margin(&ruled)
        {
            return plain;
        }
    }
    ruled
}

/// [`with_rounding_rule`] for the formula as it is.
fn with_a_rule(table: &Table, mut found: DerivedColumn, rows: &[usize]) -> DerivedColumn {
    if let Some(plain) = crate::rounding::without_half_unit(table, &found) {
        if let Some((_, rule_rows)) = crate::rounding::find(table, &plain, rows) {
            if rule_rows.len() >= found.matched {
                found = DerivedColumn {
                    matched: 0,
                    ..plain
                };
            }
        }
    }
    if let Some((rule, rule_rows)) = crate::rounding::find(table, &found, rows) {
        if rule_rows.len() > found.matched {
            let set: std::collections::HashSet<usize> = rule_rows.iter().copied().collect();
            found.exceptions = rows.iter().copied().filter(|r| !set.contains(r)).collect();
            found.matched = rule_rows.len();
            found.formula_text = format!("{}, {}", found.formula_text, rule.text);
            if let [crate::rounding::Rule::Within(w)] = rule.rules[..] {
                found.within = Some(w);
            }
            found.rounding = Some(rule);
        }
    }
    found
}

/// Whether `e` holds a number.
fn has_constant(e: &Expr) -> bool {
    match e {
        Expr::Const(_) | Expr::Param(_) => true,
        Expr::Unary(_, a) => has_constant(a),
        Expr::Binary(_, a, b) => has_constant(a) || has_constant(b),
        Expr::Var(_) => false,
    }
}

/// Median error above which a curve for the order of the rows only holds
/// within their rounding: see [`carried_over_instead`].
const ORDER_FIT_ERROR: f64 = 0.05;

/// `found`, or the value of one of its inputs on the previous row when
/// that gives every step (`start_balance = previous end_balance`, #545),
/// a share of a column on the row before (#567) or another link to the
/// rows before for a formula of fitted constants; none for a curve of
/// the order of the rows that only holds within its rounding.
fn carried_over_instead(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    profile: &crate::Profile,
    skip: &[bool],
    found: Option<DerivedColumn>,
) -> Option<DerivedColumn> {
    // A share of a column's total (#592), over a formula with fitted
    // constants or none.
    let fitted = found
        .as_ref()
        .is_none_or(|d| !d.steps && !d.copy && crate::confidence::fitted_constants(&d.formula) > 0);
    if fitted {
        if let Some(s) = crate::steps::share_of_total(table, target) {
            return Some(s);
        }
    }
    let d = found?;
    // The order of the rows (a month 1 to 60) matched by a curve of
    // fitted constants only within its ±0.5 is a coincidence of a
    // measurement that moves steadily along it, not its formula.
    let order = profile
        .columns
        .get(target)
        .is_some_and(|p| p.role == crate::profile::Role::Order);
    if order
        && !d.steps
        && table.decimals.get(target).copied().flatten() == Some(0)
        && crate::confidence::fitted_constants(&d.formula) >= 2
    {
        let y = &table.columns[target];
        let rows: Vec<usize> = (0..table.n_rows()).filter(|&r| y[r].is_finite()).collect();
        if crate::linear::median_error(&d.formula, table, &rows, y) > ORDER_FIT_ERROR {
            return None;
        }
    }
    // A formula with fitted constants may stand for a share of a column
    // on the row before (#567).
    if !d.steps && !d.copy && crate::confidence::fitted_constants(&d.formula) > 0 {
        // Or for a link to the rows before that holds as often, with no
        // constant fitted: `balance = previous balance - principal` for a
        // curve of the month.
        let as_often = |s: &DerivedColumn| s.matched * d.checked >= d.matched * s.checked;
        if let Some(s) = crate::steps::share_of_previous(table, target, config, profile)
            .filter(as_often)
            .or_else(|| {
                crate::steps::explain_by_steps(table, target, config, profile, skip)
                    .filter(|s| as_often(s) && s.exceptions.len() <= d.exceptions.len())
            })
        {
            return Some(s);
        }
    }
    if d.steps || d.copy || !d.exceptions.is_empty() {
        return Some(d);
    }
    // A sum and difference of columns with no constant, as a balance is.
    let identity = linear_coefficients(&d.formula)
        .is_some_and(|c| c.len() >= 2 && c.iter().all(|&(_, w)| w.abs() == 1.0))
        && !has_constant(&d.formula);
    Some(
        crate::steps::carried_over(table, target, config, profile, &d.inputs, identity)
            .unwrap_or(d),
    )
}

/// The columns that hold one value on every row, with it, when that value
/// is worth naming: not a whole number and written with at least two
/// significant digits (`438.71`, `0.21`), as a fixed payment or a rate
/// is. A `2` or `0.5` in a formula is more likely the number itself.
fn constant_columns(table: &Table, target: usize) -> Vec<(usize, f64)> {
    (0..table.columns.len())
        .filter(|&c| c != target && !table.is_category(c) && !table.is_timestamp(c))
        .filter_map(|c| {
            let x = &table.columns[c];
            let &v = x.first()?;
            let named = v.is_finite() && v.fract() != 0.0 && x.iter().all(|&w| w == v) && {
                let text = crate::expr::format_number(v.abs());
                text.chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    .trim_matches('0')
                    .len()
                    >= 2
            };
            named.then_some((c, v))
        })
        .collect()
}

/// The constant column `x` equals, as `Some(1.0)`, or minus it, as
/// `Some(-1.0)`.
fn constant_column_of(constants: &[(usize, f64)], x: f64) -> Option<(usize, f64)> {
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-9 * b.abs();
    constants.iter().find_map(|&(c, v)| {
        if same(x, v) {
            Some((c, 1.0))
        } else if same(x, -v) {
            Some((c, -1.0))
        } else {
            None
        }
    })
}

/// `formula` with each constant that is the value of a constant column
/// written as that column (#545): `principal = payment - interest`, not
/// `438.71 - interest`, when every row's payment is 438.71. The values
/// are the same on every row.
fn named_constants(table: &Table, target: usize, formula: Expr) -> Expr {
    let constants = constant_columns(table, target);
    if constants.is_empty() {
        return formula;
    }
    fn named(e: &Expr, constants: &[(usize, f64)]) -> Expr {
        match e {
            Expr::Const(x) => match constant_column_of(constants, *x) {
                Some((c, 1.0)) => Expr::Var(c),
                Some((c, _)) => Expr::unary(crate::expr::UnaryOp::Neg, Expr::Var(c)),
                None => e.clone(),
            },
            Expr::Unary(op, a) => Expr::unary(*op, named(a, constants)),
            Expr::Binary(op, a, b) => Expr::binary(*op, named(a, constants), named(b, constants)),
            Expr::Var(_) | Expr::Param(_) => e.clone(),
        }
    }
    crate::simplify::canonicalize(&named(&formula, &constants))
}

/// Most a constant may move when it is written shorter: 0.1%.
const SHORTER_CONSTANT_MOVE: f64 = 1e-3;

/// `formula` with each long constant written with fewer significant
/// digits (`1000162` as `1000000`, `0.210004` as `0.21`) when that
/// matches at least as many of `rows`: a constant fitted on a sample takes
/// in its noise, and the data says no more than the short one.
fn shorter_constants(
    table: &Table,
    target: usize,
    mut formula: Expr,
    rows: &[usize],
    mut matched: Vec<usize>,
    config: &ScanConfig,
) -> (Expr, Vec<usize>) {
    fn constants(e: &Expr, out: &mut Vec<f64>) {
        match e {
            Expr::Const(c) => out.push(*c),
            Expr::Unary(_, a) => constants(a, out),
            Expr::Binary(_, a, b) => {
                constants(a, out);
                constants(b, out);
            }
            Expr::Var(_) | Expr::Param(_) => {}
        }
    }
    fn replaced(e: &Expr, from: f64, to: f64) -> Expr {
        match e {
            Expr::Const(c) if *c == from => Expr::Const(to),
            Expr::Unary(op, a) => Expr::unary(*op, replaced(a, from, to)),
            Expr::Binary(op, a, b) => {
                Expr::binary(*op, replaced(a, from, to), replaced(b, from, to))
            }
            _ => e.clone(),
        }
    }
    // Whole numbers are given to within half a unit, which a much shorter
    // constant keeps to as well: `congress = 0.00137 * termstart + 91.5`
    // says less than `0.00136894` (a congress every 730.5 days).
    if table
        .decimals
        .get(target)
        .copied()
        .flatten()
        .is_none_or(|d| d == 0)
    {
        return (formula, matched);
    }
    let mut values = Vec::new();
    constants(&formula, &mut values);
    let tolerance = row_tolerance(table, target, config);
    let y = &table.columns[target];
    // A whole number of many digits may be fitted too (`9997` for 10000).
    let long_whole = |c: f64| {
        c.fract() == 0.0 && c.abs() >= 1000.0 && {
            let mut k = c.abs() as u64;
            while k % 10 == 0 {
                k /= 10;
            }
            k >= 100
        }
    };
    for c in values {
        if c == 0.0 || !c.is_finite() || crate::expr::constant_complexity(c) < 3 && !long_whole(c) {
            continue;
        }
        let magnitude = c.abs().log10().floor() as i32;
        for digits in 1..=3 {
            let scale = 10f64.powi(digits - 1 - magnitude);
            let short = (c * scale).round() / scale;
            if short == c || short == 0.0 || ((short - c) / c).abs() > SHORTER_CONSTANT_MOVE {
                continue;
            }
            let candidate = replaced(&formula, c, short);
            let now = matching_rows(&candidate, table, rows, y, &tolerance);
            if now.len() >= matched.len() {
                (formula, matched) = (candidate, now);
                break;
            }
        }
    }
    (formula, matched)
}

/// The main formula of a derived column.
fn formula_of(d: &DerivedColumn) -> Expr {
    d.formula.clone()
}

/// The rows (among `rows`) a derived column's main formula matches.
fn matched_of(d: &DerivedColumn, rows: &[usize]) -> Vec<usize> {
    let missed: std::collections::HashSet<usize> = d.exceptions.iter().copied().collect();
    rows.iter()
        .copied()
        .filter(|r| !missed.contains(r))
        .collect()
}

/// `formula` as a near miss for `target`, if it is worth showing: it uses
/// other columns, matches at least [`NEAR_MISS_SHARE`] of `rows` and of
/// the rows that differ from the column's most common value, and more of
/// them than it has parts.
fn near_miss(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    formula: &Expr,
    rows: &[usize],
    matched: &[usize],
    reason: Rejection,
) -> Option<NearMiss> {
    if !formula.has_vars()
        || nests_transcendentals(formula)
        || matched.len() <= formula.complexity().max(MIN_UNUSUAL_ROWS)
        || (matched.len() as f64) < NEAR_MISS_SHARE * rows.len() as f64
    {
        return None;
    }
    let matched_set: std::collections::HashSet<usize> = matched.iter().copied().collect();
    let missed: Vec<usize> = rows
        .iter()
        .copied()
        .filter(|r| !matched_set.contains(r))
        .collect();
    if let Some((explained, unusual)) = unusual_rows_explained(table, target, config, rows, &missed)
    {
        if explained <= formula.complexity().max(MIN_UNUSUAL_ROWS)
            || (explained as f64) < NEAR_MISS_SHARE * unusual as f64
        {
            return None;
        }
    }
    if matches_by_chance(table, target, config, formula, rows, matched.len()) {
        return None;
    }
    let holds_when = if missed.is_empty() {
        None
    } else {
        split_rule(
            table,
            target,
            &spread(&missed, NEAR_MISS_SPLIT_ROWS),
            &spread(matched, NEAR_MISS_SPLIT_ROWS),
        )
    };
    let mut inputs = Vec::new();
    collect_vars(formula, &mut inputs);
    inputs.sort_unstable();
    inputs.dedup();
    Some(NearMiss {
        target,
        formula: formula.clone(),
        formula_text: formula.display_with(&table.names).to_string(),
        inputs,
        complexity: formula.complexity(),
        matched: matched.len(),
        checked: rows.len(),
        missed,
        holds_when,
        reason,
    })
}

/// Whether a transcendental function (exp, log, sin, cos) is applied to the
/// result of another one, as in `sin(log(x))`. Such wiggly shapes can follow
/// almost any partial pattern, so as near misses they are curve fitting, not
/// leads (#196).
fn nests_transcendentals(formula: &Expr) -> bool {
    fn walk(e: &Expr, inside: bool) -> bool {
        match e {
            Expr::Unary(op, a) => {
                let t = matches!(
                    op,
                    UnaryOp::Exp | UnaryOp::Log | UnaryOp::Sin | UnaryOp::Cos
                );
                (t && inside) || walk(a, inside || t)
            }
            Expr::Binary(_, a, b) => walk(a, inside) || walk(b, inside),
            _ => false,
        }
    }
    walk(formula, false)
}

/// Whether the formula is right on the rows that differ from the column's
/// most common value. Sensor exports are full of columns that are zero
/// almost everywhere: nearly any formula that gives about zero (with a tiny
/// constant, an exponent near zero) matches most of their rows, so they
/// only count when the other rows match too, and there are enough of them.
fn explains_more_than_the_usual_value(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    rows: &[usize],
    found: &DerivedColumn,
) -> bool {
    let exceptions: Vec<usize> = found
        .exceptions
        .iter()
        .copied()
        .filter(|&r| !found.in_other_formula(r))
        .collect();
    let Some((explained, unusual)) =
        unusual_rows_explained(table, target, config, rows, &exceptions)
    else {
        return true;
    };
    explained > found.complexity.max(MIN_UNUSUAL_ROWS)
        && explained as f64 >= config.min_match * unusual as f64
}

/// Among `rows`, those whose value differs from the column's most common
/// one: how many are not in `exceptions`, and how many there are. `None`
/// when no value is common (more than half of the rows differ from each
/// other), so every row counts.
fn unusual_rows_explained(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    rows: &[usize],
    exceptions: &[usize],
) -> Option<(usize, usize)> {
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    // Each row joins the first value seen within its tolerance. The values
    // seen are also kept in order, so that finding those near a row does
    // not read them all (a column of 500 000 different values).
    let mut counts: Vec<(f64, usize)> = Vec::new();
    let mut sorted: std::collections::BTreeMap<OrderedValue, Vec<usize>> =
        std::collections::BTreeMap::new();
    for &r in rows {
        let t = tolerance(r);
        let (low, high) = (OrderedValue(y[r] - t), OrderedValue(y[r] + t));
        let near = (low <= high)
            .then(|| sorted.range(low..=high))
            .into_iter()
            .flatten()
            .flat_map(|(_, seen)| seen.iter().copied())
            .filter(|&i| (counts[i].0 - y[r]).abs() <= t)
            .min();
        match near {
            Some(i) => counts[i].1 += 1,
            None => {
                sorted
                    .entry(OrderedValue(y[r]))
                    .or_default()
                    .push(counts.len());
                counts.push((y[r], 1));
            }
        }
        if counts.len() > rows.len() / 2 {
            // No value is that common.
            return None;
        }
    }
    let &(usual, _) = counts.iter().max_by_key(|(_, n)| *n)?;
    let unusual: Vec<usize> = rows
        .iter()
        .copied()
        .filter(|&r| (y[r] - usual).abs() > tolerance(r))
        .collect();
    let exceptions: std::collections::HashSet<usize> = exceptions.iter().copied().collect();
    let explained = unusual.iter().filter(|r| !exceptions.contains(r)).count();
    Some((explained, unusual.len()))
}

/// A value ordered by [`f64::total_cmp`], to keep values in a sorted map.
#[derive(Clone, Copy, PartialEq)]
struct OrderedValue(f64);

impl Eq for OrderedValue {}

impl PartialOrd for OrderedValue {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedValue {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Whether a formula would match about as many rows if its values were
/// compared with the column's values of other rows. A formula that gives
/// values in the right range (codes from 163 to 176, say) matches many rows
/// of a column with few values by chance: compared with the values of rows
/// further down, it should match far fewer, unless it is a fluke.
fn matches_by_chance(
    table: &Table,
    target: usize,
    config: &ScanConfig,
    formula: &Expr,
    rows: &[usize],
    matched: usize,
) -> bool {
    let sample = spread(rows, CHANCE_ROWS);
    let n = sample.len();
    if n < 3 {
        return false;
    }
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let mut row_values = vec![0.0; table.columns.len()];
    let read = formula_inputs(formula);
    let predicted: Vec<f64> = sample
        .iter()
        .map(|&r| {
            for &c in &read {
                row_values[c] = table.columns[c][r];
            }
            formula.eval_row(&row_values, &[])
        })
        .collect();
    let by_chance = [n / 3, n / 2, 2 * n / 3]
        .iter()
        .filter(|&&k| k > 0)
        .map(|&k| {
            (0..n)
                .filter(|&i| {
                    let r = sample[(i + k) % n];
                    predicted[i].is_finite() && (predicted[i] - y[r]).abs() <= tolerance(r)
                })
                .count()
        })
        .max()
        .unwrap_or(0);
    // As shares, since the sample may be smaller than the rows checked.
    let actual = matched as f64 / rows.len() as f64;
    by_chance as f64 / n as f64 >= CHANCE_SHARE * actual
}

/// Rows compared in [`matches_by_chance`].
const CHANCE_ROWS: usize = 2000;

/// A near miss that matches at least this share of its matches with the
/// values of other rows is a fluke.
const CHANCE_SHARE: f64 = 0.5;

/// Rows that differ from a column's most common value needed to trust a
/// formula for it.
const MIN_UNUSUAL_ROWS: usize = 5;

/// The value `y` takes on nearly all of `rows` (nine in ten), if any.
fn usual_value(y: &[f64], rows: &[usize]) -> Option<f64> {
    let first = y[*rows.first()?];
    let value = rows
        .iter()
        .map(|&r| y[r])
        .find(|&v| rows.iter().filter(|&&r| y[r] == v).count() * 10 >= rows.len() * 9)
        .unwrap_or(first);
    let count = rows.iter().filter(|&&r| y[r] == value).count();
    (count * 10 >= rows.len() * 9).then_some(value)
}

/// Number of different finite values in `x`, counting up to `limit`.
fn distinct_values(x: &[f64], limit: usize) -> usize {
    let mut seen: Vec<f64> = Vec::with_capacity(limit);
    for &v in x.iter().filter(|v| v.is_finite()) {
        if !seen.contains(&v) {
            seen.push(v);
            if seen.len() >= limit {
                break;
            }
        }
    }
    seen.len()
}

/// Whether the constants of a formula look like real ones. Fits on noisy or
/// unrelated columns end in constants like `2.7e-81` or exponents like
/// `x^4.9e-16` (that is, `x^0`) or `x^86`, which no spreadsheet uses.
fn plausible_constants(e: &Expr) -> bool {
    let ok = |c: f64| c == 0.0 || (1e-12..=1e12).contains(&c.abs());
    match e {
        Expr::Var(_) | Expr::Param(_) => true,
        Expr::Const(c) => ok(*c),
        Expr::Unary(_, a) => plausible_constants(a),
        Expr::Binary(BinaryOp::Pow, a, b) => {
            let exponent_ok = match b.as_ref() {
                Expr::Const(p) => (1e-3..=12.0).contains(&p.abs()),
                other => plausible_constants(other),
            };
            exponent_ok && plausible_constants(a)
        }
        Expr::Binary(_, a, b) => plausible_constants(a) && plausible_constants(b),
    }
}

/// Share of the rows one value must hold before the others are searched
/// for what they follow.
const MIN_USUAL_SHARE: f64 = 0.3;

/// Rows needed to look for a second formula among the rows that break the
/// first one.
const MIN_OTHER_ROWS: usize = 4;
/// Without a rule on another column that tells them apart, each formula of
/// a column that follows several must hold on at least this share of rows.
const MIN_PIECE_SHARE: f64 = 0.1;

/// Share of rows the main formula must match when two formulas share a
/// column.
const MIN_SEGMENT_SHARE: f64 = 0.25;

/// The formula that matches most of `rows`, searched robustly, with the
/// rows (among `rows`) it matches.
fn best_formula(
    table: &Table,
    candidates_cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    let y_all = &table.columns[target];
    let rows = rows.to_vec();
    let tolerance = row_tolerance(table, target, config);

    // Search on a few disjoint-ish subsets, so a handful of bad rows cannot
    // spoil every attempt; then once more on the rows the best formula fits.
    let mut best: Option<(Expr, Vec<usize>)> = None;
    let shapes = std::cell::RefCell::new(Vec::<Expr>::new());
    // Whether a formula gives exactly the values of the rows it matches.
    // Between formulas that match the same rows, an exact one is the rule
    // and one that only stays within rounding (`0.0097 * service` for
    // `service div 100`) an approximation of it, however short.
    let exact = |formula: &Expr, matched: &[usize]| {
        let zero = |_: usize| 0.0;
        matching_rows(formula, table, matched, y_all, &zero).len() == matched.len()
    };
    // A row number (0, 1, 2…) holds no information of its own: only an
    // exact rule (`1 + column1 div 3`) can link it to other columns, not a
    // formula that stays within rounding of it.
    let present: Vec<usize> = (0..y_all.len()).filter(|&r| y_all[r].is_finite()).collect();
    let row_number = evenly_spaced(y_all, &present);
    let consider = |formula: Expr, best: &mut Option<(Expr, Vec<usize>)>| {
        if !plausible_constants(&formula) {
            return;
        }
        let shape = parametrize(&formula);
        if (1..=MAX_SHAPE_PARAMS).contains(&shape.num_params()) {
            let mut shapes = shapes.borrow_mut();
            if !shapes.contains(&shape) {
                shapes.push(shape);
            }
        }
        let matched = matching_rows(&formula, table, &rows, y_all, &tolerance);
        // A constant fitted on a subset takes in its noise (`9999 *
        // weight_kg / height_cm^2`, two rows off): the shorter one it
        // stands for may hold on more rows.
        let (formula, matched) = if matched.len() < rows.len() {
            shorter_constants(table, target, formula, &rows, matched, config)
        } else {
            (formula, matched)
        };
        if !matched.is_empty()
            && !exact(&formula, &matched)
            && (row_number
                || few_values_for(&formula, y_all, &matched)
                || wiggly(&formula) && few_levels(y_all, &matched))
        {
            return;
        }
        let better = match best {
            None => true,
            Some((f, m)) => {
                matched.len() > m.len()
                    || matched.len() == m.len() && {
                        let (new_exact, old_exact) = (exact(&formula, &matched), exact(f, m));
                        // A plain difference of columns (`vat = gross - net`)
                        // only restates the sum of another column (`gross =
                        // net + vat`): a formula of fewer of them that holds
                        // on as many rows (`vat = 0.21 * net`) says more.
                        let restates = |a: &Expr, b: &Expr| {
                            restates_a_sum(a)
                                && b.vars().len() < a.vars().len()
                                && short_constants(b)
                        };
                        restates(f, &formula)
                            || !restates(&formula, f)
                                && (new_exact && !old_exact
                                    || new_exact == old_exact
                                        && formula.complexity() < f.complexity())
                    }
            }
        };
        if better {
            *best = Some((formula, matched));
        }
    };

    // Subsets that share most of their rows (a table not much larger than
    // one subset) give the same search again: one per `subset_rows` rows.
    let rounds = (rows.len() / config.subset_rows.max(1)).clamp(1, 3);
    for subset in subsets(&rows, config.subset_rows, rounds) {
        for formula in search_rows(table, candidates_cols, target, &subset, config) {
            consider(formula, &mut best);
        }
    }
    // A few wrong rows can spoil every subset of a small table. Unless a
    // formula already fits every row, also try small samples, which are
    // likely to miss the wrong rows.
    if config.small_samples > 0
        && best.as_ref().is_none_or(|(_, m)| m.len() < rows.len())
        && rows.len() >= 2 * SMALL_SUBSET
        && !config.search.stop.is_stopped()
    {
        // On eight rows, a constant fitted inside a formula fits nearly
        // anything, and fitting one for every formula was most of the cost
        // of a scan. Formulas without inner constants, with their best
        // scale and offset, are still tried; the shapes with inner
        // constants found on the larger subsets are refitted on tiny
        // samples below (#75).
        let mut small = config.clone();
        small.search.max_params = 0;
        for subset in samples(&rows, SMALL_SUBSET, config.small_samples) {
            for formula in search_rows(table, candidates_cols, target, &subset, &small) {
                consider(formula, &mut best);
            }
        }
    }
    // Codes and numbers built with whole-number arithmetic (`line = circuit
    // div 100`, `coach = 7250 + (train + 3) div 4`) are out of reach of the
    // search, whose fitted constants need smooth functions.
    // A formula like `0.25 * train + 7250.33` can stay within rounding of
    // such a column on every row; an integer formula that gives the exact
    // values of as many rows is the real rule, and wins over it.
    if best
        .as_ref()
        .is_none_or(|(f, m)| m.len() < rows.len() || !exact(f, m))
        && !config.search.stop.is_stopped()
    {
        let ops = &config.integer_ops;
        for formula in integer_formulas(table, candidates_cols, target, &rows, ops) {
            consider(formula, &mut best);
        }
        if ops.contains(&BinaryOp::IntDiv) {
            for formula in step_formulas(table, candidates_cols, target, &rows) {
                consider(formula, &mut best);
            }
        }
    }
    // Rows of two kinds (two tax rates) spoil every sample of a few rows, but
    // the shapes found still fit: refit their constants on tiny samples.
    if best
        .as_ref()
        .is_none_or(|(_, m)| (m.len() as f64) < config.min_match * rows.len() as f64)
    {
        let mut shapes = shapes.take();
        shapes.sort_by_key(Expr::complexity);
        shapes.truncate(MAX_SHAPES);
        for shape in &shapes {
            let size = shape.num_params() + 1;
            if let Some((formula, _)) =
                robust_constants(table, target, shape, &rows, &tolerance, size, TINY_SAMPLES)
            {
                consider(formula, &mut best);
            }
        }
    }
    // A formula too long for one search may be put together from smaller
    // ones (symmetries, separable pieces), searched on a spread of the rows.
    // Like the long sums, only on a column given to many digits: one known
    // to a few can't tell such pieces from a fit to its rounding.
    if config.search.decompose
        && candidates_cols.len() >= 2
        && rows.len() >= crate::decompose::MIN_ROWS
        && best
            .as_ref()
            .is_none_or(|(_, m)| (m.len() as f64) < config.min_match * rows.len() as f64)
        && crate::sums::given_precisely(table, target, &spread(&rows, DECOMPOSE_ROWS), config)
    {
        let spread_rows = spread(&rows, DECOMPOSE_ROWS);
        let x: Vec<Vec<f64>> = candidates_cols
            .iter()
            .map(|&c| spread_rows.iter().map(|&r| table.columns[c][r]).collect())
            .collect();
        let y: Vec<f64> = spread_rows.iter().map(|&r| y_all[r]).collect();
        if x.iter()
            .chain([&y])
            .all(|c| c.iter().all(|v| v.is_finite()))
        {
            for c in crate::search::decompose_search(&x, &y, &config.search) {
                consider(remap_vars(&c.expr, candidates_cols), &mut best);
            }
        }
    }
    // A plain difference of columns (`vat = gross - net`) hides any
    // formula of fewer of them that is only within rounding (`vat = 0.21 *
    // net`): search again without each column of it in turn.
    if let Some((f, _)) = best.as_ref().filter(|(f, _)| restates_a_sum(f)) {
        let used = f.vars();
        for &left_out in &used {
            if config.search.stop.is_stopped() {
                break;
            }
            let fewer: Vec<usize> = candidates_cols
                .iter()
                .copied()
                .filter(|&c| c != left_out)
                .collect();
            if fewer.is_empty() {
                continue;
            }
            for subset in subsets(&rows, config.subset_rows, 1) {
                for formula in search_rows(table, &fewer, target, &subset, config) {
                    consider(formula, &mut best);
                }
            }
        }
    }
    let (_, inliers) = best.clone()?;
    if inliers.len() >= 3 && inliers.len() < rows.len() {
        let refined = spread(&inliers, config.subset_rows);
        for formula in search_rows(table, candidates_cols, target, &refined, config) {
            consider(formula, &mut best);
        }
    }

    best
}

/// Rows used to split a formula into smaller searches.
const DECOMPOSE_ROWS: usize = 500;

/// Shapes (formulas with their constants as parameters) refitted on tiny
/// samples when no formula matches enough rows.
const MAX_SHAPES: usize = 12;
/// Shapes with more constants than this are not refitted.
const MAX_SHAPE_PARAMS: usize = 3;
/// Tiny samples tried for each shape.
const TINY_SAMPLES: usize = 24;

/// The formula with its constants turned into parameters, except exponents
/// and small whole numbers (`x^2`, `2 * pi`), which define the shape.
pub(crate) fn parametrize(e: &Expr) -> Expr {
    fn go(e: &Expr) -> Expr {
        match e {
            Expr::Const(c) if c.fract() != 0.0 || c.abs() > 10.0 => Expr::Param(0),
            Expr::Var(_) | Expr::Const(_) | Expr::Param(_) => e.clone(),
            Expr::Unary(op, a) => Expr::unary(*op, go(a)),
            Expr::Binary(BinaryOp::Pow, a, b) => Expr::binary(BinaryOp::Pow, go(a), (**b).clone()),
            Expr::Binary(op, a, b) => Expr::binary(*op, go(a), go(b)),
        }
    }
    go(e).number_params()
}

/// Checks how well a given formula computes column `target`.
///
/// `formula` refers to table columns with `Expr::Var(i)`, for example as
/// returned by [`crate::parse::parse_expr`] with the table's column names.
/// Rows with a missing value in the target or in a column the formula uses
/// are not checked. Unlike [`explain_column`], the result is returned even
/// when few rows match, so callers can show where a hypothesis fails.
///
/// ```
/// use regrex_core::{check_formula, parse::parse_expr, ScanConfig, Table};
///
/// let table = Table {
///     names: vec!["net".into(), "vat".into()],
///     columns: vec![vec![10.0, 20.0, 30.0], vec![2.1, 4.2, 3.0]],
///     decimals: vec![Some(2), Some(2)],
///     units: vec![None, None],
///     ..Table::default()
/// };
/// let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
/// let formula = parse_expr("0.21 * net", &names).unwrap();
/// let check = check_formula(&table, 1, &formula, &ScanConfig::default());
/// assert_eq!((check.matched, check.checked), (2, 3));
/// assert_eq!(check.exceptions, vec![2]);
/// ```
pub fn check_formula(
    table: &Table,
    target: usize,
    formula: &Expr,
    config: &ScanConfig,
) -> DerivedColumn {
    let mut used = Vec::new();
    collect_vars(formula, &mut used);
    let y_all = &table.columns[target];
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| y_all[r].is_finite() && used.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    let tolerance = row_tolerance(table, target, config);
    let matched = matching_rows(formula, table, &rows, y_all, &tolerance);
    derived(table, target, formula.clone(), &rows, &matched)
}

/// Fits the constants of a formula shape, such as `a * net` or
/// `a * x^b + c` (see [`crate::parse::parse_template`]), to column `target`.
///
/// Like the scan, the fit is robust to a few wrong rows: constants are
/// fitted on all rows and on small samples, the fit that matches most rows
/// wins and is refined on the rows it matches, and constants are rounded to
/// simple values (`0.21`, `0.5`, `π`) when that matches as many rows. The
/// result is returned even when few rows match, like [`check_formula`].
/// Returns `None` when the constants cannot be fitted at all.
///
/// ```
/// use regrex_core::{fit_shape, parse::parse_template, ScanConfig, Table};
///
/// let table = Table {
///     names: vec!["net".into(), "vat".into()],
///     columns: vec![vec![10.0, 20.0, 30.0, 40.0], vec![2.1, 4.2, 6.3, 8.4]],
///     decimals: vec![Some(2), Some(2)],
///     units: vec![None, None],
///     ..Table::default()
/// };
/// let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
/// let (shape, _) = parse_template("rate * net", &names).unwrap();
/// let fit = fit_shape(&table, 1, &shape, &ScanConfig::default()).unwrap();
/// assert_eq!(fit.formula.display_with(&table.names).to_string(), "0.21 * net");
/// assert_eq!(fit.matched, 4);
/// ```
pub fn fit_shape(
    table: &Table,
    target: usize,
    shape: &Expr,
    config: &ScanConfig,
) -> Option<DerivedColumn> {
    let n_params = shape.num_params();
    if n_params == 0 {
        return Some(check_formula(table, target, shape, config));
    }
    let mut used = Vec::new();
    collect_vars(shape, &mut used);
    let y_all = &table.columns[target];
    let rows: Vec<usize> = (0..table.n_rows())
        .filter(|&r| y_all[r].is_finite() && used.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    if rows.len() < n_params {
        return None;
    }
    let tolerance = row_tolerance(table, target, config);
    let sample_size = SMALL_SUBSET.max(2 * n_params + 2);
    let mut best = robust_constants(
        table,
        target,
        shape,
        &rows,
        &tolerance,
        sample_size,
        config.small_samples.max(4),
    );
    // Rows of two kinds (two tax rates) spoil almost every sample of a few
    // rows: refit on tiny samples, as the scan does, and keep the better fit.
    let enough = |m: usize| m as f64 >= config.min_match * rows.len() as f64;
    if best.as_ref().is_none_or(|(_, m)| !enough(m.len())) {
        let tiny = robust_constants(
            table,
            target,
            shape,
            &rows,
            &tolerance,
            n_params + 1,
            TINY_SAMPLES,
        );
        if let Some((f, m)) = tiny {
            if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
                best = Some((f, m));
            }
        }
    }
    let (formula, matched_rows) = best?;
    Some(derived(table, target, formula, &rows, &matched_rows))
}

/// Fits the parameters of `shape` to `rows` robustly: on all of them and on
/// `n_samples` random samples of `sample_size` rows; the fit that matches
/// most rows wins, is refined on the rows it matches and has its constants
/// rounded to simple values when that matches as many rows.
fn robust_constants(
    table: &Table,
    target: usize,
    shape: &Expr,
    rows: &[usize],
    tolerance: &dyn Fn(usize) -> f64,
    sample_size: usize,
    n_samples: usize,
) -> Option<(Expr, Vec<usize>)> {
    let n_params = shape.num_params();
    let y_all = &table.columns[target];
    let opts = crate::fit::FitOptions::default();
    // Only the columns the shape reads are copied for a subset.
    let read = formula_inputs(shape);
    let fit_on = |subset: &[usize]| -> Option<Vec<f64>> {
        let columns: Vec<Vec<f64>> = (0..table.columns.len())
            .map(|c| match read.binary_search(&c) {
                Ok(_) => subset.iter().map(|&r| table.columns[c][r]).collect(),
                Err(_) => Vec::new(),
            })
            .collect();
        let y: Vec<f64> = subset.iter().map(|&r| y_all[r]).collect();
        crate::fit::fit_params(shape, &columns, &y, &opts).map(|(p, _)| p)
    };
    // The rows matched, when there are at least `need` of them: a fit that
    // misses too many rows to win stops being counted (500 000 rows).
    let score_from = |params: &[f64], need: usize| -> Option<usize> {
        count_matching(
            &shape.substitute_params(params),
            table,
            rows,
            y_all,
            &tolerance,
            need,
        )
    };

    let mut attempts = vec![spread(rows, 400)];
    if rows.len() >= 2 * sample_size {
        attempts.extend(samples(rows, sample_size, n_samples));
    }
    // On very many rows, the fits are compared on a spread of them, and
    // only the best one is counted on all (a fast look at 500 000 rows).
    let judged: Vec<usize> = if rows.len() > SAMPLED_SCORE_ROWS {
        spread(rows, SCORE_SAMPLE_ROWS)
    } else {
        Vec::new()
    };
    let mut best: Option<(Vec<f64>, usize)> = None;
    for subset in &attempts {
        if let Some(p) = fit_on(subset) {
            let need = best.as_ref().map_or(0, |(_, bm)| bm + 1);
            let m = if judged.is_empty() {
                score_from(&p, need)
            } else {
                let f = shape.substitute_params(&p);
                count_matching(&f, table, &judged, y_all, &tolerance, need)
            };
            if let Some(m) = m {
                best = Some((p, m));
            }
        }
    }
    let (mut params, mut matched) = best?;
    if !judged.is_empty() {
        matched = score_from(&params, 0)?;
    }
    // Refine on the rows the best fit matches, which are free of wrong rows.
    let inliers = matching_rows(
        &shape.substitute_params(&params),
        table,
        rows,
        y_all,
        &tolerance,
    );
    if inliers.len() > n_params && inliers.len() < rows.len() {
        if let Some(p) = fit_on(&spread(&inliers, 400)) {
            if let Some(m) = score_from(&p, matched) {
                (params, matched) = (p, m);
            }
        }
    }
    // Round each constant to the simplest value that matches as many rows.
    for i in 0..n_params {
        for nice in crate::fit::nice_values(params[i]) {
            let mut p = params.clone();
            p[i] = nice;
            if let Some(m) = score_from(&p, matched) {
                (params, matched) = (p, m);
                break;
            }
        }
    }
    let formula = shape.substitute_params(&params);
    let matched_rows = matching_rows(&formula, table, rows, y_all, tolerance);
    Some((formula, matched_rows))
}

/// Explains why `row` breaks the formula of `derived`: see
/// [`crate::diagnose::diagnose`]. Mistakes are checked with the same
/// tolerance as the scan.
///
/// `all` are the derived columns of the whole scan (it may be empty). When
/// the row breaks several of them because of one wrong cell, the other
/// columns are diagnosed as [`MistakeKind::OtherCell`]: a wrong total also
/// breaks `net = total - vat`, but only the total needs fixing.
///
/// [`MistakeKind::OtherCell`]: crate::diagnose::MistakeKind::OtherCell
pub fn diagnose_exception(
    table: &Table,
    derived: &DerivedColumn,
    all: &[DerivedColumn],
    row: usize,
    config: &ScanConfig,
) -> Vec<crate::diagnose::Diagnosis> {
    use crate::diagnose::{Diagnosis, MistakeKind};
    let values: Vec<f64> = table.columns.iter().map(|c| c[row]).collect();
    let broken: Vec<&DerivedColumn> = all
        .iter()
        .filter(|d| d.exceptions.binary_search(&row).is_ok())
        .collect();
    if broken.len() >= 2 {
        if let Some(culprit) = culprit(table, &broken, all, &values, row, config) {
            if culprit != derived.target {
                return vec![Diagnosis {
                    kind: MistakeKind::OtherCell,
                    description: format!(
                        "the {} in this row looks wrong, it breaks its own formula too",
                        table.names[culprit]
                    ),
                    formula: None,
                }];
            }
        }
    }
    let tolerance = row_tolerance(table, derived.target, config)(row);
    let decimals = table.decimals.get(derived.target).copied().flatten();
    crate::diagnose::diagnose(
        &derived.formula,
        &table.names,
        &values,
        values[derived.target],
        tolerance,
        decimals,
    )
}

/// The one cell of `row` that, set to the value its own formula gives,
/// makes every formula in `all` hold again (or at least those that held, and
/// those in `broken`).
fn culprit(
    table: &Table,
    broken: &[&DerivedColumn],
    all: &[DerivedColumn],
    values: &[f64],
    row: usize,
    config: &ScanConfig,
) -> Option<usize> {
    let mut found = None;
    for candidate in broken {
        let mut fixed = values.to_vec();
        fixed[candidate.target] = candidate.formula.eval_row(values, &[]);
        let holds = |d: &DerivedColumn, row_values: &[f64]| {
            let v = d.formula.eval_row(row_values, &[]);
            (v - row_values[d.target]).abs() <= row_tolerance(table, d.target, config)(row)
        };
        // Formulas with missing values in this row are not checked.
        let all_hold = all
            .iter()
            .filter(|d| holds(d, values) || broken.iter().any(|b| b.target == d.target))
            .all(|d| holds(d, &fixed));
        if all_hold {
            if found.is_some() {
                return None; // ambiguous
            }
            found = Some(candidate.target);
        }
    }
    found
}

/// How far a row of column `target` may be from a formula's value and still
/// match: half a unit in the last written decimal, or a small relative error
/// (except for dates and times).
pub(crate) fn row_tolerance<'a>(
    table: &'a Table,
    target: usize,
    config: &'a ScanConfig,
) -> impl Fn(usize) -> f64 + 'a {
    let rounding = table
        .decimals
        .get(target)
        .copied()
        .flatten()
        .map_or(0.0, |d| {
            // Half a unit of the last digit, a hair more to absorb floating
            // point error. Except for whole numbers, where a formula off by
            // exactly 0.5 (`x + 0.5` "matching" both `x` and `x + 1`) is a
            // fluke, not rounding.
            let slack = if d == 0 { 0.999_999 } else { 1.000_001 };
            0.5 * 10f64.powi(-(d as i32)) * slack
        });
    let relative = if table.is_timestamp(target) {
        0.0
    } else {
        config.rel_tolerance
    };
    // Far from zero, the relative error is taken of the column's range:
    // coordinates near 4 580 000 m spread over 15 km are not right within
    // 4.6 m, which any formula of the other coordinate gets.
    let (lo, hi) = table.columns[target]
        .iter()
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    let range = if hi > lo { hi - lo } else { f64::INFINITY };
    move |r: usize| {
        let y = table.columns[target][r];
        rounding.max(relative * y.abs().min(range)).max(1e-12)
    }
}

fn derived(
    table: &Table,
    target: usize,
    formula: Expr,
    rows: &[usize],
    matched: &[usize],
) -> DerivedColumn {
    let matched_set: std::collections::HashSet<usize> = matched.iter().copied().collect();
    let exceptions = rows
        .iter()
        .copied()
        .filter(|r| !matched_set.contains(r))
        .collect();
    let mut inputs = Vec::new();
    collect_vars(&formula, &mut inputs);
    inputs.sort_unstable();
    inputs.dedup();
    DerivedColumn {
        target,
        formula_text: formula.display_with(&table.names).to_string(),
        complexity: formula.complexity(),
        formula,
        inputs,
        matched: matched.len(),
        checked: rows.len(),
        exceptions,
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

/// A second formula within this many units of the column's rounding on
/// [`SAME_RELATION_SHARE`] of the main formula's rows is the same relation
/// as the main one, not a rule of its own.
const SAME_RELATION_UNITS: f64 = 4.0;
const SAME_RELATION_SHARE: f64 = 0.8;

/// Columns with more different values than this are not treated as
/// categories by split rules.
const MAX_CATEGORIES: usize = 12;

/// The same for columns of text categories, whose labels name the rule.
const MAX_TEXT_CATEGORIES: usize = 50;

/// Minimum share of rows a split rule must classify correctly.
const MIN_SPLIT_ACCURACY: f64 = 0.95;

/// The simplest rule on a column other than `target` that tells the rows of
/// `other` apart from the rows of `main`.
/// After the main formula and `other`, a third formula for the rows that
/// follow neither, a fourth, up to [`ScanConfig::max_formulas`]: each as
/// simple as the main one, and on its share of the rows left.
fn more_formulas(
    table: &Table,
    candidates_cols: &[usize],
    target: usize,
    config: &ScanConfig,
    found: &mut DerivedColumn,
    on_event: &dyn Fn(ScanEvent),
) {
    while 2 + found.more.len() < config.max_formulas {
        let left: Vec<usize> = found
            .exceptions
            .iter()
            .copied()
            .filter(|&r| !found.in_other_formula(r))
            .collect();
        if left.len() < MIN_OTHER_ROWS {
            return;
        }
        on_event(ScanEvent::SecondFormula {
            target,
            rows: left.len(),
        });
        let Some((formula, rows)) = best_formula(table, candidates_cols, target, &left, config)
        else {
            return;
        };
        let slots = config.max_formulas - 2 - found.more.len();
        if !formula.has_vars()
            || rows.len() <= formula.complexity()
            || formula.complexity() > found.complexity
            || rows.len() * (slots + 1) < left.len()
        {
            return;
        }
        found.more.push(OtherFormula {
            formula_text: formula.display_with(&table.names).to_string(),
            formula,
            rows,
            split: None,
        });
    }
}

fn split_rule(table: &Table, target: usize, main: &[usize], other: &[usize]) -> Option<Split> {
    let total = (main.len() + other.len()) as f64;
    // With hundreds of columns, some column tells a dozen rows apart from
    // the rest by chance with a mistake or two, so mistakes are also limited
    // to a tenth of the rows the rule picks out.
    let max_errors = (other.len() / 10) as f64;
    let mut best: Option<Split> = None;
    let mut consider = |split: Split| {
        let errors = ((1.0 - split.accuracy) * total).round();
        if split.accuracy >= MIN_SPLIT_ACCURACY
            && errors <= max_errors
            && best.as_ref().is_none_or(|b| split.accuracy > b.accuracy)
        {
            best = Some(split);
        }
    };
    for (c, values) in table.columns.iter().enumerate() {
        if c == target {
            continue;
        }
        let a: Vec<f64> = main
            .iter()
            .map(|&r| values[r])
            .filter(|v| v.is_finite())
            .collect();
        let b: Vec<f64> = other
            .iter()
            .map(|&r| values[r])
            .filter(|v| v.is_finite())
            .collect();
        if a.is_empty() || b.is_empty() {
            continue;
        }
        let category = table.is_category(c);
        let correct = |is_other: &dyn Fn(f64) -> bool| {
            let hits = a.iter().filter(|&&v| !is_other(v)).count()
                + b.iter().filter(|&&v| is_other(v)).count();
            hits as f64 / total
        };
        // Thresholds, on numbers only: a category's numbers have no order.
        if !category {
            // Between the largest and smallest values of the groups.
            let (a_min, a_max) = min_max(&a);
            let (b_min, b_max) = min_max(&b);
            if b_max < a_min {
                consider(Split {
                    column: c,
                    condition: Condition::AtMost(b_max),
                    accuracy: correct(&|v| v <= b_max),
                    labels: Vec::new(),
                });
            } else if b_min > a_max {
                consider(Split {
                    column: c,
                    condition: Condition::AtLeast(b_min),
                    accuracy: correct(&|v| v >= b_min),
                    labels: Vec::new(),
                });
            } else {
                // Overlapping ranges: the best cut among the values of `other`.
                // The rows on each side of a cut are counted in the sorted
                // values, not by reading them all for every cut.
                let (mut sa, mut sb) = (a.clone(), b.clone());
                sa.sort_by(f64::total_cmp);
                sb.sort_by(f64::total_cmp);
                let at_most = |s: &[f64], t: f64| s.partition_point(|&v| v <= t);
                let below = |s: &[f64], t: f64| s.partition_point(|&v| v < t);
                for &t in &b {
                    let hits = (sa.len() - at_most(&sa, t)) + at_most(&sb, t);
                    consider(Split {
                        column: c,
                        condition: Condition::AtMost(t),
                        accuracy: hits as f64 / total,
                        labels: Vec::new(),
                    });
                    let hits = below(&sa, t) + (sb.len() - below(&sb, t));
                    consider(Split {
                        column: c,
                        condition: Condition::AtLeast(t),
                        accuracy: hits as f64 / total,
                        labels: Vec::new(),
                    });
                }
            }
        }
        // Categories: the values of `other`, when there are few of them, in
        // a column of categories (few different values overall), not
        // measurements that happen to repeat.
        let mut cats: Vec<f64> = b.clone();
        cats.sort_by(f64::total_cmp);
        cats.dedup();
        // Text categories may have more labels than numeric codes.
        let max_values = if category {
            MAX_TEXT_CATEGORIES
        } else {
            MAX_CATEGORIES
        };
        if cats.len() <= 3
            && cats.len() < b.len()
            && distinct_values(values, max_values + 1) <= max_values
        {
            let accuracy = correct(&|v| cats.contains(&v));
            let labels = cats
                .iter()
                .filter_map(|&v| table.label(c, v).map(str::to_string))
                .collect();
            consider(Split {
                column: c,
                condition: Condition::OneOf(cats),
                accuracy,
                labels,
            });
        }
    }
    best
}

fn min_max(values: &[f64]) -> (f64, f64) {
    values
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        })
}

/// Runs a search for `target` on the given rows. The returned formulas use
/// table column indices.
fn search_rows(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Vec<Expr> {
    let x: Vec<Vec<f64>> = inputs
        .iter()
        .map(|&c| rows.iter().map(|&r| table.columns[c][r]).collect())
        .collect();
    let y: Vec<f64> = rows.iter().map(|&r| table.columns[target][r]).collect();
    // Use units only when every column involved has one.
    let input_units: Option<Vec<_>> = inputs
        .iter()
        .map(|&c| table.unit(c).map(|u| u.dim))
        .collect();
    let mut search_config = config.search.clone();
    // Splitting into smaller searches is tried once per column, on more
    // rows, by `best_formula`.
    search_config.decompose = false;
    if let (Some(dims), Some(target_unit)) = (input_units, table.unit(target)) {
        search_config.input_dims = Some(dims);
        search_config.target_dim = Some(target_unit.dim);
    }
    let Ok(mut results) = search(&x, &y, &search_config) else {
        return Vec::new();
    };
    // On a small table each search is cheap, and an exact formula one step
    // from what the enumeration reaches (`unit_price * (qty - qty *
    // discount)` from `unit_price * (qty - discount)`) is worth the local
    // search. Only plain exact ones: on a few rows, its longer fits, and
    // functions with fitted constants (`0.1 * (net - sin(net) / (net *
    // (net - 203)))`), are flukes.
    // Only when the first search came near: on a table without formulas
    // the second search doubled the time for nothing.
    let near = results.iter().any(|c| c.nmse <= LOCAL_SEARCH_NEAR);
    if table.n_rows() <= LOCAL_SEARCH_ROWS && near && !results.iter().any(|c| c.exact) {
        search_config.local_search = true;
        if let Ok(more) = search(&x, &y, &search_config) {
            results.extend(more.into_iter().filter(|c| {
                c.exact && short_constants(&c.expr) && !crate::search::has_smooth_function(&c.expr)
            }));
        }
    }
    results
        .into_iter()
        .map(|c| remap_vars(&c.expr, inputs))
        .collect()
}

/// Inputs up to which [`best_formula`] also searches longer formulas
/// without constants.
const LONGER_PLAIN_INPUTS: usize = 2;
/// Their largest size.
const LONGER_PLAIN_SIZE: usize = 7;
/// Only in tables of at most this many columns: in wider ones a column
/// left unexplained is mostly a given one, and the search a waste.
const LONGER_PLAIN_COLUMNS: usize = 3;
/// Tables of up to this many columns try pairs of the first
/// [`LONGER_PLAIN_PAIRS_OF`] candidates.
const LONGER_PLAIN_WIDE: usize = 8;
const LONGER_PLAIN_PAIRS_OF: usize = 3;

/// Rows up to which the scan's searches also try the local search.
const LOCAL_SEARCH_ROWS: usize = 100;

/// How near (share of the target's variance left) the first search must
/// come for the local search to be worth a second one.
const LOCAL_SEARCH_NEAR: f64 = 0.05;

/// Rows a column needs to be taken for a row number.
const MIN_ROW_NUMBERS: usize = 20;

/// Whether the values of `y` in `rows` go up or down by the same step
/// from each row to the next, as a row number does.
fn evenly_spaced(y: &[f64], rows: &[usize]) -> bool {
    if rows.len() < MIN_ROW_NUMBERS {
        return false;
    }
    // The step that most rows follow, exactly: a few wrong cells (typed
    // over) don't make a row number an ordinary column, but rounded values
    // such as `0.21 * net` to cents don't step by exactly the same amount.
    let steps: Vec<f64> = rows.windows(2).map(|w| y[w[1]] - y[w[0]]).collect();
    let mut sorted = steps.clone();
    sorted.sort_by(f64::total_cmp);
    let step = sorted[sorted.len() / 2];
    if step == 0.0 || !step.is_finite() {
        return false;
    }
    let following = steps.iter().filter(|&&s| s == step).count();
    following as f64 >= ROW_NUMBER_SHARE * steps.len() as f64
}

/// Share of the steps from one row to the next that must be the same for a
/// column to count as a row number.
const ROW_NUMBER_SHARE: f64 = 0.95;

/// Whether the rows `formula` matches take too few values for its fitted
/// constants to be believed: with three values (1, 15 and 30 minutes),
/// two or three constants can stay within rounding of them by chance, as
/// `time = 44.25 - 43.5 * (id - 0.3334 * column1)` does.
fn few_values_for(formula: &Expr, y: &[f64], matched: &[usize]) -> bool {
    let constants = fitted_constants(formula);
    constants > 0 && distinct_values_in(y, matched, 2 * constants + 2) <= 2 * constants + 1
}

/// Whether the rows hold a handful of values, as a bucket or a rank does
/// (1 to 5): a wiggly `cos(-221 / log(income))` can stay within rounding of
/// such steps on most rows without any law behind it.
fn few_levels(y: &[f64], matched: &[usize]) -> bool {
    distinct_values_in(y, matched, FEW_LEVELS + 1) <= FEW_LEVELS
}

/// Whether the formula waves (a sine or cosine) or nests one transcendental
/// function in another: shapes that bend to follow steps.
fn wiggly(formula: &Expr) -> bool {
    fn waves(e: &Expr) -> bool {
        match e {
            Expr::Unary(op, a) => matches!(op, UnaryOp::Sin | UnaryOp::Cos) || waves(a),
            Expr::Binary(_, a, b) => waves(a) || waves(b),
            _ => false,
        }
    }
    waves(formula) || nests_transcendentals(formula)
}

/// Values a column of buckets or ranks takes at most, for [`few_levels`].
const FEW_LEVELS: usize = 12;

/// Constants of `formula` that were fitted, not whole numbers or halves
/// (`100 - 100 * net / subtotal`, `x^0.5`).
fn fitted_constants(e: &Expr) -> usize {
    match e {
        Expr::Const(c) => usize::from((2.0 * c).fract() != 0.0),
        Expr::Var(_) | Expr::Param(_) => 0,
        Expr::Unary(_, a) => fitted_constants(a),
        Expr::Binary(_, a, b) => fitted_constants(a) + fitted_constants(b),
    }
}

/// Different values of `y` in `rows`, counting up to `limit`.
fn distinct_values_in(y: &[f64], rows: &[usize], limit: usize) -> usize {
    let mut seen: Vec<u64> = Vec::new();
    for &r in rows {
        let bits = y[r].to_bits();
        if !seen.contains(&bits) {
            seen.push(bits);
            if seen.len() >= limit {
                break;
            }
        }
    }
    seen.len()
}

/// Share of rows on each side of zero a difference must have for its
/// absolute value to be worth trying: otherwise `abs(a - b)` is `a - b` or
/// `b - a`, which the enumeration already tries.
const ABS_SIDE_SHARE: f64 = 0.05;

/// `max(a, b)` or `min(a, b)` of two columns, or of a column and a cap
/// the target holds on many rows (#440). The target must take each side on
/// a fair share of the rows, or it is just a copy.
fn larger_or_smaller(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let side = (ABS_SIDE_SHARE * rows.len() as f64).ceil() as usize;
    let near = |r: usize, v: f64| (y[r] - v).abs() <= tolerance(r).max(1e-9 * v.abs());
    let sides = |a: &dyn Fn(usize) -> f64, b: &dyn Fn(usize) -> f64| {
        // Rows where the two differ and the target is one of them.
        let (mut on_a, mut on_b) = (0, 0);
        for &r in rows {
            let (va, vb) = (a(r), b(r));
            if (va - vb).abs() <= tolerance(r) {
                continue;
            }
            if near(r, va) {
                on_a += 1;
            } else if near(r, vb) {
                on_b += 1;
            }
        }
        on_a >= side && on_b >= side
    };
    let mut best: Option<(Expr, Vec<usize>)> = None;
    let mut consider = |e: Expr| {
        let m = matching_rows(&e, table, rows, y, &tolerance);
        if m.len() as f64 >= config.min_match * rows.len() as f64
            && best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len())
        {
            best = Some((e, m));
        }
    };
    for (i, &a) in cols.iter().enumerate() {
        let xa = &table.columns[a];
        for &b in &cols[i + 1..] {
            let xb = &table.columns[b];
            if !sides(&|r| xa[r], &|r| xb[r]) {
                continue;
            }
            for op in [BinaryOp::Max, BinaryOp::Min] {
                consider(Expr::binary(op, Expr::Var(a), Expr::Var(b)));
            }
        }
        // A cap: the target's largest (for min) or smallest (for max) value.
        let (lo, hi) = rows
            .iter()
            .map(|&r| y[r])
            .filter(|v| v.is_finite())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        for (op, cap) in [(BinaryOp::Min, hi), (BinaryOp::Max, lo)] {
            if cap.is_finite() && sides(&|r| xa[r], &|_| cap) {
                consider(Expr::binary(op, Expr::Var(a), Expr::Const(cap)));
            }
        }
    }
    // The largest or smallest of three or more columns (`best_q = max(q1,
    // q2, q3, q4)`, #512): the columns the target never falls below (or
    // rises above) and equals alone on a fair share of the rows.
    for op in [BinaryOp::Max, BinaryOp::Min] {
        let beyond = |v: f64, r: usize| match op {
            BinaryOp::Max => v > y[r] + tolerance(r),
            _ => v < y[r] - tolerance(r),
        };
        let bound: Vec<usize> = cols
            .iter()
            .copied()
            .filter(|&c| {
                let x = &table.columns[c];
                rows.iter().all(|&r| x[r].is_finite() && !beyond(x[r], r))
            })
            .collect();
        if bound.len() < 3 {
            continue;
        }
        // Rows each column alone equals the target on.
        let members: Vec<usize> = bound
            .iter()
            .copied()
            .filter(|&c| {
                let alone = rows
                    .iter()
                    .filter(|&&r| {
                        let x = |c: usize| table.columns[c][r];
                        near(r, x(c))
                            && bound
                                .iter()
                                .all(|&o| o == c || (x(o) - x(c)).abs() > tolerance(r))
                    })
                    .count();
                alone >= side
            })
            .collect();
        if members.len() < 3 {
            continue;
        }
        let e = members
            .iter()
            .map(|&c| Expr::Var(c))
            .reduce(|a, b| Expr::binary(op, a, b))?;
        consider(e);
    }
    best
}

/// Shares of the rows at 0 between which [`clipped_at_zero`] looks.
const CLIPPED_ZEROS: (f64, f64) = (0.1, 0.8);
/// Rows above 0 [`clipped_at_zero`] needs to search on.
const CLIPPED_MIN_ROWS: usize = 12;

/// `max(f, 0)` for a column that is never below 0 and is 0 on a fair share
/// of the rows (`over = max(speed - limit, 0)`, `order_qty = max(2 *
/// reorder_point - stock, 0)`, #543): `f` is searched on the rows above 0,
/// and must go to 0 or below on the others. Returns the formula, the rows
/// it matches and the rows above 0.
fn clipped_at_zero(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>, Vec<usize>)> {
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    if cols.is_empty() || rows.iter().any(|&r| y[r] < -tolerance(r)) {
        return None;
    }
    let (zero, above): (Vec<usize>, Vec<usize>) =
        rows.iter().partition(|&&r| y[r].abs() <= tolerance(r));
    let share = zero.len() as f64 / rows.len().max(1) as f64;
    if share < CLIPPED_ZEROS.0 || share > CLIPPED_ZEROS.1 || above.len() < CLIPPED_MIN_ROWS {
        return None;
    }
    let sample = spread(&above, config.subset_rows);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for f in search_rows(table, cols, target, &sample, config) {
        if f.num_params() > 0 || !f.has_vars() {
            continue;
        }
        let e = Expr::binary(
            BinaryOp::Max,
            crate::solve::weighted_sum(&f)
                .unwrap_or_else(|| minus_first(&crate::simplify::canonicalize(&f))),
            Expr::Const(0.0),
        );
        let m = matching_rows(&e, table, rows, y, &tolerance);
        if (m.len() as f64) >= config.min_match * rows.len() as f64
            && best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len())
        {
            best = Some((e, m));
        }
    }
    best.map(|(e, m)| (e, m, above))
}

/// `c - x` for `-x + c`: `max(18 - temp_c, 0)`.
fn minus_first(e: &Expr) -> Expr {
    use crate::expr::UnaryOp;
    let negated = |t: &Expr| match t {
        Expr::Unary(UnaryOp::Neg, x) => Some((**x).clone()),
        Expr::Binary(BinaryOp::Mul, k, x) if matches!(**k, Expr::Const(k) if k == -1.0) => {
            Some((**x).clone())
        }
        _ => None,
    };
    if let Expr::Binary(BinaryOp::Add, a, b) = e {
        for (p, q) in [(a, b), (b, a)] {
            if let (Some(x), false) = (negated(p), negated(q).is_some()) {
                return Expr::binary(BinaryOp::Sub, (**q).clone(), x);
            }
        }
    }
    e.clone()
}

/// Rows [`compounding`] tries each shape on before all of them.
const COMPOUNDING_SAMPLE: usize = 8;

/// Compounding: `x * (1 + r / k)^n` (interest, growth over periods),
/// `x * exp(r / k * n)` or a loan's payment `x * (r / k) / (1 - (1 + r /
/// k)^(-n))`, for an amount `x`, a rate `r` in units (`k` = 1), percent
/// (`k` = 100) or per year paid monthly (`k` = 12, 1200) and a number of
/// periods `n`, all columns (#430).
/// The search's powers have constant exponents, so it can't reach these.
fn compounding(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    use crate::expr::UnaryOp;
    let tolerance = row_tolerance(table, target, config);
    let y = &table.columns[target];
    let sample = spread(rows, COMPOUNDING_SAMPLE);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for &x in cols {
        for &r in cols {
            for &n in cols {
                if x == r || r == n || x == n {
                    continue;
                }
                for k in [1.0, 12.0, 100.0, 1200.0] {
                    let rate = if k == 1.0 {
                        Expr::Var(r)
                    } else {
                        Expr::binary(BinaryOp::Div, Expr::Var(r), Expr::Const(k))
                    };
                    // A rate per year paid monthly runs over a count of
                    // months, or of years paid twelve times (#584).
                    let months = [
                        Some(Expr::Var(n)),
                        (k == 12.0 || k == 1200.0)
                            .then(|| Expr::binary(BinaryOp::Mul, Expr::Const(12.0), Expr::Var(n))),
                    ];
                    for periods in months.into_iter().flatten() {
                        let forms = [
                            Expr::binary(
                                BinaryOp::Pow,
                                Expr::binary(BinaryOp::Add, Expr::Const(1.0), rate.clone()),
                                periods.clone(),
                            ),
                            Expr::unary(
                                UnaryOp::Exp,
                                Expr::binary(BinaryOp::Mul, rate.clone(), periods.clone()),
                            ),
                            // The payment of a loan over `n` periods (an
                            // annuity): `r / (1 - (1 + r)^(-n))`.
                            Expr::binary(
                                BinaryOp::Div,
                                rate.clone(),
                                Expr::binary(
                                    BinaryOp::Sub,
                                    Expr::Const(1.0),
                                    Expr::binary(
                                        BinaryOp::Pow,
                                        Expr::binary(BinaryOp::Add, Expr::Const(1.0), rate.clone()),
                                        Expr::unary(UnaryOp::Neg, periods.clone()),
                                    ),
                                ),
                            ),
                        ];
                        for growth in forms {
                            let e = Expr::binary(BinaryOp::Mul, Expr::Var(x), growth);
                            // Most shapes fail on the first few rows already.
                            if matching_rows(&e, table, &sample, y, &tolerance).len() * 4
                                < sample.len() * 3
                            {
                                continue;
                            }
                            let m = matching_rows(&e, table, rows, y, &tolerance);
                            if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
                                best = Some((e, m));
                            }
                        }
                    }
                }
            }
        }
    }
    best.filter(|(_, m)| !m.is_empty())
}

/// `e` without the small shifts and the scales near 1 a fit leaves on a
/// formula that only holds within a margin: `(eur + 0.03) / rate - 0.033`
/// and `1 * (eur / rate + 112065) - 112065` are `eur / rate`. `None`
/// when there is nothing to take out.
fn without_fitted_shifts(e: &Expr) -> Option<Expr> {
    fn strip(e: &Expr) -> Expr {
        match e {
            Expr::Binary(BinaryOp::Add | BinaryOp::Sub, x, b) if matches!(**b, Expr::Const(_)) => {
                strip(x)
            }
            Expr::Binary(BinaryOp::Add, b, x) if matches!(**b, Expr::Const(_)) => strip(x),
            Expr::Binary(BinaryOp::Mul, k, x) | Expr::Binary(BinaryOp::Mul, x, k) if matches!(**k, Expr::Const(c) if (c - 1.0).abs() <= 1e-3) => {
                strip(x)
            }
            Expr::Binary(op, a, b) => Expr::binary(*op, strip(a), strip(b)),
            Expr::Unary(op, a) => Expr::unary(*op, strip(a)),
            e => e.clone(),
        }
    }
    let x = strip(e);
    (x != *e && !matches!(x, Expr::Const(_))).then_some(x)
}

/// Columns [`sum_of_columns`] looks at, best ranked first.
const SUM_OF_COLUMNS: usize = 16;
/// Rows the weights of [`sum_of_columns`] are fitted on.
const SUM_FIT_ROWS: usize = 400;

/// The target as a sum and difference of three or more columns, each
/// once: `total = mon + tue + wed + thu + fri` (#501). The weights are
/// fitted on all the columns at once and must come out as 1, -1 or 0.
fn sum_of_columns(
    table: &Table,
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    skip: &[bool],
) -> Option<(Expr, Vec<usize>)> {
    if table.is_timestamp(target) {
        return None;
    }
    if let Some(run) = sum_of_a_run(table, target, rows, config, skip, false) {
        return Some(run);
    }
    let cols: Vec<usize> = ranked_inputs(table, target, skip)
        .into_iter()
        .filter(|&c| !table.is_timestamp(c))
        .take(SUM_OF_COLUMNS)
        .collect();
    if cols.len() < 3 {
        return None;
    }
    let y = &table.columns[target];
    let usable: Vec<usize> = rows
        .iter()
        .copied()
        .filter(|&r| cols.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    let fit = spread(&usable, SUM_FIT_ROWS);
    if fit.len() < cols.len() + SUM_SPARE_ROWS {
        return None;
    }
    let a: Vec<Vec<f64>> = cols
        .iter()
        .map(|&c| fit.iter().map(|&r| table.columns[c][r]).collect())
        .collect();
    let b: Vec<f64> = fit.iter().map(|&r| y[r]).collect();
    let weights = crate::sums::least_squares(&a, &b)?;
    let mut terms: Vec<(usize, f64)> = Vec::new();
    for (&c, &w) in cols.iter().zip(&weights) {
        let r = w.round();
        if (w - r).abs() > 0.02 || r.abs() > 1.0 {
            return short_weights(table, target, rows, config, &cols, &weights);
        }
        if r != 0.0 {
            terms.push((c, r));
        }
    }
    if terms.len() < 3 || !terms.iter().any(|t| t.1 > 0.0) {
        return None;
    }
    terms.sort_by_key(|&(c, w)| (w < 0.0, c));
    let mut sum = Expr::Var(terms[0].0);
    for &(c, w) in &terms[1..] {
        let op = if w > 0.0 {
            BinaryOp::Add
        } else {
            BinaryOp::Sub
        };
        sum = Expr::binary(op, sum, Expr::Var(c));
    }
    let tolerance = row_tolerance(table, target, config);
    let m = matching_rows(&sum, table, rows, y, &tolerance);
    (!m.is_empty()).then_some((sum, m))
}

/// Most columns of a sum with short weights.
const SHORT_WEIGHT_TERMS: usize = 6;

/// The fitted `weights` of `cols` written with at most 2 significant
/// digits, or 0, when each moves by less than 1 %: a weighted mark,
/// `final = 0.5 * exam + 0.2 * homework + 0.3 * project`, given to one
/// decimal (#566). The sum must then hold on enough rows.
fn short_weights(
    table: &Table,
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    cols: &[usize],
    weights: &[f64],
) -> Option<(Expr, Vec<usize>)> {
    let scale = weights.iter().fold(0.0f64, |m, w| m.max(w.abs()));
    let mut terms: Vec<(usize, f64)> = Vec::new();
    for (&c, &w) in cols.iter().zip(weights) {
        if w.abs() <= 0.005 * scale {
            continue;
        }
        let short = (1..=2).find_map(|digits| {
            let v: f64 = format!("{:.*e}", digits - 1, w).parse().ok()?;
            ((v - w).abs() <= 0.01 * w.abs()).then_some(v)
        })?;
        terms.push((c, short));
    }
    // Only positive weights: a part solved from the mark and the other
    // parts is that same relation turned around.
    if terms.len() < 2
        || terms.len() > SHORT_WEIGHT_TERMS
        || terms.iter().all(|t| t.1 == 1.0)
        || terms.iter().any(|t| t.1 < 0.0)
    {
        return None;
    }
    terms.sort_by_key(|t| t.0);
    let term = |(c, w): (usize, f64)| {
        if w == 1.0 {
            Expr::Var(c)
        } else {
            Expr::binary(BinaryOp::Mul, Expr::Const(w), Expr::Var(c))
        }
    };
    let sum = terms[1..].iter().fold(term(terms[0]), |acc, &t| {
        Expr::binary(BinaryOp::Add, acc, term(t))
    });
    let sum = crate::solve::weighted_sum(&sum).unwrap_or(sum);
    let y = &table.columns[target];
    let m = matching_rows(&sum, table, rows, y, &row_tolerance(table, target, config));
    ((m.len() as f64) >= config.min_match * rows.len() as f64).then_some((sum, m))
}

/// Rows beyond one per column that the fit of [`sum_of_columns`] needs;
/// the sum is then checked on every row.
const SUM_SPARE_ROWS: usize = 8;

/// Fewest rows on which a long plain sum of columns is accepted.
const MIN_PLAIN_SUM_ROWS: usize = 12;

/// Whether `e` only adds and subtracts columns.
fn plain_sum(e: &Expr) -> bool {
    match e {
        Expr::Var(_) => true,
        Expr::Binary(BinaryOp::Add | BinaryOp::Sub, a, b) => plain_sum(a) && plain_sum(b),
        _ => false,
    }
}

/// Longest run of side-by-side columns [`sum_of_a_run`] adds up.
const MAX_RUN: usize = 64;

/// The target as the plain sum of a run of side-by-side columns, the
/// longest that holds (`total = jan + feb + ... + dec`): a row total of
/// more columns than a fit on few rows can weigh (#582). With `adjacent`,
/// only runs that end or start next to the target.
#[allow(clippy::needless_range_loop)]
fn sum_of_a_run(
    table: &Table,
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    skip: &[bool],
    adjacent: bool,
) -> Option<(Expr, Vec<usize>)> {
    let y = &table.columns[target];
    let usable = |c: usize| {
        c != target
            && !skip.get(c).copied().unwrap_or(false)
            && !table.is_category(c)
            && !table.is_timestamp(c)
    };
    let tolerance = row_tolerance(table, target, config);
    let needed = (config.min_match * rows.len() as f64).ceil() as usize;
    let mut best: Option<(usize, usize, Vec<usize>)> = None;
    let n = table.columns.len();
    for start in 0..n {
        if !usable(start) {
            continue;
        }
        let mut sums: Vec<f64> = rows.iter().map(|_| 0.0).collect();
        for end in start..n.min(start + MAX_RUN) {
            if !usable(end) {
                break;
            }
            let x = &table.columns[end];
            for (s, &r) in sums.iter_mut().zip(rows) {
                *s += x[r];
            }
            if end < start + 2 || best.as_ref().is_some_and(|b| b.1 - b.0 >= end - start) {
                continue;
            }
            if adjacent && end + 1 != target && start != target + 1 {
                continue;
            }
            let matched: Vec<usize> = rows
                .iter()
                .zip(&sums)
                .filter(|&(&r, &s)| (s - y[r]).abs() <= tolerance(r))
                .map(|(&r, _)| r)
                .collect();
            if matched.len() >= needed.max(1) {
                best = Some((start, end, matched));
            }
        }
    }
    let (start, end, _) = best?;
    let sum = (start + 1..=end).fold(Expr::Var(start), |acc, c| {
        Expr::binary(BinaryOp::Add, acc, Expr::Var(c))
    });
    let m = matching_rows(&sum, table, rows, y, &tolerance);
    (!m.is_empty()).then_some((sum, m))
}

/// Columns whose products in pairs [`weighted_average`] tries.
const WEIGHTED_COLUMNS: usize = 10;

/// The target as a sum of products of pairs of columns over another
/// column, each product once: an average weighted by credits,
/// `gpa = (cr1 * g1 + cr2 * g2 + cr3 * g3) / credits` (#544). `target * d`
/// is fitted on the products at once, for each candidate `d`; the weights
/// must come out as 1 or 0.
fn weighted_average(
    table: &Table,
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
    skip: &[bool],
) -> Option<(Expr, Vec<usize>)> {
    if table.is_timestamp(target) {
        return None;
    }
    let cols: Vec<usize> = ranked_inputs(table, target, skip)
        .into_iter()
        .filter(|&c| !table.is_timestamp(c))
        .take(WEIGHTED_COLUMNS)
        .collect();
    if cols.len() < 5 {
        return None;
    }
    let y = &table.columns[target];
    let usable: Vec<usize> = rows
        .iter()
        .copied()
        .filter(|&r| cols.iter().all(|&c| table.columns[c][r].is_finite()))
        .collect();
    let fit = spread(&usable, SUM_FIT_ROWS);
    let tolerance = row_tolerance(table, target, config);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for &d in &cols {
        let others: Vec<usize> = cols.iter().copied().filter(|&c| c != d).collect();
        let pairs: Vec<(usize, usize)> = others
            .iter()
            .enumerate()
            .flat_map(|(i, &a)| others[i + 1..].iter().map(move |&b| (a, b)))
            .collect();
        if fit.len() < 2 * pairs.len() + 10 {
            continue;
        }
        let col = |c: usize, r: usize| table.columns[c][r];
        let a: Vec<Vec<f64>> = pairs
            .iter()
            .map(|&(p, q)| fit.iter().map(|&r| col(p, r) * col(q, r)).collect())
            .collect();
        let b: Vec<f64> = fit.iter().map(|&r| y[r] * col(d, r)).collect();
        let Some(weights) = crate::sums::least_squares(&a, &b) else {
            continue;
        };
        let mut terms = Vec::new();
        let mut ok = true;
        for (&(p, q), &w) in pairs.iter().zip(&weights) {
            let r = w.round();
            if (w - r).abs() > 0.02 || !(r == 0.0 || r == 1.0) {
                ok = false;
                break;
            }
            if r == 1.0 {
                terms.push((p.min(q), p.max(q)));
            }
        }
        if !ok || terms.len() < 2 {
            continue;
        }
        // In the table's order: `cr1 * g1 + cr2 * g2 + cr3 * g3`.
        terms.sort_unstable();
        let sum = terms
            .into_iter()
            .map(|(p, q)| Expr::binary(BinaryOp::Mul, Expr::Var(p), Expr::Var(q)))
            .reduce(|a, b| Expr::binary(BinaryOp::Add, a, b))
            .expect("two terms");
        let e = Expr::binary(BinaryOp::Div, sum, Expr::Var(d));
        let m = matching_rows(&e, table, rows, y, &tolerance);
        if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
            best = Some((e, m));
        }
    }
    best.filter(|(_, m)| !m.is_empty())
}

/// Values the target of [`longer_plain`] takes at least: a column of a
/// few values (a year) is no distance.
const LONGER_PLAIN_VALUES: usize = 20;

/// Formulas without constants, up to [`LONGER_PLAIN_SIZE`], of at most
/// [`LONGER_PLAIN_INPUTS`] inputs in a table of at most
/// [`LONGER_PLAIN_COLUMNS`] columns (#450): `distance = sqrt(dx^2 +
/// dy^2)`, `r_parallel = r1 * r2 / (r1 + r2)`. One search on a spread of
/// the rows, the best formula counted on all of them.
fn longer_plain(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    // With more candidates, each pair of the first few (`diag =
    // sqrt(width^2 + length^2)` beside an area and a perimeter, #538).
    if cols.len() > LONGER_PLAIN_INPUTS {
        if table.columns.len() > LONGER_PLAIN_WIDE {
            return None;
        }
        let first = &cols[..cols.len().min(LONGER_PLAIN_PAIRS_OF)];
        let mut best: Option<(Expr, Vec<usize>)> = None;
        for (i, &a) in first.iter().enumerate() {
            for &b in &first[i + 1..] {
                if let Some(found) = longer_plain_of(table, &[a, b], target, rows, config) {
                    if best.as_ref().is_none_or(|(_, m)| found.1.len() > m.len()) {
                        best = Some(found);
                    }
                }
            }
        }
        return best;
    }
    if table.columns.len() > LONGER_PLAIN_COLUMNS {
        return None;
    }
    longer_plain_of(table, cols, target, rows, config)
}

/// [`longer_plain`] on the inputs `cols`, whatever the table's width.
fn longer_plain_of(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    use crate::expr::UnaryOp;
    let y = &table.columns[target];
    if distinct_values(y, LONGER_PLAIN_VALUES) < LONGER_PLAIN_VALUES
        || table.is_timestamp(target)
        // A row number is within rounding of many such formulas.
        || evenly_spaced(y, rows)
    {
        return None;
    }
    let mut longer = config.clone();
    longer.search.max_size = longer.search.max_size.max(LONGER_PLAIN_SIZE);
    longer.search.max_params = 0;
    // Roots and squares only: transcendental functions at this size are
    // many and mostly curve fitting, and the search ran for seconds in the
    // browser.
    longer
        .search
        .unary_ops
        .retain(|op| matches!(op, UnaryOp::Neg | UnaryOp::Square | UnaryOp::Sqrt));
    let tolerance = row_tolerance(table, target, config);
    let spread_rows = spread(rows, config.subset_rows);
    search_rows(table, cols, target, &spread_rows, &longer)
        .into_iter()
        .map(|f| {
            let m = matching_rows(&f, table, rows, y, &tolerance);
            (f, m)
        })
        .max_by(|a, b| {
            a.1.len()
                .cmp(&b.1.len())
                .then(b.0.complexity().cmp(&a.0.complexity()))
        })
        .filter(|(_, m)| !m.is_empty())
}

/// `a * b * (k0 + k1 * c)` for three inputs, with short constants: a net
/// amount from units, a price and a discount in percent (#464). The line
/// is fitted to `target / (a * b)` on a spread of rows.
/// Inputs tried by [`proportional_share`].
const SHARE_INPUTS: usize = 6;

/// `z * x / (x + w)`, the part of total `z` that weight `x` takes next to
/// weight `w`, on candidates of no fewer rows than the search needs; the
/// first that holds on enough rows (#585).
fn proportional_share(
    table: &Table,
    candidates: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    let y = &table.columns[target];
    let tolerance = row_tolerance(table, target, config);
    let inputs: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|&c| c != target && !table.is_category(c) && !table.is_timestamp(c))
        .take(SHARE_INPUTS)
        .collect();
    let sample = spread(rows, 20.min(rows.len()));
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for &z in &inputs {
        for &x in &inputs {
            for &w in &inputs {
                if z == x || z == w || x == w {
                    continue;
                }
                let f = Expr::binary(
                    BinaryOp::Div,
                    Expr::binary(BinaryOp::Mul, Expr::Var(z), Expr::Var(x)),
                    Expr::binary(BinaryOp::Add, Expr::Var(x), Expr::Var(w)),
                );
                if matching_rows(&f, table, &sample, y, &tolerance).len() * 10 < sample.len() * 9 {
                    continue;
                }
                let m = matching_rows(&f, table, rows, y, &tolerance);
                if (m.len() as f64) >= config.min_match * rows.len() as f64
                    && best.as_ref().is_none_or(|b| m.len() > b.1.len())
                {
                    best = Some((f, m));
                }
            }
        }
    }
    best
}

pub(crate) fn scaled_product(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    if cols.len() < 3 || table.is_timestamp(target) {
        return None;
    }
    let tolerance = row_tolerance(table, target, config);
    let y = &table.columns[target];
    let sample = spread(rows, COMPOUNDING_SAMPLE * 4);
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for (i, &a) in cols.iter().enumerate() {
        for &b in &cols[i + 1..] {
            for &c in cols {
                if c == a || c == b || [a, b, c].iter().any(|&k| table.is_timestamp(k)) {
                    continue;
                }
                let (xa, xb, xc) = (&table.columns[a], &table.columns[b], &table.columns[c]);
                let points: Vec<(f64, f64)> = sample
                    .iter()
                    .filter(|&&r| xa[r] * xb[r] != 0.0)
                    .map(|&r| (xc[r], y[r] / (xa[r] * xb[r])))
                    .collect();
                if points.len() < 4 {
                    continue;
                }
                let n = points.len() as f64;
                let (mx, my) = points
                    .iter()
                    .fold((0.0, 0.0), |(sx, sy), (x, y)| (sx + x / n, sy + y / n));
                let (sxx, sxy) = points.iter().fold((0.0, 0.0), |(sxx, sxy), (x, y)| {
                    (sxx + (x - mx) * (x - mx), sxy + (x - mx) * (y - my))
                });
                if sxx <= 0.0 || sxy == 0.0 {
                    continue;
                }
                let k1 = sxy / sxx;
                let k0 = my - k1 * mx;
                let product = Expr::binary(BinaryOp::Mul, Expr::Var(a), Expr::Var(b));
                for v1 in crate::fit::nice_values(k1).into_iter().take(4) {
                    for v0 in crate::fit::nice_values(k0).into_iter().take(4) {
                        if v1 == 0.0 {
                            continue;
                        }
                        let line = Expr::binary(
                            BinaryOp::Add,
                            Expr::Const(v0),
                            Expr::binary(BinaryOp::Mul, Expr::Const(v1), Expr::Var(c)),
                        );
                        let e = Expr::binary(BinaryOp::Mul, product.clone(), line);
                        if matching_rows(&e, table, &sample, y, &tolerance).len() * 4
                            < sample.len() * 3
                        {
                            continue;
                        }
                        let m = matching_rows(&e, table, rows, y, &tolerance);
                        if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
                            best = Some((e, m));
                        }
                    }
                }
            }
        }
    }
    best.filter(|(_, m)| !m.is_empty())
}

/// The best `abs(a - b)` or `abs(a + b)` of two inputs for a column never
/// below zero, with the rows it gives, when `a - b` (or `a + b`) takes both
/// signs.
fn abs_difference(
    table: &Table,
    cols: &[usize],
    target: usize,
    rows: &[usize],
    config: &ScanConfig,
) -> Option<(Expr, Vec<usize>)> {
    use crate::expr::UnaryOp;
    let y = &table.columns[target];
    if rows.iter().any(|&r| y[r] < 0.0) {
        return None;
    }
    let tolerance = row_tolerance(table, target, config);
    let side = (ABS_SIDE_SHARE * rows.len() as f64).ceil() as usize;
    let mut best: Option<(Expr, Vec<usize>)> = None;
    for (i, &a) in cols.iter().enumerate() {
        for &b in &cols[i + 1..] {
            for op in [BinaryOp::Sub, BinaryOp::Add] {
                let (xa, xb) = (&table.columns[a], &table.columns[b]);
                let below = rows
                    .iter()
                    .filter(|&&r| op.apply(xa[r], xb[r]) < 0.0)
                    .count();
                if below < side || rows.len() - below < side {
                    continue;
                }
                let e = Expr::unary(UnaryOp::Abs, Expr::binary(op, Expr::Var(a), Expr::Var(b)));
                let m = matching_rows(&e, table, rows, y, &tolerance);
                if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
                    best = Some((e, m));
                }
            }
        }
    }
    // One input: `abs(k * a + c)`, from `y^2 = k^2 a^2 + 2 k c a + c^2`,
    // a straight least-squares fit.
    for &a in cols {
        let x = &table.columns[a];
        let Some([p2, p1, _]) = quadratic_fit(rows.iter().map(|&r| (x[r], y[r] * y[r]))) else {
            continue;
        };
        if p2.is_nan() || p2 <= 0.0 {
            continue;
        }
        let k = p2.sqrt();
        let c = p1 / (2.0 * k);
        let below = rows.iter().filter(|&&r| k * x[r] + c < 0.0).count();
        if below < side || rows.len() - below < side {
            continue;
        }
        let make = |k: f64, c: f64| {
            let kx = if k == 1.0 {
                Expr::Var(a)
            } else {
                Expr::binary(BinaryOp::Mul, Expr::Const(k), Expr::Var(a))
            };
            let inner = if c == 0.0 {
                kx
            } else {
                Expr::binary(BinaryOp::Add, kx, Expr::Const(c))
            };
            Expr::unary(UnaryOp::Abs, inner)
        };
        let count = |k: f64, c: f64| matching_rows(&make(k, c), table, rows, y, &tolerance).len();
        let full = count(k, c);
        let k = crate::sums::round_nicely(k, &|v| v != 0.0 && count(v, c) >= full);
        let c = crate::sums::round_nicely(c, &|v| count(k, v) >= full);
        let e = make(k, c);
        let m = matching_rows(&e, table, rows, y, &tolerance);
        if best.as_ref().is_none_or(|(_, bm)| m.len() > bm.len()) {
            best = Some((e, m));
        }
    }
    best.filter(|(_, m)| !m.is_empty())
}

/// Least-squares `y = p2 x^2 + p1 x + p0` over the points.
fn quadratic_fit(points: impl Iterator<Item = (f64, f64)>) -> Option<[f64; 3]> {
    // Normal equations: sums of x^0..x^4 and of y x^0..x^2.
    let mut sx = [0.0f64; 5];
    let mut sy = [0.0f64; 3];
    for (x, y) in points {
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        let mut p = 1.0;
        for (i, s) in sx.iter_mut().enumerate() {
            *s += p;
            if i < 3 {
                sy[i] += p * y;
            }
            p *= x;
        }
    }
    if sx[0] < 3.0 {
        return None;
    }
    // Rows for p0, p1, p2.
    let mut m = [
        [sx[0], sx[1], sx[2], sy[0]],
        [sx[1], sx[2], sx[3], sy[1]],
        [sx[2], sx[3], sx[4], sy[2]],
    ];
    for col in 0..3 {
        let pivot = (col..3).max_by(|&i, &j| m[i][col].abs().total_cmp(&m[j][col].abs()))?;
        m.swap(col, pivot);
        if m[col][col].abs() < 1e-300 {
            return None;
        }
        let lead = m[col];
        for (i, row) in m.iter_mut().enumerate() {
            if i != col {
                let f = row[col] / lead[col];
                for (v, l) in row.iter_mut().zip(lead) {
                    *v -= f * l;
                }
            }
        }
    }
    let p: Vec<f64> = (0..3).map(|i| m[i][3] / m[i][i]).collect();
    Some([p[2], p[1], p[0]])
}

/// Rows (from `rows`) where `formula` reproduces `y` within tolerance.
pub(crate) fn matching_rows(
    formula: &Expr,
    table: &Table,
    rows: &[usize],
    y: &[f64],
    tolerance: &dyn Fn(usize) -> f64,
) -> Vec<usize> {
    if let Some(matched) = matching_rows_compiled(formula, table, rows, y, tolerance) {
        return matched;
    }
    let (inputs, scaled) = input_rounding(formula, table);
    let mut row_values = vec![0.0; table.columns.len()];
    let read = formula_inputs(formula);
    rows.iter()
        .copied()
        .filter(|&r| {
            for &c in &read {
                row_values[c] = table.columns[c][r];
            }
            let pred = formula.eval_row(&row_values, &[]);
            // An exact check (no tolerance) takes no rounding of the inputs.
            let allowed = match tolerance(r) {
                0.0 => 0.0,
                t => {
                    t + if scaled {
                        inputs.min(SCALED_ROUNDING * t)
                    } else {
                        inputs
                    }
                }
            };
            pred.is_finite() && (pred - y[r]).abs() <= allowed
        })
        .collect()
}

/// How many of `rows` the formula matches, as [`matching_rows`] counts
/// them, or `None` as soon as fewer than `need` can match.
fn count_matching(
    formula: &Expr,
    table: &Table,
    rows: &[usize],
    y: &[f64],
    tolerance: &dyn Fn(usize) -> f64,
    need: usize,
) -> Option<usize> {
    if let Some(counted) = count_matching_compiled(formula, table, rows, y, tolerance, need) {
        return counted;
    }
    let (inputs, scaled) = input_rounding(formula, table);
    let mut row_values = vec![0.0; table.columns.len()];
    let read = formula_inputs(formula);
    let mut matched = 0;
    for (i, &r) in rows.iter().enumerate() {
        if matched + (rows.len() - i) < need {
            return None;
        }
        for &c in &read {
            row_values[c] = table.columns[c][r];
        }
        let pred = formula.eval_row(&row_values, &[]);
        let allowed = match tolerance(r) {
            0.0 => 0.0,
            t => {
                t + if scaled {
                    inputs.min(SCALED_ROUNDING * t)
                } else {
                    inputs
                }
            }
        };
        if pred.is_finite() && (pred - y[r]).abs() <= allowed {
            matched += 1;
        }
    }
    (matched >= need).then_some(matched)
}

/// The coefficient of each input of `formula`, when it is linear in its
/// inputs (`a + b`, `0.21 * net`, `c - 2 * a`), or `None`.
fn linear_coefficients(formula: &Expr) -> Option<Vec<(usize, f64)>> {
    // The coefficient of each input in `e`, times `k`, or `None` when `e`
    // is not linear in the inputs.
    fn coefficients(e: &Expr, k: f64, out: &mut Vec<(usize, f64)>) -> Option<()> {
        match e {
            Expr::Const(_) => Some(()),
            Expr::Var(v) => {
                match out.iter_mut().find(|(c, _)| c == v) {
                    Some((_, w)) => *w += k,
                    None => out.push((*v, k)),
                }
                Some(())
            }
            Expr::Unary(UnaryOp::Neg, a) => coefficients(a, -k, out),
            Expr::Binary(BinaryOp::Add, a, b) => {
                coefficients(a, k, out)?;
                coefficients(b, k, out)
            }
            Expr::Binary(BinaryOp::Sub, a, b) => {
                coefficients(a, k, out)?;
                coefficients(b, -k, out)
            }
            Expr::Binary(BinaryOp::Mul, a, b) => match (&**a, &**b) {
                (Expr::Const(c), other) | (other, Expr::Const(c)) => {
                    coefficients(other, k * c, out)
                }
                _ => None,
            },
            Expr::Binary(BinaryOp::Div, a, b) => match &**b {
                Expr::Const(c) if *c != 0.0 => coefficients(a, k / c, out),
                _ => None,
            },
            _ => None,
        }
    }
    let mut found = Vec::new();
    coefficients(formula, 1.0, &mut found)?;
    Some(found)
}

/// Whether every constant of `e` is written with at most three
/// significant digits (`0.21`, `1.5`, `100`), as a rate or a price is: a
/// fit within rounding (`0.826447 * gross`) has more.
fn short_constants(e: &Expr) -> bool {
    match e {
        Expr::Const(c) => {
            if *c == 0.0 || !c.is_finite() {
                return c.is_finite();
            }
            let digits = 10f64.powi(2 - c.abs().log10().floor() as i32);
            ((c * digits).round() / digits - c).abs() <= 1e-9 * c.abs()
        }
        Expr::Param(_) => false,
        Expr::Unary(_, a) => short_constants(a),
        Expr::Binary(_, a, b) => short_constants(a) && short_constants(b),
        _ => true,
    }
}

/// Whether `formula` is a plain difference of columns with no constant
/// (`vat = gross - net`): it only restates another column's sum (`gross =
/// net + vat`). A plain sum (`gross = net + vat`) is the total itself.
fn restates_a_sum(formula: &Expr) -> bool {
    fn has_const(e: &Expr) -> bool {
        match e {
            Expr::Const(_) | Expr::Param(_) => true,
            Expr::Unary(_, a) => has_const(a),
            Expr::Binary(_, a, b) => has_const(a) || has_const(b),
            _ => false,
        }
    }
    !has_const(formula)
        && linear_coefficients(formula).is_some_and(|c| {
            c.len() >= 2
                && c.iter().all(|&(_, w)| w.abs() == 1.0)
                && c.iter().any(|&(_, w)| w == -1.0)
        })
}

/// How far the rounding of its inputs can move a sum or difference: `a + b`,
/// with `a` and `b` given to 3 decimals, can be off by 0.001 from the sum
/// of the values before rounding (`c`, rounded to 3 decimals itself), and
/// a unit conversion `k * a + c` by `k` times `a`'s rounding (the second
/// value is then true, see [`SCALED_ROUNDING`]). Zero for any other formula, whose rounding is taken in by the column's own,
/// and for whole-number inputs.
fn input_rounding(formula: &Expr, table: &Table) -> (f64, bool) {
    // Only plain sums and differences of two columns: a fitted coefficient
    // can take in the rounding itself, and would let a loose fit through,
    // and the rounding of three or more columns to one decimal (iris) is
    // enough for chance sums to hold on half the rows.
    let Some(found) = linear_coefficients(formula) else {
        return (0.0, false);
    };
    // Or one column times a short number (a unit conversion, `1.8 *
    // temp_c + 32`, #445): the rounding of the reading, scaled.
    let conversion = found.len() == 1
        && !(0.95..=1.05).contains(&found[0].1.abs())
        && found[0].1 != 0.0
        && crate::expr::constant_complexity(found[0].1) == 1
        && constants_are_short(formula);
    if !conversion && (found.len() != 2 || found.iter().any(|&(_, w)| w.abs() != 1.0)) {
        return (0.0, false);
    }
    let amount = found
        .iter()
        .map(|&(c, w)| {
            table
                .decimals
                .get(c)
                .copied()
                .flatten()
                .map(|d| given_decimals(&table.columns[c], d))
                // Whole numbers are mostly counts, given exactly.
                .filter(|&d| d > 0)
                .map_or(0.0, |d| w.abs() * 0.5 * 10f64.powi(-(d as i32)))
        })
        .sum();
    (amount, conversion)
}

/// How many times the target's own rounding the scaled rounding of a
/// converted reading may add (#445): a coarse reading scaled up (`2000 *
/// km` with km to 2 decimals) would hide real exceptions.
const SCALED_ROUNDING: f64 = 2.0;

/// Whether every number in the formula has at most two significant
/// digits (or is `π` or `e`).
fn constants_are_short(formula: &Expr) -> bool {
    match formula {
        Expr::Const(c) => crate::expr::constant_complexity(*c) == 1,
        Expr::Var(_) => true,
        Expr::Param(_) => false,
        Expr::Unary(_, a) => constants_are_short(a),
        Expr::Binary(_, a, b) => constants_are_short(a) && constants_are_short(b),
    }
}

/// The decimals a column really gives, of the `written` ones: fewer when
/// every value ends in zeros (`8.00`, `17.10`, `0.60`), padded to a width
/// as a report prints them. The sum of two such columns is off by up to
/// 0.1, not 0.01. Only on columns of at least 20 values: fewer end in
/// zeros by chance.
fn given_decimals(values: &[f64], written: u32) -> u32 {
    if written == 0 || values.iter().filter(|v| v.is_finite()).count() < 20 {
        return written;
    }
    infer_decimals(values).map_or(written, |d| d.min(written))
}

/// [`count_matching`] with the compiled formula, a block of rows at a
/// time, when the rows are many and most rows of the table: `None` when
/// it doesn't apply. The values are the same as row by row.
fn count_matching_compiled(
    formula: &Expr,
    table: &Table,
    rows: &[usize],
    y: &[f64],
    tolerance: &dyn Fn(usize) -> f64,
    need: usize,
) -> Option<Option<usize>> {
    if rows.len() < COMPILED_MATCH_ROWS {
        return None;
    }
    let (inputs, scaled) = input_rounding(formula, table);
    let (mut matched, mut seen) = (0, 0);
    let mut enough = true;
    predictions_in_blocks(formula, table, rows, |block, predicted| {
        if matched + (rows.len() - seen) < need {
            enough = false;
            return false;
        }
        for (&r, &pred) in block.iter().zip(predicted) {
            let allowed = match tolerance(r) {
                0.0 => 0.0,
                t => {
                    t + if scaled {
                        inputs.min(SCALED_ROUNDING * t)
                    } else {
                        inputs
                    }
                }
            };
            if pred.is_finite() && (pred - y[r]).abs() <= allowed {
                matched += 1;
            }
        }
        seen += block.len();
        true
    });
    Some((enough && matched >= need).then_some(matched))
}

/// [`matching_rows`] with the formula compiled and evaluated on blocks of
/// rows, or `None` on too few rows to pay for compiling it.
fn matching_rows_compiled(
    formula: &Expr,
    table: &Table,
    rows: &[usize],
    y: &[f64],
    tolerance: &dyn Fn(usize) -> f64,
) -> Option<Vec<usize>> {
    if rows.len() < COMPILED_MATCH_ROWS {
        return None;
    }
    let (inputs, scaled) = input_rounding(formula, table);
    let mut matched = Vec::new();
    predictions_in_blocks(formula, table, rows, |block, predicted| {
        for (&r, &pred) in block.iter().zip(predicted) {
            let allowed = match tolerance(r) {
                0.0 => 0.0,
                t => {
                    t + if scaled {
                        inputs.min(SCALED_ROUNDING * t)
                    } else {
                        inputs
                    }
                }
            };
            if pred.is_finite() && (pred - y[r]).abs() <= allowed {
                matched.push(r);
            }
        }
        true
    });
    Some(matched)
}

/// The formula on `rows`, [`COMPILED_BLOCK`] rows at a time: the columns
/// it reads are copied for the rows of a block, then the compiled formula
/// runs on them, giving the same values as [`Expr::eval_row`]. `each` gets
/// the rows of the block and their values, and returns whether to go on.
fn predictions_in_blocks(
    formula: &Expr,
    table: &Table,
    rows: &[usize],
    mut each: impl FnMut(&[usize], &[f64]) -> bool,
) {
    let program = crate::program::Program::compile(formula);
    let mut vars = Vec::new();
    collect_vars(formula, &mut vars);
    vars.sort_unstable();
    vars.dedup();
    // The values of the formula on `block`, into `out`, with `columns` as
    // room for the copies of the columns it reads.
    let evaluate = |block: &[usize], columns: &mut Vec<Vec<f64>>, out: &mut [f64]| {
        columns.resize(table.columns.len(), Vec::new());
        for &c in &vars {
            let column = &table.columns[c];
            columns[c].clear();
            columns[c].extend(block.iter().map(|&r| column[r]));
        }
        program.eval_from(columns, &[], 0, out);
    };
    // On many rows, the blocks of a stretch of rows are worked out on all
    // cores, then handed to `each` in order, so it can still stop early.
    #[cfg(feature = "parallel")]
    if rows.len() >= 2 * PARALLEL_STRETCH {
        use rayon::prelude::*;
        let mut predicted = vec![0.0; PARALLEL_STRETCH];
        for stretch in rows.chunks(PARALLEL_STRETCH) {
            let out = &mut predicted[..stretch.len()];
            out.par_chunks_mut(COMPILED_BLOCK)
                .zip(stretch.par_chunks(COMPILED_BLOCK))
                .for_each_init(Vec::new, |columns, (out, block)| {
                    evaluate(block, columns, out)
                });
            for (block, out) in stretch
                .chunks(COMPILED_BLOCK)
                .zip(out.chunks(COMPILED_BLOCK))
            {
                if !each(block, out) {
                    return;
                }
            }
        }
        return;
    }
    let mut columns = Vec::new();
    let mut predicted = vec![0.0; COMPILED_BLOCK];
    for block in rows.chunks(COMPILED_BLOCK) {
        let out = &mut predicted[..block.len()];
        evaluate(block, &mut columns, out);
        if !each(block, out) {
            return;
        }
    }
}

/// Rows of a stretch that [`predictions_in_blocks`] works out on all cores.
#[cfg(feature = "parallel")]
const PARALLEL_STRETCH: usize = 32 * COMPILED_BLOCK;

/// Rows above which [`robust_constants`] compares its fits on a spread of
/// [`SCORE_SAMPLE_ROWS`] rows.
const SAMPLED_SCORE_ROWS: usize = 50_000;
const SCORE_SAMPLE_ROWS: usize = 20_000;

/// Rows from which [`count_matching`] evaluates the compiled formula.
const COMPILED_MATCH_ROWS: usize = 4096;

/// Rows of the table the compiled formula is evaluated on at a time.
const COMPILED_BLOCK: usize = 4096;

/// Picks the columns most related to the target: by absolute correlation
/// with the target, its logarithm or its square root, so products and
/// powers are also caught.
fn select_inputs(table: &Table, target: usize, max_inputs: usize, skip: &[bool]) -> Vec<usize> {
    let ranked = ranked_inputs(table, target, skip);
    if let Some(three) = product_of_three(table, target, &ranked, max_inputs) {
        return three;
    }
    let mut cols: Vec<usize> = ranked.iter().copied().take(max_inputs).collect();
    // One more input at most: the only one left out of a narrow table, or
    // the second factor of a product.
    if ranked.len() == max_inputs + 1 {
        cols.push(ranked[max_inputs]);
    } else if let Some(extra) = second_factor(table, target, &ranked, max_inputs) {
        cols.push(extra);
    } else if let Some((a, b)) = second_pair(table, target, &ranked, max_inputs) {
        for c in [a, b] {
            if !cols.contains(&c) {
                cols.push(c);
            }
        }
    }
    // A rate is barely correlated with the counts it is made of: add the
    // two columns whose ratio it follows.
    if let Some((a, b)) = ratio_pair(table, target, &ranked) {
        for c in [a, b] {
            if !cols.contains(&c) {
                cols.push(c);
            }
        }
    }
    drop_flags_of_values(table, &mut cols);
    cols.sort_unstable();
    cols
}

/// How closely `target / (x0 * x1)` must follow a third column for
/// [`product_of_three`].
const PRODUCT_OF_THREE_SCORE: f64 = 0.9999;

/// The two best ranked columns and one more when the target is their
/// product times a line in the third, almost exactly: a net amount is
/// units times price times `1 - discount / 100` (#464). Only these three
/// are searched: with the columns that merely look like one of them
/// (weight, shipping, an id), the formula is too long to be found.
fn product_of_three(
    table: &Table,
    target: usize,
    ranked: &[usize],
    taken: usize,
) -> Option<Vec<usize>> {
    if table.is_timestamp(target) || ranked.len() < 3 {
        return None;
    }
    let (a, b) = (ranked[0], ranked[1]);
    if table.is_timestamp(a) || table.is_timestamp(b) {
        return None;
    }
    let y = &table.columns[target];
    let ratio: Vec<f64> = (0..y.len())
        .map(|r| {
            let d = table.columns[a][r] * table.columns[b][r];
            if d != 0.0 {
                y[r] / d
            } else {
                f64::NAN
            }
        })
        .collect();
    // A product of the two alone needs no third column.
    let finite: Vec<f64> = ratio.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 8
        || finite
            .iter()
            .all(|&v| (v - finite[0]).abs() <= 1e-9 * v.abs())
    {
        return None;
    }
    let shortlist = ranked.len().min(taken * 4);
    let c = ranked
        .get(2..shortlist)?
        .iter()
        .copied()
        .filter(|&c| !table.is_timestamp(c))
        .map(|c| (correlation(&table.columns[c], &ratio).abs(), c))
        .filter(|(s, _)| s.is_finite() && *s >= PRODUCT_OF_THREE_SCORE)
        .max_by(|x, y| x.0.total_cmp(&y.0).then(y.1.cmp(&x.1)))?
        .1;
    let mut cols = vec![a, b, c];
    cols.sort_unstable();
    Some(cols)
}

/// Leaves out a yes/no flag (`member`, 0 or 1) when another input is an
/// exact function of it (`discount`, 10 for members, else 0): the formula
/// is then written with the value, `final = price * (1 - 0.01 * discount)`,
/// not with the flag, `-0.1 * price * (member - 10)`.
fn drop_flags_of_values(table: &Table, cols: &mut Vec<usize>) {
    let n = table.n_rows();
    let is_flag = |c: usize| {
        let v = &table.columns[c];
        v.contains(&1.0)
            && v.contains(&0.0)
            && v.iter().all(|&x| x == 0.0 || x == 1.0 || x.is_nan())
    };
    // The value `d` takes where the flag is 0 and where it is 1, if it
    // takes one value for each.
    let follows = |flag: usize, d: usize| {
        let mut seen = [None::<f64>; 2];
        (0..n).all(|r| {
            let (f, v) = (table.columns[flag][r], table.columns[d][r]);
            if f.is_nan() || v.is_nan() {
                return false;
            }
            let slot = &mut seen[usize::from(f == 1.0)];
            match *slot {
                None => {
                    *slot = Some(v);
                    true
                }
                Some(w) => w == v,
            }
        }) && seen[0] != seen[1]
    };
    let flags: Vec<usize> = cols
        .iter()
        .copied()
        .filter(|&f| is_flag(f))
        .filter(|&f| cols.iter().any(|&d| d != f && !is_flag(d) && follows(f, d)))
        .collect();
    cols.retain(|c| !flags.contains(c));
}

/// Columns looked at for [`ratio_pair`], best ranked first.
const RATIO_SHORTLIST: usize = 24;
/// Values the target and both columns of a ratio must take.
const RATIO_MIN_VALUES: usize = 20;
/// How closely the target must follow a ratio of two columns.
const RATIO_SCORE: f64 = 0.999;

/// Two columns `a`, `b` whose ratio `a / b` or share `a / (a + b)` the
/// target follows almost exactly, as an unemployment rate follows the
/// unemployed over the labour force.
fn ratio_pair(table: &Table, target: usize, ranked: &[usize]) -> Option<(usize, usize)> {
    let y = &table.columns[target];
    // Dates, and columns one input already follows, are no rates.
    if table.is_timestamp(target)
        || ranked
            .first()
            .is_none_or(|&c| input_score(&table.columns[c], y) >= RATIO_SCORE)
    {
        return None;
    }
    // Counts and rates take many values; flags and dates make flukes
    // (two dates a few minutes apart have a ratio of nearly 1).
    let many = |c: usize| distinct_values(&table.columns[c], RATIO_MIN_VALUES) >= RATIO_MIN_VALUES;
    if !many(target) {
        return None;
    }
    let short: Vec<usize> = ranked
        .iter()
        .copied()
        .filter(|&c| many(c) && !table.is_timestamp(c))
        .take(RATIO_SHORTLIST)
        .collect();
    let mut best: Option<(f64, usize, usize)> = None;
    let mut ratio = vec![0.0; y.len()];
    for &a in &short {
        for &b in &short {
            if a == b {
                continue;
            }
            let (xa, xb) = (&table.columns[a], &table.columns[b]);
            for share in [false, true] {
                if share && b < a {
                    // a / (a + b) and b / (a + b) add up to 1: one is enough.
                    continue;
                }
                for (r, v) in ratio.iter_mut().enumerate() {
                    let d = if share { xa[r] + xb[r] } else { xb[r] };
                    *v = if d != 0.0 { xa[r] / d } else { f64::NAN };
                }
                let score = correlation(&ratio, y).abs();
                if score.is_finite()
                    && score >= RATIO_SCORE
                    && best.is_none_or(|(s, _, _)| score > s)
                {
                    best = Some((score, a, b));
                }
            }
        }
    }
    best.map(|(_, a, b)| (a, b))
}

/// Columns with at most this many different values are treated as
/// categories (flags, codes, modes) when scoring inputs.
const MAX_INPUT_CATEGORIES: usize = 16;

/// Weight of the correlation ratio of a category column against the
/// correlation of a measurement.
const CATEGORY_DISCOUNT: f64 = 0.9;

/// How closely a column must follow what the best input leaves unexplained
/// to be added as an extra input.
const SECOND_FACTOR_SCORE: f64 = 0.98;

/// Rows from which [`ranked_inputs`] scores the columns side by side.
#[cfg(feature = "parallel")]
const PARALLEL_SCORE_ROWS: usize = 100_000;

/// The columns that may be inputs of `target`, best first.
///
/// Each column is scored by how well it predicts the target: the best
/// Pearson correlation with the target, its log or its square root, and for
/// columns with few values (flags, codes) the correlation ratio, which also
/// sees relations that are not straight lines (`speed + 100 * (mode - 1.5)^2`).
/// Columns equal to a better one are left out: they would only take a slot.
fn ranked_inputs(table: &Table, target: usize, skip: &[bool]) -> Vec<usize> {
    let y = &table.columns[target];
    let present = y.iter().filter(|v| v.is_finite()).count();
    let forms = TargetForms::new(y);
    let score = |c: usize| -> Option<(f64, usize)> {
        let x = &table.columns[c];
        if c == target
            || skip.get(c).copied().unwrap_or(false)
            || is_constant(x)
            || table.is_category(c)
        {
            return None;
        }
        // Only rows where every input is present are searched, so a column
        // missing in many of the target's rows would leave too few of them.
        let both = x
            .iter()
            .zip(y)
            .filter(|(a, b)| a.is_finite() && b.is_finite())
            .count();
        (both * 10 >= present * 8).then(|| (input_score_of(x, &forms), c))
    };
    // Each column on a core of its own on long columns, where scoring one
    // takes a while.
    #[cfg(feature = "parallel")]
    let mut scored: Vec<(f64, usize)> = if y.len() >= PARALLEL_SCORE_ROWS {
        use rayon::prelude::*;
        (0..table.columns.len())
            .into_par_iter()
            .filter_map(score)
            .collect()
    } else {
        (0..table.columns.len()).filter_map(score).collect()
    };
    #[cfg(not(feature = "parallel"))]
    let mut scored: Vec<(f64, usize)> = (0..table.columns.len()).filter_map(score).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut ranked: Vec<usize> = Vec::with_capacity(scored.len());
    for (_, c) in scored {
        if !ranked
            .iter()
            .any(|&k| same_values(&table.columns[k], &table.columns[c]))
        {
            ranked.push(c);
        }
    }
    ranked
}

/// A column left out of the first `taken` of `ranked` that explains what
/// the best input leaves: `target / best` (the second factor of a product,
/// such as a rate that varies little) or `target - fit(best)` (a small term
/// added to it). Plain correlation ranks such a column low, below columns
/// that merely look like the best one.
fn second_factor(table: &Table, target: usize, ranked: &[usize], taken: usize) -> Option<usize> {
    let &best = ranked.first()?;
    let y = &table.columns[target];
    let x0 = &table.columns[best];
    let ratio: Vec<f64> = y
        .iter()
        .zip(x0)
        .map(|(a, b)| if *b != 0.0 { a / b } else { f64::NAN })
        .collect();
    let residual = linear_residual(x0, y);
    let differences: Vec<Vec<f64>> = ranked
        .iter()
        .take(taken)
        .map(|&c| {
            y.iter()
                .zip(&table.columns[c])
                .map(|(a, b)| a - b)
                .collect()
        })
        .collect();
    // Only the next few are looked at: wide files have hundreds of columns,
    // and among so many one would follow the leftover by chance.
    let shortlist = ranked.len().min(taken * 4);
    ranked
        .get(taken..shortlist)?
        .iter()
        .map(|&c| {
            let x = &table.columns[c];
            let score = [
                correlation(x, &ratio).abs(),
                residual.as_ref().map_or(0.0, |r| correlation(x, r).abs()),
                // What one of the inputs taken leaves, as in a plain sum
                // (`total = offense + defense`) whose parts both rank below
                // columns that look like the total.
                differences
                    .iter()
                    .map(|d| correlation(x, d).abs())
                    .filter(|v| v.is_finite())
                    .fold(0.0, f64::max),
            ]
            .into_iter()
            .filter(|v| v.is_finite())
            .fold(0.0, f64::max);
            (score, c)
        })
        .filter(|&(score, _)| score >= SECOND_FACTOR_SCORE)
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, c)| c)
}

/// Two columns, at least one left out of the first `taken` of `ranked`,
/// whose product or ratio explains what the best input leaves (#184):
/// `y = x1 + x2 * x3`, where neither `x2` nor `x3` alone follows `y - x1`
/// and both rank below columns that only look like `x1`. Same bar as
/// [`second_factor`], so only a leftover that a pair follows almost exactly
/// adds them.
fn second_pair(
    table: &Table,
    target: usize,
    ranked: &[usize],
    taken: usize,
) -> Option<(usize, usize)> {
    // Every column is an input already in a narrow table; dates are no
    // sums of products.
    if ranked.len() <= taken + 1 || table.is_timestamp(target) {
        return None;
    }
    let &best = ranked.first()?;
    let y = &table.columns[target];
    let x0 = &table.columns[best];
    // A target the best input already follows needs nothing more.
    if input_score(x0, y) >= 0.9999 {
        return None;
    }
    let ratio: Vec<f64> = y
        .iter()
        .zip(x0)
        .map(|(a, b)| if *b != 0.0 { a / b } else { f64::NAN })
        .collect();
    let residual = linear_residual(x0, y)?;
    let shortlist = ranked.len().min(taken * 4);
    // Products and ratios of dates mean nothing (two dates a few minutes
    // apart have a ratio of nearly 1).
    let short: Vec<usize> = ranked
        .get(1..shortlist)?
        .iter()
        .copied()
        .filter(|&c| !table.is_timestamp(c))
        .collect();
    let mut best_pair: Option<(f64, usize, usize)> = None;
    let mut combined = vec![0.0; y.len()];
    for (i, &a) in short.iter().enumerate() {
        for &b in &short[i + 1..] {
            if ranked[..taken].contains(&a) && ranked[..taken].contains(&b) {
                continue;
            }
            let (xa, xb) = (&table.columns[a], &table.columns[b]);
            for op in 0..3 {
                for (r, v) in combined.iter_mut().enumerate() {
                    *v = match op {
                        0 => xa[r] * xb[r],
                        1 if xb[r] != 0.0 => xa[r] / xb[r],
                        2 if xa[r] != 0.0 => xb[r] / xa[r],
                        _ => f64::NAN,
                    };
                }
                let score = [
                    correlation(&combined, &residual).abs(),
                    correlation(&combined, &ratio).abs(),
                ]
                .into_iter()
                .filter(|v| v.is_finite())
                .fold(0.0, f64::max);
                if score >= SECOND_FACTOR_SCORE && best_pair.is_none_or(|(s, _, _)| score > s) {
                    best_pair = Some((score, a, b));
                }
            }
        }
    }
    best_pair.map(|(_, a, b)| (a, b))
}

/// How well column `x` predicts `y`, from 0 to 1.
fn input_score(x: &[f64], y: &[f64]) -> f64 {
    input_score_of(x, &TargetForms::new(y))
}

/// A target as inputs are ranked against it: as it is, its logarithm and
/// its square root, worked out once for all the columns scored.
pub(crate) struct TargetForms<'a> {
    y: &'a [f64],
    ln: Vec<f64>,
    sqrt: Vec<f64>,
}

impl<'a> TargetForms<'a> {
    pub(crate) fn new(y: &'a [f64]) -> TargetForms<'a> {
        TargetForms {
            y,
            ln: y.iter().map(|v| v.abs().ln()).collect(),
            sqrt: y.iter().map(|v| v.abs().sqrt()).collect(),
        }
    }
}

/// [`input_score`] of `x` against a target's [`TargetForms`].
pub(crate) fn input_score_of(x: &[f64], target: &TargetForms) -> f64 {
    let y = target.y;
    let mut s = [
        correlation(x, y),
        correlation(x, &target.ln),
        correlation(x, &target.sqrt),
    ]
    .into_iter()
    .map(f64::abs)
    .filter(|v| v.is_finite())
    .fold(0.0, f64::max);
    // Discounted: a formula is more likely over a column that follows the
    // target than over a code that only groups its values.
    if distinct_values(x, MAX_INPUT_CATEGORIES + 1) <= MAX_INPUT_CATEGORIES {
        s = s.max(CATEGORY_DISCOUNT * correlation_ratio(x, y));
    }
    s
}

/// The correlation ratio of `y` on the categories of `x`: the square root
/// of the share of the variance of `y` explained by its mean in each
/// category, less what that many categories explain by chance. 1 when `x`
/// alone fixes `y`, whatever the shape of the relation.
pub(crate) fn correlation_ratio(x: &[f64], y: &[f64]) -> f64 {
    let mut groups: Vec<(f64, f64, usize)> = Vec::new(); // value, sum of y, count
    let (mut sum, mut sum2, mut n) = (0.0, 0.0, 0usize);
    for (&a, &b) in x.iter().zip(y) {
        if !(a.is_finite() && b.is_finite()) {
            continue;
        }
        match groups.iter_mut().find(|g| g.0 == a) {
            Some(g) => {
                g.1 += b;
                g.2 += 1;
            }
            None => groups.push((a, b, 1)),
        }
        sum += b;
        sum2 += b * b;
        n += 1;
    }
    // With few rows per category, the means differ by chance: a category
    // with one row "explains" it perfectly. Ask for several rows each.
    let k = groups.len();
    if k < 2 || k * 4 > n {
        return 0.0;
    }
    let mean = sum / n as f64;
    let total = sum2 - n as f64 * mean * mean;
    if total <= 0.0 {
        return 0.0;
    }
    let between: f64 = groups
        .iter()
        .map(|g| {
            let m = g.1 / g.2 as f64;
            g.2 as f64 * (m - mean) * (m - mean)
        })
        .sum();
    // Adjusted for the number of categories, as the adjusted R² is: k
    // categories explain about (k - 1) / (n - 1) of anything by chance.
    let eta2 = (between / total).clamp(0.0, 1.0);
    let adjusted = 1.0 - (1.0 - eta2) * (n - 1) as f64 / (n - k) as f64;
    adjusted.clamp(0.0, 1.0).sqrt()
}

/// Whether two columns hold the same value (or both nothing) in every row.
fn same_values(a: &[f64], b: &[f64]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| x == y || (!x.is_finite() && !y.is_finite()))
}

/// `y - (a + b * x)` for the least-squares line, or `None` when it cannot
/// be fitted.
fn linear_residual(x: &[f64], y: &[f64]) -> Option<Vec<f64>> {
    let pairs = x
        .iter()
        .zip(y)
        .filter(|(a, b)| a.is_finite() && b.is_finite());
    let (mut n, mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (a, b) in pairs {
        n += 1.0;
        sx += a;
        sy += b;
        sxx += a * a;
        sxy += a * b;
    }
    let d = n * sxx - sx * sx;
    if n < 3.0 || d == 0.0 {
        return None;
    }
    let slope = (n * sxy - sx * sy) / d;
    let intercept = (sy - slope * sx) / n;
    Some(
        x.iter()
            .zip(y)
            .map(|(a, b)| b - (intercept + slope * a))
            .collect(),
    )
}

fn is_constant(x: &[f64]) -> bool {
    let mut finite = x.iter().filter(|v| v.is_finite());
    match finite.next() {
        None => true,
        Some(first) => finite.all(|v| v == first),
    }
}

/// Pearson correlation between `x` and `f(y)` over rows where both are finite.
/// Columns of the other columns from which a table is wide enough for
/// [`unrelated_in_wide_table`] to leave columns out.
pub const WIDE_TABLE_COLUMNS: usize = 200;

/// Whether `target` of a table with at least [`WIDE_TABLE_COLUMNS`] other
/// numeric columns follows none of them: its correlation with each (as the
/// search ranks inputs, or with the distance of the input from its mean,
/// for `x^2`) stays near what that many unrelated columns give by chance.
/// Such a column is not searched, and the report lists it (#414). A sum of
/// many columns follows each of them too little to be found this way, so
/// on a table this wide it is left out as well.
pub fn unrelated_in_wide_table(table: &Table, target: usize) -> bool {
    WideScreen::new(table).is_some_and(|w| w.unrelated(table, target))
}

/// [`unrelated_in_wide_table`] for every column: whether each is left out.
pub fn unrelated_columns(table: &Table) -> Vec<bool> {
    let n = table.columns.len();
    let Some(wide) = WideScreen::new(table) else {
        return vec![false; n];
    };
    let one = |t: usize| wide.unrelated(table, t);
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(one).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        (0..n).map(one).collect()
    }
}

/// What [`unrelated_in_wide_table`] needs of every column, worked out once.
struct WideScreen {
    /// The numeric columns that aren't constant.
    others: Vec<usize>,
    /// Each column's distance from its mean (for `x^2`), by column.
    distance: Vec<Vec<f64>>,
    /// Whether a column has few enough values to be compared by group.
    few: Vec<bool>,
}

impl WideScreen {
    /// `None` when the table isn't wide enough to leave columns out.
    fn new(table: &Table) -> Option<WideScreen> {
        let others: Vec<usize> = (0..table.columns.len())
            .filter(|&c| !table.is_category(c) && !is_constant(&table.columns[c]))
            .collect();
        // The target itself is among them: a table this wide has one more.
        if others.len() <= WIDE_TABLE_COLUMNS {
            return None;
        }
        let mut distance = vec![Vec::new(); table.columns.len()];
        let mut few = vec![false; table.columns.len()];
        for &c in &others {
            let x = &table.columns[c];
            let (sum, count) = x
                .iter()
                .filter(|v| v.is_finite())
                .fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
            let mean = sum / count.max(1) as f64;
            distance[c] = x.iter().map(|v| (v - mean).abs()).collect();
            few[c] = distinct_values(x, MAX_INPUT_CATEGORIES + 1) <= MAX_INPUT_CATEGORIES;
        }
        Some(WideScreen {
            others,
            distance,
            few,
        })
    }

    fn unrelated(&self, table: &Table, target: usize) -> bool {
        let y = &table.columns[target];
        let others = self.others.iter().filter(|&&c| c != target);
        if self.others.len() - usize::from(self.others.contains(&target)) < WIDE_TABLE_COLUMNS
            || distinct_values(y, 3) < 3
            || table.is_category(target)
        {
            return false;
        }
        let n = y.iter().filter(|v| v.is_finite()).count().max(2) as f64;
        // The largest of that many correlations of unrelated columns is
        // about sqrt(2 ln k / n); half as much again, and at least 0.3, is a
        // relation.
        let k = (self.others.len() - 1) as f64;
        let needed = (1.5 * (2.0 * k.ln() / n).sqrt()).max(0.3);
        // The target as the search ranks inputs against it: as it is, its
        // logarithm and its square root.
        let transformed: [Vec<f64>; 3] = [
            y.clone(),
            y.iter().map(|v| v.abs().ln()).collect(),
            y.iter().map(|v| v.abs().sqrt()).collect(),
        ];
        let high = |x: &[f64]| transformed.iter().any(|t| pearson(x, t).abs() >= needed);
        let follows = |c: usize| {
            let x = &table.columns[c];
            high(x)
                || high(&self.distance[c])
                || self.few[c] && CATEGORY_DISCOUNT * correlation_ratio(x, y) >= needed
        };
        !others.copied().any(follows)
    }
}

/// The correlation of `x` and `y` on the rows where both are finite; 0 on
/// fewer than 3.
fn pearson(x: &[f64], y: &[f64]) -> f64 {
    let (mut n, mut sx, mut sy) = (0usize, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        if a.is_finite() && b.is_finite() {
            n += 1;
            sx += a;
            sy += b;
        }
    }
    if n < 3 {
        return 0.0;
    }
    let (mx, my) = (sx / n as f64, sy / n as f64);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        if a.is_finite() && b.is_finite() {
            sxy += (a - mx) * (b - my);
            sxx += (a - mx) * (a - mx);
            syy += (b - my) * (b - my);
        }
    }
    let r = sxy / (sxx * syy).sqrt();
    if r.is_finite() {
        r
    } else {
        0.0
    }
}

/// The correlation of `x` and `y` on the rows where both are finite (NaN
/// when either is constant there), 0 on fewer than 3 rows.
fn correlation(x: &[f64], y: &[f64]) -> f64 {
    // Summed in row order from -0.0, as `Iterator::sum` does, without
    // copying the pairs.
    let both = || {
        x.iter()
            .zip(y)
            .filter(|(a, b)| a.is_finite() && b.is_finite())
    };
    let (mut n, mut sx, mut sy) = (0usize, -0.0, -0.0);
    for (a, b) in both() {
        n += 1;
        sx += a;
        sy += b;
    }
    if n < 3 {
        return 0.0;
    }
    let (mx, my) = (sx / n as f64, sy / n as f64);
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (a, b) in both() {
        sxy += (a - mx) * (b - my);
        sxx += (a - mx) * (a - mx);
        syy += (b - my) * (b - my);
    }
    sxy / (sxx * syy).sqrt()
}

/// `k` subsets of about `size` rows each, interleaved so they barely overlap.
/// Rows in each small sample tried when no formula fits every row.
const SMALL_SUBSET: usize = 8;

/// `k` samples of `size` rows, picked with a fixed pseudo-random sequence so
/// results are reproducible.
fn samples(rows: &[usize], size: usize, k: usize) -> Vec<Vec<usize>> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..k)
        .map(|_| {
            let mut picked: Vec<usize> = Vec::with_capacity(size);
            while picked.len() < size.min(rows.len()) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let r = rows[(state % rows.len() as u64) as usize];
                if !picked.contains(&r) {
                    picked.push(r);
                }
            }
            picked.sort_unstable();
            picked
        })
        .collect()
}

fn subsets(rows: &[usize], size: usize, k: usize) -> Vec<Vec<usize>> {
    if rows.len() <= size {
        return vec![rows.to_vec()];
    }
    (0..k)
        .map(|offset| {
            let step = (rows.len() / size).max(1);
            rows.iter()
                .skip(offset * step / k.max(1) + offset)
                .step_by(step)
                .take(size)
                .copied()
                .collect()
        })
        .collect()
}

/// Divisors tried for integer division and remainder: small numbers, and
/// the bases of clocks, angles, codes and computer sizes.
const DIVISORS: [f64; 27] = [
    2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0, 16.0, 20.0, 24.0, 25.0, 32.0, 50.0, 60.0,
    64.0, 100.0, 128.0, 256.0, 360.0, 1000.0, 1024.0, 3600.0, 10000.0, 86400.0,
];

/// Divisors up to this also get every offset, as in `(x + 3) div 4`.
const MAX_OFFSET_DIVISOR: f64 = 12.0;

/// Rows needed to look for an integer formula: with a few rows, some
/// offset and divisor always fit (when looking for a second formula among
/// the handful of rows that break the first one).
const MIN_INTEGER_ROWS: usize = 12;

/// Rows used to choose the integer formulas, which are then checked on
/// every row by the caller.
const INTEGER_FIT_ROWS: usize = 200;

/// Formulas of the form `a + b * ((x + c) div d)` and `a + b * ((x + c) mod
/// d)` for whole-number columns: the best one for each input, with whole
/// `a` and `b` fitted robustly (least squares for `b`, the median for `a`)
/// so that a few wrong rows do not shift them. Empty unless the target and
/// the input hold whole numbers in `rows`.
fn integer_formulas(
    table: &Table,
    inputs: &[usize],
    target: usize,
    rows: &[usize],
    ops: &[BinaryOp],
) -> Vec<Expr> {
    let whole = |c: usize| {
        rows.iter().all(|&r| {
            let v = table.columns[c][r];
            v.fract() == 0.0 && v.abs() < 1e15
        })
    };
    if ops.is_empty() || rows.len() < MIN_INTEGER_ROWS || !whole(target) {
        return Vec::new();
    }
    let sample = spread(rows, INTEGER_FIT_ROWS);
    let y: Vec<f64> = sample.iter().map(|&r| table.columns[target][r]).collect();
    // A column binned in steps of its own (a wind direction to the nearest
    // 15 degrees, `15 * ((dir + 7) div 15)`): its values are all multiples
    // of that step apart, which is tried as a divisor with every offset, so
    // that rounding to the nearest step is found as well as down.
    let step = whole_step(table, target, rows);
    let mut divisors = DIVISORS.to_vec();
    if let Some(s) = step.filter(|s| !DIVISORS.contains(s)) {
        divisors.push(s);
    }
    let mut out = Vec::new();
    for &input in inputs.iter().filter(|&&c| whole(c)) {
        let x: Vec<f64> = sample.iter().map(|&r| table.columns[input][r]).collect();
        // (matched rows of the sample, complexity, formula)
        let mut best: Option<(usize, usize, Expr)> = None;
        for &d in &divisors {
            let offsets = if d <= MAX_OFFSET_DIVISOR || step == Some(d) && d <= MAX_STEP_OFFSETS {
                d as usize
            } else {
                1
            };
            for c in (0..offsets).map(|c| c as f64) {
                for &op in ops {
                    let f: Vec<f64> = x.iter().map(|&v| op.apply(v + c, d)).collect();
                    for (a, b) in whole_lines(&f, &y) {
                        let matched = f
                            .iter()
                            .zip(&y)
                            .filter(|(fv, yv)| a + b * **fv == **yv)
                            .count();
                        let formula = integer_formula(input, op, c, d, a, b);
                        let complexity = formula.complexity();
                        let better = best.as_ref().is_none_or(|(m, k, _)| {
                            matched > *m || matched == *m && complexity < *k
                        });
                        if better {
                            best = Some((matched, complexity, formula));
                        }
                    }
                }
            }
        }
        // A digit group in the middle (`minutes = (seconds mod 3600) div
        // 60`): the remainder by one divisor, divided by a smaller one.
        let both = ops.contains(&BinaryOp::Mod) && ops.contains(&BinaryOp::IntDiv);
        if both && best.as_ref().is_none_or(|(m, _, _)| *m < sample.len()) {
            for &outer in &divisors {
                for &inner in divisors.iter().filter(|&&d| d < outer && outer % d == 0.0) {
                    let matched = x
                        .iter()
                        .zip(&y)
                        .filter(|&(&v, &yv)| {
                            BinaryOp::IntDiv.apply(BinaryOp::Mod.apply(v, outer), inner) == yv
                        })
                        .count();
                    if best.as_ref().is_none_or(|(m, _, _)| matched > *m) {
                        let formula = Expr::binary(
                            BinaryOp::IntDiv,
                            Expr::binary(BinaryOp::Mod, Expr::Var(input), Expr::Const(outer)),
                            Expr::Const(inner),
                        );
                        best = Some((matched, formula.complexity(), formula));
                    }
                }
            }
        }
        // Worth checking on every row only if it fits most of the sample.
        if let Some((matched, _, formula)) = best {
            if matched * 2 > sample.len() {
                out.push(formula);
            }
        }
    }
    out
}

/// A column of decimals written in steps coarser than its last decimal
/// (scores to the nearest half star, `0.5 * ((x + 0.25) div 0.5)`) from
/// one input: rounded to the nearest step, down or up. The step is the one
/// between the column's own values.
fn step_formulas(table: &Table, inputs: &[usize], target: usize, rows: &[usize]) -> Vec<Expr> {
    let Some(d) = table.decimals.get(target).copied().flatten() else {
        return Vec::new();
    };
    if d == 0 || d > 6 || rows.len() < MIN_INTEGER_ROWS {
        return Vec::new();
    }
    let unit = 10f64.powi(-(d as i32));
    let y = &table.columns[target];
    // The values in units of the last decimal, and the step between them.
    let mut units: Vec<i64> = rows.iter().map(|&r| (y[r] / unit).round() as i64).collect();
    units.sort_unstable();
    units.dedup();
    if units.len() < 3 {
        return Vec::new();
    }
    let gcd = |mut a: i64, mut b: i64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a.abs()
    };
    let step_units = units.windows(2).fold(0, |g, w| gcd(g, w[1] - w[0]));
    if step_units < 2 {
        return Vec::new();
    }
    let step = step_units as f64 * unit;
    let sample = spread(rows, INTEGER_FIT_ROWS);
    let mut out = Vec::new();
    for &input in inputs {
        let x = &table.columns[input];
        // Up: the smallest unit of the input below a whole step.
        let x_unit = table
            .decimals
            .get(input)
            .copied()
            .flatten()
            .map_or(1e-9, |dx| 10f64.powi(-(dx as i32)));
        let offsets = [step / 2.0, 0.0, step - x_unit];
        let best = offsets
            .iter()
            .map(|&c| {
                let matched = sample
                    .iter()
                    .filter(|&&r| {
                        let f = step * ((x[r] + c) / step).floor();
                        (f - y[r]).abs() <= unit / 2.0
                    })
                    .count();
                (matched, c)
            })
            .max_by_key(|&(m, _)| m);
        if let Some((matched, c)) = best {
            if matched * 2 > sample.len() {
                let mut inner = Expr::Var(input);
                if c != 0.0 {
                    let c = (c / x_unit.min(unit)).round() * x_unit.min(unit);
                    inner = Expr::binary(BinaryOp::Add, inner, Expr::Const(c));
                }
                let e = Expr::binary(BinaryOp::IntDiv, inner, Expr::Const(step));
                out.push(Expr::binary(BinaryOp::Mul, Expr::Const(step), e));
            }
        }
    }
    out
}

/// Steps up to this get every offset in [`integer_formulas`] (a compass
/// in degrees).
const MAX_STEP_OFFSETS: f64 = 360.0;

/// The step between the values of a column of whole numbers, when it has a
/// few values all a multiple of one step above 1 apart (`0, 15, 30…`).
fn whole_step(table: &Table, target: usize, rows: &[usize]) -> Option<f64> {
    let y = &table.columns[target];
    let mut values: Vec<i64> = rows.iter().map(|&r| y[r] as i64).collect();
    values.sort_unstable();
    values.dedup();
    if values.len() < 3 {
        return None;
    }
    let gcd = |mut a: i64, mut b: i64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a.abs()
    };
    let step = values.windows(2).fold(0, |g, w| gcd(g, w[1] - w[0]));
    (step >= 2).then_some(step as f64)
}

/// Whole numbers `a` and `b` worth trying for `y ≈ a + b * f`, if `f` takes
/// at least two values: `b` from least squares, and `1` and `-1`, which
/// least squares misses when a few rows are far off (line `91` for station
/// `905`); `a` is the median of `y - b * f`.
fn whole_lines(f: &[f64], y: &[f64]) -> Vec<(f64, f64)> {
    let n = f.len() as f64;
    let mf = f.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let (mut sfy, mut sff) = (0.0, 0.0);
    for (fv, yv) in f.iter().zip(y) {
        sfy += (fv - mf) * (yv - my);
        sff += (fv - mf) * (fv - mf);
    }
    if sff.is_nan() || sff <= 0.0 {
        return Vec::new();
    }
    let mut slopes = vec![1.0, -1.0];
    let fitted = (sfy / sff).round();
    if fitted != 0.0 && fitted.is_finite() && !slopes.contains(&fitted) {
        slopes.insert(0, fitted);
    }
    slopes
        .into_iter()
        .map(|b| {
            let mut rest: Vec<f64> = f.iter().zip(y).map(|(fv, yv)| yv - b * fv).collect();
            rest.sort_by(f64::total_cmp);
            (rest[rest.len() / 2], b)
        })
        .collect()
}

/// `a + b * ((x + c) op d)`, leaving out what is 0 or 1.
fn integer_formula(input: usize, op: BinaryOp, c: f64, d: f64, a: f64, b: f64) -> Expr {
    let mut inner = Expr::Var(input);
    if c != 0.0 {
        inner = Expr::binary(BinaryOp::Add, inner, Expr::Const(c));
    }
    let mut e = Expr::binary(op, inner, Expr::Const(d));
    if b == -1.0 {
        e = Expr::unary(crate::expr::UnaryOp::Neg, e);
    } else if b != 1.0 {
        e = Expr::binary(BinaryOp::Mul, Expr::Const(b), e);
    }
    if a != 0.0 {
        e = Expr::binary(BinaryOp::Add, Expr::Const(a), e);
    }
    e
}

/// At most `size` evenly spread rows.
fn spread(rows: &[usize], size: usize) -> Vec<usize> {
    if rows.len() <= size {
        return rows.to_vec();
    }
    (0..size).map(|i| rows[i * rows.len() / size]).collect()
}

fn remap_vars(e: &Expr, map: &[usize]) -> Expr {
    match e {
        Expr::Var(i) => Expr::Var(map[*i]),
        Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => Expr::unary(*op, remap_vars(a, map)),
        Expr::Binary(op, a, b) => Expr::binary(*op, remap_vars(a, map), remap_vars(b, map)),
    }
}

/// The columns `e` reads, each once: the cells of a row to copy before
/// evaluating it there (on a table of a thousand columns, the others would
/// take most of the time).
pub(crate) fn formula_inputs(e: &Expr) -> Vec<usize> {
    let mut vars = Vec::new();
    collect_vars(e, &mut vars);
    vars.sort_unstable();
    vars.dedup();
    vars
}

pub(crate) fn collect_vars(e: &Expr, out: &mut Vec<usize>) {
    match e {
        Expr::Var(i) => out.push(*i),
        Expr::Const(_) | Expr::Param(_) => {}
        Expr::Unary(_, a) => collect_vars(a, out),
        Expr::Binary(_, a, b) => {
            collect_vars(a, out);
            collect_vars(b, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `columns` random whole numbers from 1 to 99 on 200 rows, then
    /// `total = c3 + c7`.
    fn wide_table(columns: usize) -> Table {
        let mut seed = 4u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (1 + seed % 99) as f64
        };
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); columns];
        for _ in 0..200 {
            for c in &mut cols {
                c.push(next());
            }
        }
        let total: Vec<f64> = (0..200).map(|r| cols[3][r] + cols[7][r]).collect();
        cols.push(total);
        let mut names: Vec<String> = (0..columns).map(|i| format!("c{i}")).collect();
        names.push("total".into());
        Table {
            names,
            columns: cols,
            ..Table::default()
        }
    }

    #[test]
    fn a_very_wide_table_leaves_out_the_columns_no_other_follows() {
        // #414: 300 random columns and a sum of two of them.
        let wide = wide_table(300);
        let total = 300;
        assert!(!unrelated_in_wide_table(&wide, total));
        assert!(!unrelated_in_wide_table(&wide, 3));
        assert!(unrelated_in_wide_table(&wide, 0));
        let found = scan(&wide, &ScanConfig::with_depth(Depth::Fast));
        assert!(found.iter().any(|d| d.target == total && d.matched == 200));
        // Below 200 other columns, nothing is left out.
        let narrow = wide_table(150);
        assert!((0..=150).all(|c| !unrelated_in_wide_table(&narrow, c)));
    }

    #[test]
    fn depths_are_named_and_set_the_search() {
        for d in Depth::ALL {
            assert_eq!(d.as_str().parse::<Depth>(), Ok(d));
        }
        assert_eq!(" Fast ".parse::<Depth>(), Ok(Depth::Fast));
        assert!("deepest".parse::<Depth>().is_err());
        let fast = ScanConfig::with_depth(Depth::Fast);
        assert_eq!(fast.search.max_size, 4);
        assert!(fast.quick_look() && fast.deeper().is_none());
        let normal = ScanConfig::with_depth(Depth::Normal);
        assert_eq!(
            normal.search.max_size,
            ScanConfig::default().search.max_size
        );
        assert!(normal.deeper().is_none());
        let deeper = ScanConfig::with_depth(Depth::Deep).deeper().unwrap();
        assert_eq!(deeper.search.max_size, 6);
        assert_eq!(deeper.search.max_params, 2);
        assert_eq!(deeper.max_formulas, 3);
        assert!(deeper.deeper().is_none());
    }

    /// Cant of a track: `120 * 1000 / radius` on the curves (kind 1), noise
    /// on the straight and transition parts (kinds 0 and 2), so no formula
    /// holds on 90% of the rows.
    fn curves() -> Table {
        let n = 200;
        let kind: Vec<f64> = (0..n).map(|i| [1.0, 1.0, 0.0, 1.0, 2.0][i % 5]).collect();
        let radius: Vec<f64> = (0..n)
            .map(|i| 300.0 + ((i * 37) % 23) as f64 * 25.0)
            .collect();
        let speed: Vec<f64> = (0..n).map(|i| 40.0 + ((i * 13) % 17) as f64).collect();
        let cant: Vec<f64> = (0..n)
            .map(|i| {
                if kind[i] == 1.0 {
                    120_000.0 / radius[i]
                } else {
                    ((i * 7919) % 97) as f64 + 0.5
                }
            })
            .collect();
        Table {
            names: ["kind", "radius", "speed", "cant"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![kind, radius, speed, cant],
            decimals: vec![Some(0), Some(0), Some(0), None],
            ..Table::default()
        }
    }

    #[test]
    fn keeps_a_formula_that_holds_on_a_group_as_a_near_miss() {
        let table = curves();
        let config = ScanConfig::default();
        let events = std::sync::Mutex::new(Vec::new());
        let e = explain_column_detailed(&table, 3, &config, &[], &|ev| {
            events.lock().unwrap().push(ev)
        });
        assert!(e.found.is_none());
        let miss = e.near_misses.first().expect("a near miss");
        assert!(
            miss.formula_text.contains("120000"),
            "{}",
            miss.formula_text
        );
        assert!(miss.inputs.contains(&1), "{}", miss.formula_text);
        assert_eq!(miss.reason, Rejection::Coverage { needed: 0.9 });
        assert!(
            (miss.match_ratio() - 0.6).abs() < 0.01,
            "{}",
            miss.match_ratio()
        );
        let rule = miss.holds_when.as_ref().expect("a rule");
        assert_eq!(rule.column, 0);
        assert_eq!(rule.condition, Condition::OneOf(vec![1.0]));
        let events = events.into_inner().unwrap();
        assert!(matches!(
            events.first(),
            Some(ScanEvent::Started { target: 3, .. })
        ));
        assert!(events.iter().any(|e| matches!(e, ScanEvent::Best { .. })));
        assert!(matches!(
            events.last(),
            Some(ScanEvent::Done {
                target: 3,
                found: false,
                near_misses: 1..
            })
        ));
    }

    #[test]
    fn a_few_classes_binned_from_a_measurement_are_no_near_miss() {
        // Like cylinders against displacement: 4, 6 or 8, mostly 4, set by
        // bins of a measurement with overlaps. A wiggly function can land
        // near the classes on most rows; that is a binning, not a lead (#196).
        let n = 300;
        let x: Vec<f64> = (0..n)
            .map(|i| 70.0 + ((i * 37) % 101) as f64 * 3.8 + ((i * 13) % 7) as f64)
            .collect();
        let y: Vec<f64> = (0..n)
            .map(|i| {
                let jitter = ((i * 29) % 17) as f64 * 6.0;
                match x[i] + jitter {
                    v if v < 250.0 => 4.0,
                    v if v < 360.0 => 6.0,
                    _ => 8.0,
                }
            })
            .collect();
        let other: Vec<f64> = (0..n).map(|i| ((i * 53) % 89) as f64).collect();
        let table = Table {
            names: ["displacement", "weight", "cylinders"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![x, other, y],
            decimals: vec![Some(0), Some(0), Some(0)],
            ..Table::default()
        };
        let e = explain_column_detailed(&table, 2, &ScanConfig::default(), &[], &|_| {});
        assert!(e.found.is_none());
        let shown: Vec<&str> = e
            .near_misses
            .iter()
            .map(|m| m.formula_text.as_str())
            .collect();
        assert!(shown.is_empty(), "{shown:?}");
    }

    #[test]
    fn searches_the_rows_that_differ_from_the_usual_value() {
        // Zero on 7 rows in 10 (a cant on straight track), 3 * a + 1 on the
        // others, with nothing in the table to tell them apart.
        let n = 300;
        let a: Vec<f64> = (0..n).map(|i| ((i * 37) % 101) as f64 + 2.0).collect();
        let b: Vec<f64> = (0..n).map(|i| ((i * 53) % 89) as f64).collect();
        let y: Vec<f64> = (0..n)
            .map(|i| {
                if (i * 7) % 10 < 7 {
                    0.0
                } else {
                    3.0 * a[i] + 1.0
                }
            })
            .collect();
        let table = Table {
            names: ["a", "b", "y"].iter().map(|s| s.to_string()).collect(),
            columns: vec![a, b, y],
            decimals: vec![Some(0), Some(0), Some(0)],
            ..Table::default()
        };
        let e = explain_column_detailed(&table, 2, &ScanConfig::default(), &[], &|_| {});
        assert!(e.found.is_none());
        let miss = e
            .near_misses
            .iter()
            .find(|m| m.reason.code() == "other_values")
            .expect("a formula for the other rows");
        assert_eq!(miss.formula_text, "3 * a + 1");
        assert_eq!((miss.matched, miss.checked), (90, 90));
        assert_eq!(
            miss.reason,
            Rejection::OtherValues {
                usual: 0.0,
                rows: 210
            }
        );
    }

    #[test]
    fn a_stopped_scan_searches_nothing_more() {
        use crate::Stop;
        let table = invoices();
        let stop = Stop::new();
        let mut config = ScanConfig::default();
        config.search.stop = stop.clone();
        assert!(!scan(&table, &config).is_empty());
        stop.stop();
        let r = scan_detailed(&table, &config, &|_| {});
        assert!(r.derived.is_empty());
        assert_eq!(r.stopped, vec![0, 1, 2, 3]);
        let q = crate::scan_quick(&table, &config, 5, |_, _| {});
        assert!(q.derived.is_empty());
        assert_eq!(q.stopped, vec![0, 1, 2, 3]);
        assert!(q.not_searched.is_empty());
        let mut late = ScanConfig::default();
        late.search.stop = Stop::new().with_time_limit(std::time::Duration::ZERO);
        assert!(scan(&table, &late).is_empty());
    }

    #[test]
    fn scan_detailed_finds_what_scan_finds() {
        let table = invoices();
        let config = ScanConfig::default();
        let plain = scan(&table, &config);
        let detailed = scan_detailed(&table, &config, &|_| {});
        let text =
            |d: &[DerivedColumn]| d.iter().map(|d| d.formula_text.clone()).collect::<Vec<_>>();
        assert_eq!(text(&plain), text(&detailed.derived));
    }

    fn invoices() -> Table {
        // price, quantity, subtotal = price * quantity, total = subtotal * 1.21
        // rounded to 2 decimals; row 7 was edited by hand.
        let price = [
            10.0, 5.5, 3.2, 8.0, 1.25, 99.9, 12.3, 7.0, 0.99, 45.0, 2.5, 18.75,
        ];
        let quantity = [2.0, 4.0, 1.0, 3.0, 10.0, 1.0, 5.0, 6.0, 12.0, 2.0, 8.0, 3.0];
        let subtotal: Vec<f64> = price.iter().zip(&quantity).map(|(p, q)| p * q).collect();
        let mut total: Vec<f64> = subtotal
            .iter()
            .map(|s| (s * 1.21 * 100.0).round() / 100.0)
            .collect();
        total[7] = 50.0;
        Table {
            names: ["price", "quantity", "subtotal", "total"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![price.to_vec(), quantity.to_vec(), subtotal, total],
            decimals: vec![Some(2), Some(0), Some(2), Some(2)],
            ..Table::default()
        }
    }

    /// Trains numbered 9001 to 9120, with a service number, the line it
    /// runs on (the hundreds digit) and the number of one of its coaches.
    fn trains() -> Table {
        let train: Vec<f64> = (0..120).map(|i| 9001.0 + i as f64).collect();
        let service: Vec<f64> = (0..120)
            .map(|i| 100.0 * (1 + (i * i * 7919 + 3) % 13 % 5) as f64 + ((i * 37) % 100) as f64)
            .collect();
        let line: Vec<f64> = service.iter().map(|s| (s / 100.0).floor()).collect();
        let coach: Vec<f64> = train
            .iter()
            .map(|t| 9500.0 + ((t - 9000.0 + 3.0) / 4.0).floor())
            .collect();
        let car: Vec<f64> = train.iter().map(|t| t % 4.0 + 1.0).collect();
        Table {
            names: ["train", "service", "line", "coach", "car"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![train, service, line, coach, car],
            decimals: vec![Some(0); 5],
            ..Table::default()
        }
    }

    #[test]
    fn finds_integer_division_and_remainder() {
        let table = trains();
        let config = ScanConfig::default();
        let formula = |t: usize| {
            let d = explain_column(&table, t, &config).expect("derived");
            assert!(
                d.exceptions.is_empty(),
                "{}: {:?}",
                d.formula_text,
                d.exceptions
            );
            d.formula_text
        };
        assert_eq!(formula(2), "service div 100");
        assert_eq!(formula(3), "7250 + (train + 3) div 4");
        assert_eq!(formula(4), "1 + train mod 4");
    }

    #[test]
    fn a_column_binned_in_steps_of_its_own_is_found() {
        // A wind direction to the nearest 15 degrees.
        let dir: Vec<f64> = (0..300).map(|i| ((i * 37 + i * i) % 361) as f64).collect();
        let bin: Vec<f64> = dir
            .iter()
            .map(|d| 15.0 * ((d + 7.0) / 15.0).floor())
            .collect();
        let table = Table {
            names: vec!["dir".into(), "bin".into()],
            columns: vec![dir, bin],
            decimals: vec![Some(0); 2],
            ..Table::default()
        };
        let d = explain_column(&table, 1, &ScanConfig::default()).expect("derived");
        assert_eq!(d.formula_text, "15 * ((dir + 7) div 15)");
        assert_eq!(d.matched, 300);
    }

    #[test]
    fn cuts_and_usual_values_match_reading_every_row() {
        // The sorted counts give what reading all rows for each cut or
        // value gave (#290), with repeated values and overlapping groups.
        let x: Vec<f64> = (0..400).map(|i| ((i * 37) % 101) as f64 / 4.0).collect();
        let y: Vec<f64> = (0..400).map(|i| ((i * 13) % 7) as f64 * 0.5).collect();
        let table = Table {
            names: vec!["x".into(), "y".into()],
            columns: vec![x.clone(), y.clone()],
            decimals: vec![Some(2), Some(1)],
            ..Table::default()
        };
        let config = ScanConfig::default();
        let rows: Vec<usize> = (0..400).collect();
        let tolerance = row_tolerance(&table, 1, &config);
        let mut counts: Vec<(f64, usize)> = Vec::new();
        for &r in &rows {
            match counts
                .iter_mut()
                .find(|(v, _)| (*v - y[r]).abs() <= tolerance(r))
            {
                Some((_, n)) => *n += 1,
                None => counts.push((y[r], 1)),
            }
        }
        let &(usual, _) = counts.iter().max_by_key(|(_, n)| *n).unwrap();
        let unusual = rows
            .iter()
            .filter(|&&r| (y[r] - usual).abs() > tolerance(r))
            .count();
        let exceptions = [3, 5, 8];
        let explained = rows
            .iter()
            .filter(|&&r| (y[r] - usual).abs() > tolerance(r) && !exceptions.contains(&r))
            .count();
        assert_eq!(
            unusual_rows_explained(&table, 1, &config, &rows, &exceptions),
            Some((explained, unusual))
        );

        let (main, other): (Vec<usize>, Vec<usize>) = rows.iter().partition(|&&r| r % 3 != 0);
        let split = split_rule(&table, 1, &main, &other);
        let total = rows.len() as f64;
        let mut best: Option<f64> = None;
        for &t in other.iter().map(|&r| &x[r]) {
            for at_most in [true, false] {
                let is_other = |v: f64| if at_most { v <= t } else { v >= t };
                let hits = main.iter().filter(|&&r| !is_other(x[r])).count()
                    + other.iter().filter(|&&r| is_other(x[r])).count();
                let accuracy = hits as f64 / total;
                let errors = ((1.0 - accuracy) * total).round();
                if accuracy >= MIN_SPLIT_ACCURACY
                    && errors <= (other.len() / 10) as f64
                    && best.is_none_or(|b| accuracy > b)
                {
                    best = Some(accuracy);
                }
            }
        }
        assert_eq!(split.map(|s| s.accuracy), best);
    }

    #[test]
    fn waves_on_a_bucket_column_are_curve_fitting() {
        // police_killings (FiveThirtyEight): the national income quintile,
        // 1 to 5, came out as `2.25 * cos(-221 / log(h_income)) + 3`.
        let parse = |t: &str| crate::parse::parse_template(t, &["x"]).unwrap().0;
        let bucket: Vec<f64> = (0..100).map(|i| (i % 5 + 1) as f64).collect();
        let rows: Vec<usize> = (0..100).collect();
        assert!(few_levels(&bucket, &rows));
        let spread: Vec<f64> = (0..100).map(f64::from).collect();
        assert!(!few_levels(&spread, &rows));
        for t in [
            "2.25 * cos(-221 / log(x)) + 3",
            "3 - 2.5 * cos(x^0.19)",
            "exp(sin(x))",
        ] {
            assert!(wiggly(&parse(t)), "{t}");
        }
        for t in ["4 + 2 * (x div 128)", "log(x) + 1", "sqrt(x) - 12"] {
            assert!(!wiggly(&parse(t)), "{t}");
        }
    }

    #[test]
    fn an_empty_cell_in_a_column_the_formula_does_not_use_keeps_its_row() {
        // #280: `total = net + tax`, and a `note` number with gaps.
        let net: Vec<f64> = (0..200).map(|i| 10.0 + ((i * 37) % 91) as f64).collect();
        let tax: Vec<f64> = net
            .iter()
            .map(|n| (n * 0.21 * 100.0).round() / 100.0)
            .collect();
        let total: Vec<f64> = net.iter().zip(&tax).map(|(n, t)| n + t).collect();
        let note: Vec<f64> = (0..200)
            .map(|i| {
                if i % 20 == 3 {
                    f64::NAN
                } else {
                    ((i * 13) % 7) as f64
                }
            })
            .collect();
        let table = Table {
            names: vec!["net".into(), "tax".into(), "note".into(), "total".into()],
            columns: vec![net, tax, note, total],
            decimals: vec![Some(0), Some(2), Some(0), Some(2)],
            ..Table::default()
        };
        let d = explain_column(&table, 3, &ScanConfig::default()).expect("derived");
        assert_eq!(d.formula_text, "net + tax");
        assert_eq!((d.matched, d.checked), (200, 200));
    }

    #[test]
    fn a_fitted_constant_is_written_to_the_digits_that_match_every_row() {
        // #280: pounds from kilograms with 2.20462, to 3 decimals. The fit
        // gives a constant a hair off, which misses some rows.
        let kg: Vec<f64> = (0..3000)
            .map(|i| (100 + (i * 7919) % 29900) as f64 / 1000.0)
            .collect();
        let lb: Vec<f64> = kg
            .iter()
            .map(|k| (k * 2.20462 * 1000.0).round() / 1000.0)
            .collect();
        let table = Table {
            names: vec!["weight_kg".into(), "weight_lb".into()],
            columns: vec![kg, lb],
            decimals: vec![Some(3), Some(3)],
            ..Table::default()
        };
        let d = explain_column(&table, 1, &ScanConfig::default()).expect("derived");
        assert_eq!(d.formula_text, "2.20462 * weight_kg");
        assert_eq!(d.matched, 3000);
    }

    #[test]
    fn scores_rounded_to_half_stars_are_found() {
        // Ratings out of 5 with two decimals, and the same to the nearest
        // half star, as review sites print them.
        let score: Vec<f64> = (0..150)
            .map(|i| ((i * 53 + i * i * 7) % 401) as f64 / 100.0 + 1.0)
            .collect();
        let stars: Vec<f64> = score
            .iter()
            .map(|s| 0.5 * ((s + 0.25) / 0.5).floor())
            .collect();
        let table = Table {
            names: vec!["score".into(), "stars".into()],
            columns: vec![score, stars],
            decimals: vec![Some(2), Some(1)],
            ..Table::default()
        };
        let d = explain_column(&table, 1, &ScanConfig::default()).expect("derived");
        assert_eq!(d.formula_text, "0.5 * ((score + 0.25) div 0.5)");
        assert_eq!(d.matched, 150);
    }

    #[test]
    fn heights_of_a_smooth_grid_are_no_formula_of_their_neighbours() {
        // Rounded heights of a smooth surface: each column is close to the
        // mean of its neighbours, but by no rule.
        let height = |r: usize, c: usize| {
            let (x, y) = (r as f64 / 9.0, c as f64 / 7.0);
            (100.0 + 40.0 * (x.sin() * y.cos()) + 15.0 * (0.7 * x + 1.3 * y).sin()).round()
        };
        let columns: Vec<Vec<f64>> = (0..6)
            .map(|c| (0..90).map(|r| height(r, c)).collect())
            .collect();
        let table = Table {
            names: (0..6).map(|c| format!("V{c}")).collect(),
            columns,
            decimals: vec![Some(0); 6],
            ..Table::default()
        };
        for target in 1..5 {
            if let Some(d) = explain_column(&table, target, &ScanConfig::default()) {
                assert!(
                    d.other.is_none(),
                    "{}: {} and a second fit of it",
                    target,
                    d.formula_text
                );
            }
        }
    }

    #[test]
    fn integer_formulas_beat_approximations_and_far_off_rows() {
        // Line = hundreds digit of the station, except a few stations of
        // another numbering (905 is on line 91), which spoil least squares;
        // `0.0097 * station` stays within rounding of most rows too.
        let station: Vec<f64> = (0..60)
            .map(|i| (100 * (1 + i % 5) + (i * 7) % 40) as f64)
            .collect();
        let mut line: Vec<f64> = station.iter().map(|s| (s / 100.0).floor()).collect();
        let mut station = station;
        for r in [7, 23, 41] {
            station[r] = 905.0 + r as f64;
            line[r] = 91.0;
        }
        let table = Table {
            names: vec!["station".into(), "line".into()],
            columns: vec![station, line],
            decimals: vec![Some(0); 2],
            ..Table::default()
        };
        let config = ScanConfig {
            min_match: 0.8,
            ..ScanConfig::default()
        };
        let d = explain_column(&table, 1, &config).expect("derived");
        assert_eq!(d.formula_text, "station div 100");
        assert_eq!(d.exceptions, vec![7, 23, 41]);
    }

    #[test]
    fn integer_formulas_tolerate_a_wrong_row() {
        let mut table = trains();
        table.columns[2][17] = 0.0;
        let d = explain_column(&table, 2, &ScanConfig::default()).expect("derived");
        assert_eq!(d.formula_text, "service div 100");
        assert_eq!(d.exceptions, vec![17]);
    }

    #[test]
    fn finds_derived_columns_and_exceptions() {
        let table = invoices();
        let found = scan(&table, &ScanConfig::default());
        let total = found
            .iter()
            .find(|d| d.target == 3)
            .expect("total is derived");
        assert_eq!(total.formula_text, "1.21 * subtotal");
        assert_eq!(total.exceptions, vec![7]);
        assert_eq!(total.matched, 11);

        let subtotal = found
            .iter()
            .find(|d| d.target == 2)
            .expect("subtotal is derived");
        assert_eq!(subtotal.formula_text, "price * quantity");
        assert!(subtotal.exceptions.is_empty());
        assert_eq!(subtotal.inputs, vec![0, 1]);
    }

    /// `vat` is 21% of `net` until 2022 and 10% from 2023 (a made-up tax
    /// change). `year_of` gives the year of each row.
    fn two_rates(year_of: &dyn Fn(usize) -> f64) -> Table {
        let n = 60;
        let net: Vec<f64> = (0..n).map(|i| 20.0 + ((i * 37) % 101) as f64).collect();
        let year: Vec<f64> = (0..n).map(year_of).collect();
        let vat: Vec<f64> = (0..n)
            .map(|i| {
                let rate = if year[i] >= 2023.0 { 0.1 } else { 0.21 };
                (net[i] * rate * 100.0).round() / 100.0
            })
            .collect();
        Table {
            names: vec!["net".into(), "year".into(), "vat".into()],
            columns: vec![net, year, vat],
            decimals: vec![Some(0), Some(0), Some(2)],
            units: vec![None; 3],
            timestamps: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// `vat` at one of `rates`, in turn, with no column that tells which.
    /// `net` in steps of 0.2, so no product ends in half a cent.
    fn mixed_rates(rates: &[f64]) -> Table {
        let n = 90;
        let net: Vec<f64> = (0..n)
            .map(|i| 20.0 + ((i * 37) % 101) as f64 + ((i * 13) % 7) as f64 / 5.0)
            .collect();
        let vat: Vec<f64> = (0..n)
            .map(|i| (net[i] * rates[(i * 7) % rates.len()] * 100.0).round() / 100.0)
            .collect();
        Table {
            names: vec!["net".into(), "vat".into()],
            columns: vec![net, vat],
            decimals: vec![Some(2), Some(2)],
            units: vec![None; 2],
            timestamps: Vec::new(),
            labels: Vec::new(),
        }
    }

    fn formulas_of(d: &DerivedColumn) -> Vec<String> {
        let mut all: Vec<String> = std::iter::once(d.formula_text.clone())
            .chain(d.other_formulas().map(|o| o.formula_text.clone()))
            .collect();
        all.sort();
        all
    }

    #[test]
    fn two_rates_mixed_without_a_column_that_tells_them_apart() {
        let table = mixed_rates(&[0.21, 0.1]);
        let d = explain_column(&table, 1, &ScanConfig::default()).expect("vat is derived");
        assert_eq!(formulas_of(&d), ["0.1 * net", "0.21 * net"]);
        assert!(d.other.as_ref().is_some_and(|o| o.split.is_none()));
        let one = ScanConfig {
            max_formulas: 1,
            ..ScanConfig::default()
        };
        assert!(explain_column(&table, 1, &one).is_none());
    }

    #[test]
    fn three_rates_need_three_formulas() {
        let table = mixed_rates(&[0.21, 0.1, 0.04]);
        assert!(explain_column(&table, 1, &ScanConfig::default()).is_none());
        let three = ScanConfig {
            max_formulas: 3,
            ..ScanConfig::default()
        };
        let d = explain_column(&table, 1, &three).expect("vat is derived");
        assert_eq!(formulas_of(&d), ["0.04 * net", "0.1 * net", "0.21 * net"]);
        assert_eq!(d.more.len(), 1);
        assert!(d.exceptions.iter().all(|&r| d.in_other_formula(r)));
    }

    #[test]
    fn a_text_category_splits_two_formulas_and_is_never_a_target() {
        // Spain at 21%, Canary Islands at 7%, by a text column.
        let n = 60;
        let net: Vec<f64> = (0..n).map(|i| 20.0 + ((i * 37) % 101) as f64).collect();
        let region: Vec<f64> = (0..n).map(|i| ((i * 7) % 3 == 0) as u8 as f64).collect();
        let vat: Vec<f64> = (0..n)
            .map(|i| {
                let rate = if region[i] == 1.0 { 0.07 } else { 0.21 };
                (net[i] * rate * 100.0).round() / 100.0
            })
            .collect();
        let table = Table {
            names: vec!["net".into(), "region".into(), "vat".into()],
            columns: vec![net, region, vat],
            decimals: vec![Some(0), Some(0), Some(2)],
            labels: vec![
                None,
                Some(vec!["Spain".into(), "Canary Islands".into()]),
                None,
            ],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        assert!(found
            .iter()
            .all(|d| d.target != 1 && !d.inputs.contains(&1)));
        let d = found.iter().find(|d| d.target == 2).expect("vat is found");
        let other = d.other.as_ref().expect("a second rate");
        let split = other.split.as_ref().expect("the region splits them");
        assert!(
            ["region = Canary Islands", "region = Spain"]
                .contains(&split.text(&table.names).as_str()),
            "{}",
            split.text(&table.names)
        );
    }

    #[test]
    fn two_formulas_and_the_rule_that_splits_them() {
        for (name, year_of) in [
            // Sorted by year, 12 rows a year from 2020 to 2024.
            (
                "sorted",
                &(|i: usize| 2020.0 + (i / 12) as f64) as &dyn Fn(usize) -> f64,
            ),
            ("mixed", &|i: usize| 2020.0 + (i % 5) as f64),
        ] {
            let table = two_rates(year_of);
            let found = explain_column(&table, 2, &ScanConfig::default())
                .unwrap_or_else(|| panic!("{name}: vat is derived"));
            assert_eq!(found.formula_text, "0.21 * net", "{name}");
            let other = found
                .other
                .as_ref()
                .unwrap_or_else(|| panic!("{name}: two rates"));
            assert_eq!(other.formula_text, "0.1 * net", "{name}");
            assert_eq!(other.rows.len(), 24, "{name}");
            let split = other.split.as_ref().expect("the year splits them");
            assert_eq!(split.text(&table.names), "year >= 2023", "{name}");
            assert_eq!(split.accuracy, 1.0);
        }
    }

    #[test]
    fn fits_a_shape_despite_wrong_rows() {
        use crate::parse::parse_template;
        // y = 3 * x^2 with two wrong rows.
        let x: Vec<f64> = (1..=30).map(f64::from).collect();
        let mut y: Vec<f64> = x.iter().map(|v| 3.0 * v * v).collect();
        y[4] = 1.0;
        y[17] = 999.0;
        let table = Table {
            names: vec!["x".into(), "y".into()],
            columns: vec![x, y],
            decimals: vec![Some(0), Some(0)],
            units: vec![None, None],
            timestamps: Vec::new(),
            labels: Vec::new(),
        };
        let (shape, params) = parse_template("a * x^b", &["x", "y"]).unwrap();
        assert_eq!(params, ["a", "b"]);
        let fit = fit_shape(&table, 1, &shape, &ScanConfig::default()).unwrap();
        assert_eq!(
            fit.formula.display_with(&table.names).to_string(),
            "3 * x^2"
        );
        assert_eq!(fit.exceptions, vec![4, 17]);
    }

    #[test]
    fn fits_a_shape_on_rows_of_two_rates() {
        use crate::parse::parse_template;
        // 36 rows at 21% VAT, 24 at 10%: almost every sample of 8 rows is
        // mixed, so only the tiny samples find the most common rate.
        let net: Vec<f64> = (1..=60).map(|i| 10.0 + 3.0 * i as f64).collect();
        let vat: Vec<f64> = net
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let rate = if i % 5 < 3 { 0.21 } else { 0.1 };
                (rate * n * 100.0_f64).round() / 100.0
            })
            .collect();
        let table = Table {
            names: vec!["net".into(), "vat".into()],
            columns: vec![net, vat],
            decimals: vec![Some(2), Some(2)],
            units: vec![None, None],
            timestamps: Vec::new(),
            labels: Vec::new(),
        };
        let (shape, _) = parse_template("rate * net", &["net", "vat"]).unwrap();
        let fit = fit_shape(&table, 1, &shape, &ScanConfig::default()).unwrap();
        assert_eq!(
            fit.formula.display_with(&table.names).to_string(),
            "0.21 * net"
        );
        assert_eq!(fit.matched, 36);
    }

    #[test]
    fn a_few_wrong_rows_in_a_small_table() {
        // 40 rows, 3 of them with 10% instead of 21% VAT: every row is in the
        // single 40-row subset, so only the small samples find the rule.
        let net: Vec<f64> = (1..=40).map(|i| 10.0 + 7.0 * i as f64).collect();
        let vat: Vec<f64> = net
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let rate = if (i + 1) % 13 == 0 { 0.1 } else { 0.21 };
                (n * rate * 100.0).round() / 100.0
            })
            .collect();
        let table = Table {
            names: vec!["net".into(), "vat".into()],
            columns: vec![net, vat],
            decimals: vec![Some(0), Some(2)],
            units: vec![None, None],
            timestamps: Vec::new(),
            labels: Vec::new(),
        };
        let found = explain_column(&table, 1, &ScanConfig::default()).expect("vat is derived");
        assert_eq!(
            found.formula.display_with(&table.names).to_string(),
            "0.21 * net"
        );
        assert_eq!(found.exceptions, vec![12, 25, 38]);
    }

    #[test]
    fn timestamps_only_tolerate_their_own_rounding() {
        // Taxi rides: dropoff and pickup as minutes since 1970 (about 26
        // million), rides of ~10 minutes, fares of ~10 dollars. A relative
        // tolerance of 1e-6 would be 26 minutes, so `dropoff - fare` would
        // "explain" pickup.
        let n = 60;
        let pickup: Vec<f64> = (0..n)
            .map(|i| 25_862_000.0 + 97.0 * i as f64 + ((i * 7) % 60) as f64 / 60.0)
            .collect();
        let ride: Vec<f64> = (0..n).map(|i| 4.0 + ((i * 13) % 17) as f64).collect();
        let fare: Vec<f64> = (0..n).map(|i| 5.0 + ((i * 11) % 19) as f64 * 0.5).collect();
        let dropoff: Vec<f64> = pickup.iter().zip(&ride).map(|(p, r)| p + r).collect();
        let mut table = Table {
            names: vec![
                "pickup".into(),
                "dropoff".into(),
                "fare".into(),
                "ride".into(),
            ],
            columns: vec![pickup, dropoff, fare, ride],
            decimals: vec![Some(2), Some(2), Some(1), Some(0)],
            units: Vec::new(),
            timestamps: vec![true, true, false, false],
            labels: Vec::new(),
        };
        // The real relation is still found.
        let found = explain_column(&table, 1, &ScanConfig::default()).expect("dropoff is derived");
        assert_eq!(found.exceptions, Vec::<usize>::new());
        assert!(found.inputs.contains(&3), "{}", found.formula_text);
        // Without the ride length, the fare must not stand in for it.
        table.remove_column(3);
        assert_eq!(table.timestamps, vec![true, true, false]);
        assert!(explain_column(&table, 0, &ScanConfig::default()).is_none());
        assert!(explain_column(&table, 1, &ScanConfig::default()).is_none());
    }

    /// A table with `noise` columns that follow `main` loosely, so plain
    /// correlation fills the input slots with them.
    fn with_lookalikes(
        mut names: Vec<&str>,
        mut columns: Vec<Vec<f64>>,
        main: usize,
        noise: usize,
    ) -> Table {
        let n = columns[0].len();
        for k in 0..noise {
            let name: &'static str = Box::leak(format!("look{k}").into_boxed_str());
            names.push(name);
            columns.push(
                (0..n)
                    .map(|i| {
                        columns[main][i] * (1.0 + 0.02 * (((i * (k + 3) * 7) % 11) as f64 - 5.0))
                    })
                    .collect(),
            );
        }
        Table {
            names: names.into_iter().map(String::from).collect(),
            decimals: vec![None; columns.len()],
            columns,
            ..Table::default()
        }
    }

    #[test]
    fn the_interest_of_a_loan_is_a_share_of_the_balance_the_month_before() {
        // 18,000 over 60 months at 7.9 % a year (#567).
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let (rate, n): (f64, i32) = (0.079 / 12.0, 60);
        let payment = round(18000.0 * rate / (1.0 - (1.0 + rate).powi(-n)));
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); 5];
        let mut balance: f64 = 18000.0;
        for month in 1..=n {
            let interest = round(balance * rate);
            let principal = if month == n {
                balance
            } else {
                round(payment - interest)
            };
            balance = round(balance - principal);
            for (c, v) in [f64::from(month), payment, interest, principal, balance]
                .into_iter()
                .enumerate()
            {
                cols[c].push(v);
            }
        }
        let table = Table {
            names: ["Month", "Payment", "Interest", "Principal", "Balance"]
                .map(String::from)
                .to_vec(),
            columns: cols,
            decimals: vec![Some(0), Some(2), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| d.formula_text.clone())
        };
        assert_eq!(text(2).as_deref(), Some("0.079 / 12 * previous Balance"));
        assert_eq!(text(4).as_deref(), Some("previous Balance - Principal"));
        // Nor is the month a curve of the interest within its ±0.5.
        assert_eq!(text(0), None);
    }

    #[test]
    fn a_share_of_the_column_total_is_found_and_not_read_back() {
        // Share % = 100 * Sales / total of Sales, to 2 decimals (#592).
        let sales: Vec<f64> = (0..20u32)
            .map(|i| f64::from(150 + (i * 397 + 61) % 750))
            .collect();
        let total: f64 = sales.iter().sum();
        let share: Vec<f64> = sales
            .iter()
            .map(|s| (10000.0 * s / total).round() / 100.0)
            .collect();
        let table = Table {
            names: ["Sales", "Share %"].map(String::from).to_vec(),
            columns: vec![sales, share],
            decimals: vec![Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<(usize, &str)> = found
            .iter()
            .map(|d| (d.target, d.formula_text.as_str()))
            .collect();
        assert_eq!(texts, vec![(1, "100 * Sales / total of Sales")]);
    }

    #[test]
    fn a_body_mass_index_is_found_from_a_height_in_whole_centimetres() {
        // bmi = 10000 * weight / height^2 to 1 decimal: the search fits 9999
        // on a subset, which misses two rows, and a cosine curve beat it.
        let mut seed = 11u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); 3];
        for _ in 0..50 {
            let height = 150.0 + next(50) as f64;
            let weight = (450.0 + next(650) as f64) / 10.0;
            let bmi = (100000.0 * weight / (height * height)).round() / 10.0;
            for (c, v) in [height, weight, bmi].into_iter().enumerate() {
                cols[c].push(v);
            }
        }
        let table = Table {
            names: ["height_cm", "weight_kg", "bmi"].map(String::from).to_vec(),
            columns: cols,
            decimals: vec![Some(0), Some(1), Some(1)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 2).expect("bmi");
        assert_eq!(d.formula_text, "10000 * weight_kg / height_cm^2");
    }

    #[test]
    fn a_savings_balance_adds_its_interest_and_a_fixed_deposit() {
        // 200 a month at 3 % a year: the deposit is a constant column.
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); 4];
        let mut balance: f64 = 0.0;
        for month in 1..=48 {
            let interest = (balance * 0.03 / 12.0 * 100.0).round() / 100.0;
            balance = ((balance + interest + 200.0) * 100.0).round() / 100.0;
            for (c, v) in [f64::from(month), 200.0, interest, balance]
                .into_iter()
                .enumerate()
            {
                cols[c].push(v);
            }
        }
        let table = Table {
            names: ["month", "deposit", "interest", "balance"]
                .map(String::from)
                .to_vec(),
            columns: cols,
            decimals: vec![Some(0), Some(0), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| d.formula_text.clone())
        };
        assert_eq!(
            text(3).as_deref(),
            Some("previous balance + interest + deposit")
        );
        assert_eq!(text(2).as_deref(), Some("0.03 / 12 * previous balance"));
    }

    #[test]
    fn a_break_in_a_chain_of_balances_is_an_exception_of_the_link_to_the_row_before() {
        // A statement where row 15 opens 50 above the previous closing
        // (#562): the row identity holds everywhere, the link once not.
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); 5];
        let mut balance = 1000.0;
        for day in 0..40 {
            if day == 15 {
                balance += 50.0;
            }
            let deposits = [0.0, 250.0, 0.0, 1200.5][day % 4];
            let withdrawals = f64::from((day * 37 % 29) as u32) * 7.31;
            let closing = ((balance + deposits - withdrawals) * 100.0_f64).round() / 100.0;
            for (c, v) in [day as f64 + 1.0, balance, deposits, withdrawals, closing]
                .into_iter()
                .enumerate()
            {
                cols[c].push(v);
            }
            balance = closing;
        }
        let table = Table {
            names: ["day", "opening", "deposits", "withdrawals", "closing"]
                .map(String::from)
                .to_vec(),
            columns: cols,
            decimals: vec![Some(0), Some(2), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let opening = found.iter().find(|d| d.target == 1).expect("opening");
        assert_eq!(opening.formula_text, "previous closing");
        assert_eq!(opening.exceptions, vec![15]);
        assert!(found.iter().any(|d| d.target == 4));
    }

    #[test]
    fn a_loan_table_gives_its_payment_by_name_and_the_balance_carried_over() {
        // 24 months of a loan at 5% a year with a fixed payment (#545).
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let mut cols: Vec<Vec<f64>> = vec![Vec::new(); 6];
        let mut balance = 10_000.0;
        for month in 1..=24 {
            let interest = round(balance * 0.05 / 12.0);
            let principal = round(438.71 - interest);
            let end = round(balance - principal);
            for (c, v) in [f64::from(month), balance, 438.71, interest, principal, end]
                .into_iter()
                .enumerate()
            {
                cols[c].push(v);
            }
            balance = end;
        }
        let table = Table {
            names: [
                "month",
                "start_balance",
                "payment",
                "interest",
                "principal",
                "end_balance",
            ]
            .map(String::from)
            .to_vec(),
            columns: cols,
            decimals: vec![Some(0), Some(2), Some(2), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found: Vec<String> = scan(&table, &ScanConfig::default())
            .iter()
            .map(|d| format!("{} = {}", table.names[d.target], d.formula_text))
            .collect();
        for expected in [
            "start_balance = previous end_balance",
            "end_balance = start_balance - principal",
        ] {
            assert!(found.iter().any(|f| f == expected), "{expected}: {found:?}");
        }
        assert!(
            found
                .iter()
                .any(|f| f.contains("payment") && !f.contains("438.71")),
            "{found:?}"
        );
    }

    #[test]
    fn a_long_fitted_constant_is_written_short_when_it_matches_as_well() {
        // Per capita to three decimals: `1000162 * co2 / population`, fitted
        // on a sample, matches no more rows than a million.
        let n = 200;
        let co2: Vec<f64> = (0..n).map(|i| 1.0 + f64::from(i * 37 % 101)).collect();
        let population: Vec<f64> = (0..n).map(|i| 1e5 * f64::from(3 + i * 13 % 47)).collect();
        let per_capita: Vec<f64> = co2
            .iter()
            .zip(&population)
            .map(|(c, p)| (1e6 * c / p * 1000.0).round() / 1000.0)
            .collect();
        let table = Table {
            names: vec!["co2".into(), "population".into(), "per_capita".into()],
            columns: vec![co2, population, per_capita],
            decimals: vec![Some(0), Some(0), Some(3)],
            ..Table::default()
        };
        let fitted = Expr::Binary(
            BinaryOp::Div,
            Box::new(Expr::Binary(
                BinaryOp::Mul,
                Box::new(Expr::Const(1_000_162.0)),
                Box::new(Expr::Var(0)),
            )),
            Box::new(Expr::Var(1)),
        );
        let config = ScanConfig::default();
        let rows: Vec<usize> = (0..n as usize).collect();
        let y = &table.columns[2];
        let matched = matching_rows(
            &fitted,
            &table,
            &rows,
            y,
            &row_tolerance(&table, 2, &config),
        );
        let (formula, now) = shorter_constants(&table, 2, fitted, &rows, matched.clone(), &config);
        assert_eq!(
            formula.display_with(&table.names).to_string(),
            "1000000 * co2 / population"
        );
        assert!(now.len() >= matched.len() && now.len() == n as usize);
    }

    #[test]
    fn both_parts_of_a_sum_are_inputs_when_lookalikes_of_the_total_rank_higher() {
        // `total = offense + defense`: look-alikes of the total fill the
        // first slots, then offense; defense ranks below them all, and no
        // fit of the total on a look-alike leaves it.
        let n = 80;
        let offense: Vec<f64> = (0..n)
            .map(|i| 3.0 * (((i * 17) % 23) as f64 - 11.0))
            .collect();
        let defense: Vec<f64> = (0..n).map(|i| ((i * 29) % 13) as f64 - 6.0).collect();
        let total: Vec<f64> = offense.iter().zip(&defense).map(|(a, b)| a + b).collect();
        let mut table = with_lookalikes(
            vec!["offense", "defense", "total"],
            vec![offense, defense, total],
            2,
            4,
        );
        // Unrelated columns, some ranked above defense: it is not the
        // only one left.
        for k in 0..6 {
            table.names.push(format!("other{k}"));
            table
                .columns
                .push((0..n).map(|i| ((i * (k + 5) * 11) % 19) as f64).collect());
            table.decimals.push(None);
        }
        let inputs = select_inputs(&table, 2, 5, &[]);
        assert!(inputs.contains(&0) && inputs.contains(&1), "{inputs:?}");
    }

    #[test]
    fn the_second_factor_of_a_product_is_an_input_even_if_it_varies_little() {
        let n = 60;
        let net: Vec<f64> = (0..n)
            .map(|i| 100.0 + 37.0 * ((i * 13) % 41) as f64)
            .collect();
        let rate: Vec<f64> = (0..n).map(|i| 1.0 + 0.01 * ((i * 7) % 5) as f64).collect();
        let gross: Vec<f64> = net.iter().zip(&rate).map(|(a, b)| a * b).collect();
        let table = with_lookalikes(vec!["net", "rate", "gross"], vec![net, rate, gross], 0, 8);
        let inputs = select_inputs(&table, 2, 3, &[]);
        assert!(inputs.contains(&1), "rate missing from {inputs:?}");
        let found = explain_column(&table, 2, &ScanConfig::default()).expect("gross");
        assert_eq!(found.formula_text, "net * rate");
    }

    #[test]
    fn a_product_that_explains_the_leftover_brings_both_columns() {
        // y = x1 + x2 * x3: neither x2 nor x3 alone follows y - x1, and the
        // look-alikes of x1 take every slot (#184).
        let n = 80;
        let x1: Vec<f64> = (0..n)
            .map(|i| 50.0 + 3.0 * ((i * 13) % 37) as f64)
            .collect();
        let x2: Vec<f64> = (0..n).map(|i| 1.0 + ((i * 7) % 9) as f64).collect();
        let x3: Vec<f64> = (0..n).map(|i| 2.0 + ((i * 11) % 7) as f64).collect();
        let y: Vec<f64> = (0..n).map(|i| x1[i] + x2[i] * x3[i]).collect();
        let table = with_lookalikes(vec!["x1", "x2", "x3", "y"], vec![x1, x2, x3, y], 0, 8);
        let inputs = select_inputs(&table, 3, 3, &[]);
        assert!(inputs.contains(&1) && inputs.contains(&2), "{inputs:?}");
        let found = explain_column(&table, 3, &ScanConfig::default()).expect("y");
        assert_eq!(found.formula_text, "x1 + x2 * x3");
    }

    #[test]
    fn a_category_that_changes_a_column_is_an_input() {
        // The mode adds 225, 25, 25 or 225: no straight line in the mode.
        let n = 80;
        let mode: Vec<f64> = (0..n).map(|i| ((i * 5) % 4) as f64).collect();
        let speed: Vec<f64> = (0..n).map(|i| 20.0 + ((i * 17) % 53) as f64).collect();
        let y: Vec<f64> = mode
            .iter()
            .zip(&speed)
            .map(|(m, s)| s + 100.0 * (m - 1.5) * (m - 1.5))
            .collect();
        let table = with_lookalikes(vec!["mode", "speed", "y"], vec![mode, speed, y], 1, 8);
        let inputs = select_inputs(&table, 2, 2, &[]);
        assert!(inputs.contains(&0), "mode missing from {inputs:?}");
    }

    #[test]
    fn equal_columns_take_one_input_slot() {
        let n = 30;
        let a: Vec<f64> = (0..n).map(|i| 3.0 + ((i * 7) % 19) as f64).collect();
        let b: Vec<f64> = (0..n).map(|i| 1.0 + ((i * 5) % 13) as f64).collect();
        let y: Vec<f64> = a.iter().zip(&b).map(|(x, z)| x + z).collect();
        let table = Table {
            names: ["a", "a2", "a3", "b", "y"].map(String::from).to_vec(),
            columns: vec![a.clone(), a.clone(), a, b, y],
            decimals: vec![Some(0); 5],
            ..Table::default()
        };
        assert_eq!(select_inputs(&table, 4, 2, &[]), vec![0, 3]);
    }

    #[test]
    fn correlation_ratio_sees_relations_that_are_not_lines() {
        let x: Vec<f64> = (0..40).map(|i| (i % 4) as f64).collect();
        let y: Vec<f64> = x
            .iter()
            .map(|v| [5.0, -3.0, 9.0, 0.0][*v as usize])
            .collect();
        assert!((correlation_ratio(&x, &y) - 1.0).abs() < 1e-12);
        assert!(correlation(&x, &y).abs() < 0.5);
        // One row per category says nothing.
        let ids: Vec<f64> = (0..40).map(f64::from).collect();
        assert_eq!(correlation_ratio(&ids, &y), 0.0);
    }

    #[test]
    fn copies_are_found_before_the_search_and_not_used_as_inputs() {
        let n = 40;
        let serial: Vec<f64> = (0..n)
            .map(|i| 7000.0 + 40.0 * ((i * 7) % 23) as f64)
            .collect();
        let next: Vec<f64> = serial.iter().map(|s| s + 1.0).collect();
        let same: Vec<f64> = serial.clone();
        let km: Vec<f64> = (0..n)
            .map(|i| 1.5 + 0.25 * ((i * 11) % 31) as f64)
            .collect();
        let m: Vec<f64> = km.iter().map(|k| 1000.0 * k).collect();
        // Rounded, not a copy: left to the search.
        let line: Vec<f64> = serial.iter().map(|s| (s / 100.0).floor()).collect();
        let mut doubled: Vec<f64> = m.iter().map(|v| 2.0 * v).collect();
        doubled[5] += 3.0;
        let table = Table {
            names: ["serial", "next", "same", "km", "m", "line", "doubled"]
                .map(String::from)
                .to_vec(),
            columns: vec![serial, next, same, km, m, line, doubled],
            decimals: vec![
                Some(0),
                Some(0),
                Some(0),
                Some(2),
                Some(0),
                Some(0),
                Some(0),
            ],
            ..Table::default()
        };
        let config = ScanConfig::default();
        let copies = find_copies(&table, &config);
        let text = |c: usize| copies[c].as_ref().map(|d| d.formula_text.clone());
        assert_eq!(text(0), None);
        assert_eq!(text(1).as_deref(), Some("serial + 1"));
        assert_eq!(text(2).as_deref(), Some("serial"));
        assert_eq!(text(3), None);
        assert_eq!(text(4).as_deref(), Some("1000 * km"));
        assert_eq!(text(5), None);
        // 2 * m is no copy (2 is not a unit scale); the search finds it from
        // km, as m is a copy and not an input.
        assert_eq!(text(6), None);
        let found = scan(&table, &config);
        let doubled = found.iter().find(|d| d.target == 6).expect("doubled");
        assert!(!doubled.copy);
        assert_eq!(doubled.inputs, vec![3], "{}", doubled.formula_text);
        assert_eq!(doubled.exceptions, vec![5]);
        assert!(found.iter().filter(|d| d.copy).count() == 3);
    }

    #[test]
    fn far_from_zero_a_column_is_about_another_and_not_any_formula_of_it() {
        // Northings of a few km of track, and the same points surveyed
        // again a few cm off: about the same, and no formula with a
        // made-up term (`y + cos(pk)`) passes for exact.
        let n = 60;
        let y: Vec<f64> = (0..n)
            .map(|i| 4_100_000.0 + 37.0 * ((i * 13) % 59) as f64)
            .collect();
        let survey: Vec<f64> = y
            .iter()
            .enumerate()
            .map(|(i, v)| v + 0.03 * (((i * 7) % 11) as f64 - 5.0))
            .collect();
        let pk: Vec<f64> = (0..n).map(|i| 1000.0 + 17.0 * i as f64).collect();
        let table = Table {
            names: ["y", "survey_y", "pk"].map(String::from).to_vec(),
            columns: vec![y, survey, pk],
            decimals: vec![Some(3), Some(4), Some(0)],
            ..Table::default()
        };
        let config = ScanConfig::default();
        let copies = find_copies(&table, &config);
        let about = copies[1].as_ref().expect("survey_y is about y");
        assert_eq!(about.formula_text, "about y (within 0.15)");
        assert_eq!(about.within, Some(0.15));
        // Within 1e-6 of 4 100 000 (4.1 m) any formula of y would do; the
        // range (2 km) makes it 2 mm.
        let tol = row_tolerance(&table, 1, &config);
        assert!(tol(0) < 0.003, "{}", tol(0));
    }

    #[test]
    fn truncated_cents_are_said_to_be_and_not_an_offset() {
        // Fitted as `0.21 * net - 0.005` the cents would hide how they are
        // written.
        let net: Vec<f64> = (0..200)
            .map(|i| 5.0 + ((i * 7919) % 49_500) as f64 / 100.0)
            .collect();
        let vat: Vec<f64> = net
            .iter()
            .map(|v| (0.21 * v * 100.0 + 1e-9).floor() / 100.0)
            .collect();
        let table = Table {
            names: ["net", "vat"].map(String::from).to_vec(),
            columns: vec![net, vat],
            decimals: vec![Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let vat = found.iter().find(|d| d.target == 1).expect("vat");
        assert_eq!(vat.formula_text, "0.21 * net, truncated to 2 decimals");
        assert_eq!(vat.matched, 200);
    }

    #[test]
    fn a_rate_is_found_from_the_counts_it_is_made_of() {
        // The rate barely follows either count, while salaries and a code
        // follow it a little: correlation alone leaves the counts out.
        let n = 120;
        let wave = |i: usize, a: usize, m: usize| ((i * a) % m) as f64;
        let share: Vec<f64> = (0..n).map(|i| 0.02 + 0.001 * wave(i, 29, 61)).collect();
        let labour: Vec<f64> = (0..n).map(|i| 2000.0 + 977.0 * wave(i, 37, 101)).collect();
        let unemployed: Vec<f64> = (0..n).map(|i| (share[i] * labour[i]).round()).collect();
        let employed: Vec<f64> = (0..n).map(|i| labour[i] - unemployed[i]).collect();
        let rate: Vec<f64> = (0..n)
            .map(|i| unemployed[i] / (employed[i] + unemployed[i]))
            .map(|v| (v * 1e9).round() / 1e9)
            .collect();
        let near = |k: f64, a: usize, m: usize| -> Vec<f64> {
            (0..n)
                .map(|i| (k * rate[i] + 0.004 * k * wave(i, a, m) / m as f64).round())
                .collect()
        };
        let (code, total, median) = (near(1e5, 7, 13), near(2e5, 11, 17), near(3e5, 5, 19));
        let (p25, p75) = (near(4e5, 3, 23), near(5e5, 13, 29));
        let table = Table {
            names: [
                "code",
                "total",
                "employed",
                "unemployed",
                "rate",
                "median",
                "p25",
                "p75",
            ]
            .map(String::from)
            .to_vec(),
            columns: vec![code, total, employed, unemployed, rate, median, p25, p75],
            decimals: vec![
                Some(0),
                Some(0),
                Some(0),
                Some(0),
                Some(9),
                Some(0),
                Some(0),
                Some(0),
            ],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let rate = found.iter().find(|d| d.target == 4).expect("rate");
        assert_eq!(rate.formula_text, "unemployed / (employed + unemployed)");
        assert_eq!(rate.matched, n);
    }

    #[test]
    fn a_gap_between_two_shares_is_an_absolute_value() {
        let n = 200;
        let male: Vec<f64> = (0..n)
            .map(|i| 0.02 + 0.96 * ((i * 61) % 197) as f64 / 196.0)
            .map(|v| (v * 1e6).round() / 1e6)
            .collect();
        let total: Vec<f64> = (0..n)
            .map(|i| 1000.0 + ((i * 7919) % 5003) as f64)
            .collect();
        let gap: Vec<f64> = male.iter().map(|m| (2.0 * m - 1.0f64).abs()).collect();
        let table = Table {
            names: ["total", "male_share", "gap"].map(String::from).to_vec(),
            columns: vec![total, male, gap],
            decimals: vec![Some(0), Some(6), Some(6)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let gap = found.iter().find(|d| d.target == 2).expect("gap");
        assert_eq!(gap.formula_text, "abs(2 * male_share - 1)");
        assert_eq!(gap.matched, n);
        // A column always above zero gets no abs.
        assert!(found
            .iter()
            .all(|d| !d.formula_text.contains("abs") || d.target == 2));
    }

    #[test]
    fn a_sum_of_columns_padded_with_zeros_takes_their_real_rounding() {
        // Parts given to one decimal but written with two (`8.00`, `17.10`),
        // totals to two: the rounded parts add up to within 0.1.
        let fresh: Vec<f64> = (0..30)
            .map(|i| f64::from(i * 7 % 23) + 0.1 * f64::from(i % 10))
            .collect();
        let processed: Vec<f64> = (0..30)
            .map(|i| f64::from(i * 11 % 17) + 0.1 * f64::from(i * 3 % 10))
            .collect();
        let total: Vec<f64> = fresh
            .iter()
            .zip(&processed)
            .enumerate()
            .map(|(i, (f, p))| {
                ((f + p + 0.04 * (f64::from(i as u32 % 5) - 2.0)) * 100.0).round() / 100.0
            })
            .collect();
        let table = Table {
            names: vec!["fresh".into(), "processed".into(), "total".into()],
            columns: vec![fresh, processed, total],
            decimals: vec![Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let sum = Expr::Binary(
            BinaryOp::Add,
            Box::new(Expr::Var(0)),
            Box::new(Expr::Var(1)),
        );
        assert!((input_rounding(&sum, &table).0 - 0.1).abs() < 1e-12);
    }

    #[test]
    fn decimals_are_inferred_from_values() {
        assert_eq!(infer_decimals(&[1.0, 20.0, f64::NAN]), Some(0));
        assert_eq!(infer_decimals(&[0.53, 3.46, 2.1]), Some(2));
        assert_eq!(infer_decimals(&[0.21 * 10.37, 1.5]), Some(4));
        assert_eq!(infer_decimals(&[std::f64::consts::PI]), None);
        assert_eq!(infer_decimals(&[f64::NAN]), None);
        let mut table = Table {
            names: vec!["a".into(), "b".into()],
            columns: vec![vec![1.25, 2.5], vec![1.0, 2.0]],
            decimals: vec![None, Some(3)],
            ..Table::default()
        };
        table.infer_decimals();
        assert_eq!(table.decimals, vec![Some(2), Some(3)]);
    }

    #[test]
    fn independent_columns_are_not_reported() {
        let table = Table {
            names: vec!["a".into(), "b".into()],
            columns: vec![
                vec![3.0, 1.0, 4.0, 1.0, 5.0, 9.0, 2.0, 6.0],
                vec![2.0, 7.0, 1.0, 8.0, 2.0, 8.0, 1.0, 8.0],
            ],
            decimals: vec![Some(0), Some(0)],
            ..Table::default()
        };
        assert!(scan(&table, &ScanConfig::default()).is_empty());
    }

    /// `exercise.csv`: a row number, a subject (three rows each) and the
    /// minute of each measure (1, 15 or 30).
    fn exercise() -> Table {
        let n = 90;
        Table {
            names: vec!["column1".into(), "id".into(), "time".into()],
            columns: vec![
                (0..n).map(|r| r as f64).collect(),
                (0..n).map(|r| (r / 3 + 1) as f64).collect(),
                (0..n).map(|r| [1.0, 15.0, 30.0][r % 3]).collect(),
            ],
            decimals: vec![Some(0); 3],
            ..Table::default()
        }
    }

    #[test]
    fn formulas_within_rounding_of_a_row_number_are_flukes() {
        let table = exercise();
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert_eq!(texts, ["1 + column1 div 3"], "{texts:?}");
    }

    #[test]
    fn a_row_number_with_a_few_wrong_cells_is_still_a_row_number() {
        // Two cells of the row number typed over: still no formula that
        // only stays within rounding of it (`3 * (id - time^(-0.25))`).
        let mut table = exercise();
        table.columns[0][23] = 26.0;
        table.columns[0][85] = 70.0;
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(
            found
                .iter()
                .all(|d| d.target != 0 || d.formula_text.contains("div")),
            "{texts:?}"
        );
    }

    #[test]
    fn rounded_values_of_an_even_column_are_not_a_row_number() {
        // net goes up by 7 from row to row and vat = 0.21 * net to cents:
        // vat steps by about 1.47, never exactly, so it is no row number.
        let net: Vec<f64> = (1..=20).map(|i| (10 + 7 * i) as f64).collect();
        let vat: Vec<f64> = net.iter().map(|n| (n * 21.0).round() / 100.0).collect();
        let table = Table {
            names: vec!["net".into(), "vat".into()],
            columns: vec![net, vat],
            decimals: vec![Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(texts.contains(&"0.21 * net"), "{texts:?}");
    }

    #[test]
    fn a_sum_of_rounded_columns_takes_in_their_rounding() {
        // c = a + b computed before rounding, all three to 3 decimals: the
        // rounding of a and b adds up to 0.001 more than c's own.
        let mut seed = 7u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * 10.0
        };
        let round = |v: f64| (v * 1000.0).round() / 1000.0;
        let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..40 {
            let (x, y) = (next(), next());
            a.push(round(x));
            b.push(round(y));
            c.push(round(x + y));
        }
        let table = Table {
            names: vec!["a".into(), "b".into(), "c".into()],
            columns: vec![a, b, c],
            decimals: vec![Some(3); 3],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(found.iter().any(|d| d.matched == 40), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|t| ["a + b", "c - b", "c - a"].contains(t)),
            "{texts:?}"
        );
    }

    #[test]
    fn a_value_set_by_a_flag_is_used_instead_of_the_flag() {
        // discount is 10 for members, else 0, and final = price less the
        // discount: the formula reads with discount, not with member.
        let n = 60;
        let member: Vec<f64> = (0..n).map(|i| ((i * 7 + 3) % 5 < 2) as u8 as f64).collect();
        let price: Vec<f64> = (0..n)
            .map(|i| 5.0 + ((i * 37) % 95) as f64 + 0.25)
            .collect();
        let discount: Vec<f64> = member.iter().map(|m| 10.0 * m).collect();
        let fin: Vec<f64> = (0..n)
            .map(|i| (price[i] * (1.0 - discount[i] / 100.0) * 100.0).round() / 100.0)
            .collect();
        let table = Table {
            names: vec![
                "member".into(),
                "price".into(),
                "discount".into(),
                "final".into(),
            ],
            columns: vec![member, price, discount, fin],
            decimals: vec![Some(0), Some(2), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let fin = found.iter().find(|d| d.target == 3).expect("final");
        assert!(
            fin.inputs.contains(&2) && !fin.inputs.contains(&0),
            "{texts:?}"
        );
    }

    #[test]
    fn noisy_values_with_a_tolerance_still_get_the_long_searches() {
        // target = m / sqrt(1 - v^2 / c^2), every column measured to 0.5 %.
        // A short approximation holds on 90 % of the rows within 2 %; the
        // relation itself holds on nearly all of them.
        let n = 600;
        let mut seed = 11u64;
        let mut uniform = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let (mut m, mut v, mut c, mut y) = (vec![], vec![], vec![], vec![]);
        for _ in 0..n {
            let (m0, c0) = (1.0 + 4.0 * uniform(), 3.0 + 7.0 * uniform());
            let v0 = (1.0 + 1.0 * uniform()).min(0.6 * c0);
            let y0 = m0 / (1.0 - v0 * v0 / (c0 * c0)).sqrt();
            let mut noisy = |x: f64| {
                let (a, b) = (uniform().max(1e-12), uniform());
                let gauss = (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos();
                x * (1.0 + 0.005 * gauss)
            };
            m.push(noisy(m0));
            v.push(noisy(v0));
            c.push(noisy(c0));
            y.push(noisy(y0));
        }
        let table = Table {
            names: vec!["m".into(), "v".into(), "c".into(), "y".into()],
            columns: vec![m, v, c, y],
            decimals: vec![None; 4],
            ..Table::default()
        };
        let config = ScanConfig {
            rel_tolerance: 0.02,
            ..ScanConfig::default()
        };
        let found = scan(&table, &config);
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let y = found.iter().find(|d| d.target == 3).expect("y");
        assert!(y.formula_text.contains("sqrt"), "{texts:?}");
        assert!(y.matched as f64 >= 0.97 * n as f64, "{texts:?}");
    }

    #[test]
    fn a_few_mistyped_cells_do_not_hide_a_long_formula() {
        // y = m / sqrt(1 - v^2 / c^2), with 1 % of the cells typed wrong by
        // up to 30 % (#284). The least-squares fit inside the root used to
        // be pulled off every row by them.
        let n = 600;
        let mut seed = 5u64;
        let mut uniform = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..n {
            let (m, c) = (1.0 + 4.0 * uniform(), 3.0 + 7.0 * uniform());
            let v = (1.0 + uniform()).min(0.6 * c);
            let y = m / (1.0 - v * v / (c * c)).sqrt();
            for (column, x) in columns.iter_mut().zip([m, v, c, y]) {
                let typo = if uniform() < 0.01 {
                    1.0 + 0.6 * (uniform() - 0.5)
                } else {
                    1.0
                };
                column.push(x * typo);
            }
        }
        let table = Table {
            names: vec!["m".into(), "v".into(), "c".into(), "y".into()],
            columns,
            decimals: vec![None; 4],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let y = found.iter().find(|d| d.target == 3).expect("y");
        assert!(y.formula_text.contains("sqrt"), "{texts:?}");
        assert!(y.matched as f64 >= 0.95 * n as f64, "{texts:?}");
    }

    #[test]
    fn a_rate_is_reported_besides_the_total() {
        // net, vat = 0.21 * net to cents, gross = net + vat: vat = gross -
        // net only restates the total; the rate is what tells.
        let net: Vec<f64> = (0..40)
            .map(|i| 5.0 + ((i * 7919) % 49500) as f64 / 100.0)
            .collect();
        let vat: Vec<f64> = net.iter().map(|n| (n * 21.0).round() / 100.0).collect();
        let gross: Vec<f64> = net
            .iter()
            .zip(&vat)
            .map(|(n, v)| ((n + v) * 100.0).round() / 100.0)
            .collect();
        let table = Table {
            names: vec!["net".into(), "vat".into(), "gross".into()],
            columns: vec![net, vat, gross],
            decimals: vec![Some(2); 3],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let vat = found.iter().find(|d| d.target == 1).expect("vat");
        assert!(vat.formula_text.starts_with("0.21 * net"), "{texts:?}");
        assert!(texts.contains(&"net + vat"), "{texts:?}");
    }

    #[test]
    fn a_net_amount_is_found_besides_its_tax_and_total() {
        // net = units * price * (1 - discount / 100), vat = 0.21 * net,
        // gross = net + vat, and a weight and shipping that follow the
        // units: net = gross - vat only restates the total (#464).
        let mut seed = 21u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let cents = |x: f64| (x * 100.0).round() / 100.0;
        let mut columns = vec![vec![]; 8];
        for _ in 0..300 {
            let units = 1.0 + next(12);
            let price = cents(5.0 + next(20000) / 100.0);
            let discount = 5.0 * next(4);
            let net = cents(units * price * (1.0 - discount / 100.0));
            let vat = cents(0.21 * net);
            let weight = ((units * (1.2 + next(80) / 100.0)) * 1000.0).round() / 1000.0;
            let shipping = cents(0.5 * weight + 4.99);
            let row = [
                units,
                price,
                discount,
                net,
                vat,
                cents(net + vat),
                weight,
                shipping,
            ];
            for (c, v) in columns.iter_mut().zip(row) {
                c.push(v);
            }
        }
        let names = [
            "units",
            "unit_price",
            "discount_pct",
            "net",
            "vat",
            "gross",
            "weight_kg",
            "shipping",
        ];
        let table = Table {
            names: names.iter().map(|&n| n.into()).collect(),
            columns,
            decimals: vec![
                Some(0),
                Some(2),
                Some(0),
                Some(2),
                Some(2),
                Some(2),
                Some(3),
                Some(2),
            ],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let net = found.iter().find(|d| d.target == 3).expect("net");
        assert_eq!(net.inputs, vec![0, 1, 2], "{texts:?}");
        assert_eq!(net.matched, 300, "{texts:?}");
        assert!(texts.contains(&"0.21 * net"), "{texts:?}");
        assert!(texts.contains(&"net + vat"), "{texts:?}");
    }

    #[test]
    fn a_conversion_within_a_margin_has_no_offsets_that_cancel() {
        // eur = usd * rate to cents: usd = eur / rate only within 0.01, not
        // `1 * (eur / rate + 112065) - 112065` (#487).
        let mut seed = 11u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 3];
        for _ in 0..60 {
            let usd = (500.0 + next(90000)) / 100.0;
            let rate = (8500.0 + next(1000)) / 10000.0;
            let row = [usd, rate, (usd * rate * 100.0).round() / 100.0];
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["usd", "rate", "eur"].map(String::from).to_vec(),
            columns,
            decimals: vec![Some(2), Some(4), Some(2)],
            ..Table::default()
        };
        let config = ScanConfig::default();
        let usd = explain_column(&table, 0, &config).expect("usd");
        assert!(
            usd.formula_text.starts_with("eur / rate"),
            "{}",
            usd.formula_text
        );
    }

    #[test]
    fn a_sum_of_two_terms_on_sixty_rows() {
        // x = v0 * t + 0.5 * a * t^2 to cents, on 60 rows (#494).
        let mut seed = 31u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..60 {
            let (t, v0, a) = (1.0 + next(40), next(200) / 10.0, (10.0 + next(190)) / 100.0);
            let x = ((v0 * t + 0.5 * a * t * t) * 100.0).round() / 100.0;
            for (col, v) in columns.iter_mut().zip([t, v0, a, x]) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["t", "v0", "a", "x"].map(String::from).to_vec(),
            columns,
            decimals: vec![Some(0), Some(1), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(
            found.iter().any(|d| d.matched == 60 && d.inputs.len() == 3),
            "{texts:?}"
        );
    }

    #[test]
    fn a_total_of_five_columns_of_a_few_values() {
        // total = mon + tue + wed + thu + fri, hours of 0, 4, 6, 7.5, 8 or
        // 9 (#501).
        let mut seed = 41u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as usize
        };
        let hours = [0.0, 4.0, 6.0, 7.5, 8.0, 9.0];
        let mut columns = vec![vec![]; 6];
        for _ in 0..80 {
            let days: Vec<f64> = (0..5).map(|_| hours[next(6)]).collect();
            for (col, v) in columns.iter_mut().zip(&days) {
                col.push(*v);
            }
            columns[5].push(days.iter().sum());
        }
        let table = Table {
            names: ["mon", "tue", "wed", "thu", "fri", "total"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(1); 6],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(texts.contains(&"mon + tue + wed + thu + fri"), "{texts:?}");
    }

    #[test]
    fn a_weighted_grade_is_found_besides_an_average() {
        // avg = (hw + midterm + final) / 3 blurs the search of grade =
        // 0.2 * hw + 0.3 * midterm + 0.5 * final (#482).
        let mut seed = 7u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let cents = |x: f64| (x * 100.0).round() / 100.0;
        let mut columns = vec![vec![]; 5];
        for _ in 0..60 {
            let (a, b, c) = (next(11), next(11), next(11));
            let row = [
                a,
                b,
                c,
                cents((a + b + c) / 3.0),
                cents(0.2 * a + 0.3 * b + 0.5 * c),
            ];
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["hw", "midterm", "final", "avg", "grade"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(0), Some(0), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(
            texts.contains(&"0.2 * hw + 0.3 * midterm + 0.5 * final"),
            "{texts:?}"
        );
    }

    #[test]
    fn the_larger_of_two_columns_and_a_cap_are_found() {
        // winning = max(bid_a, bid_b), losing = min(bid_a, bid_b), paid =
        // min(claim, 500) (#440).
        let mut seed = 5u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 6];
        for _ in 0..60 {
            let (a, b, c) = (1.0 + next(500), 1.0 + next(500), 50.0 + next(1450));
            for (col, v) in columns
                .iter_mut()
                .zip([a, b, a.max(b), a.min(b), c, c.min(500.0)])
            {
                col.push(v);
            }
        }
        let table = Table {
            names: ["bid_a", "bid_b", "winning", "losing", "claim", "paid"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0); 6],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| d.formula_text.clone())
                .unwrap_or_default()
        };
        assert_eq!(text(2), "max(bid_a, bid_b)");
        assert_eq!(text(3), "min(bid_a, bid_b)");
        assert_eq!(text(5), "min(claim, 500)");
    }

    #[test]
    fn the_largest_of_four_columns_is_found() {
        // best_q = max(q1, q2, q3, q4); year = q1 + q2 + q3 + q4 is never
        // the largest (#512).
        let mut seed = 9u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (100 + (seed >> 33) % 900) as f64
        };
        let mut columns = vec![vec![]; 6];
        for _ in 0..60 {
            let q = [next(), next(), next(), next()];
            let row = [
                q[0],
                q[1],
                q[2],
                q[3],
                q.iter().sum(),
                q.iter().copied().fold(0.0, f64::max),
            ];
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["q1", "q2", "q3", "q4", "year", "best_q"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0); 6],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let best = found.iter().find(|d| d.target == 5).expect("best_q");
        assert_eq!(best.formula_text, "max(q1, q2, q3, q4)");
        assert_eq!(best.matched, 60);
    }

    #[test]
    fn prices_in_three_currencies_come_from_one() {
        // usd = 1.08 * eur, gbp = 0.86 * eur: no curve of the row number
        // for gbp, and eur is the input (#524).
        let mut seed = 12u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (100 + (seed >> 33) % 99_900) as f64 / 100.0
        };
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let mut columns = vec![vec![]; 4];
        for i in 0..60 {
            let eur = next();
            for (col, v) in
                columns
                    .iter_mut()
                    .zip([f64::from(i), eur, round2(1.08 * eur), round2(0.86 * eur)])
            {
                col.push(v);
            }
        }
        let table = Table {
            names: ["item", "eur", "usd", "gbp"].map(String::from).to_vec(),
            columns,
            decimals: vec![Some(0), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| d.formula_text.as_str())
        };
        assert_eq!(text(3), Some("0.86 * eur"), "{found:?}");
        // eur is at most usd turned around, one relation with it.
        assert!(text(1).is_none_or(|t| t == "usd / 1.08"), "{found:?}");
    }

    #[test]
    fn no_unit_price_from_a_total_with_discounts_by_quantity() {
        // total = qty * unit_price * (1 - discount_rate): unit_price =
        // 1.111 * total / qty on some rows is that total turned around
        // without the discount (#526).
        let mut seed = 13u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..80 {
            let qty = (1 + next(120)) as f64;
            let price = (100 + next(4900)) as f64 / 100.0;
            let d = if qty < 10.0 {
                0.0
            } else if qty < 50.0 {
                0.05
            } else {
                0.1
            };
            let total = (qty * price * (1.0 - d) * 100.0).round() / 100.0;
            for (col, v) in columns.iter_mut().zip([qty, price, d, total]) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["qty", "unit_price", "discount_rate", "total"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        assert!(!found.iter().any(|d| d.target == 1), "{found:?}");
        assert!(found.iter().any(|d| d.target == 3 && d.matched == 80));
    }

    #[test]
    fn the_diagonal_beside_an_area_and_a_perimeter() {
        // diag = sqrt(width^2 + length^2), with area and perimeter of the
        // same two in the table (#538).
        let mut seed = 38u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let mut columns = vec![vec![]; 5];
        for _ in 0..60 {
            let w = round2(2.0 + 6.0 * next());
            let l = round2(2.0 + 10.0 * next());
            let row = [
                w,
                l,
                round2(w * l),
                round2(2.0 * (w + l)),
                round2(w.hypot(l)),
            ];
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["width", "length", "area", "perimeter", "diag"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(2); 5],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let diag = found.iter().find(|d| d.target == 4).expect("diag");
        assert_eq!(diag.formula_text, "sqrt(width^2 + length^2)");
    }

    #[test]
    fn quantities_held_at_zero() {
        // order_qty = max(2 * reorder_point - stock, 0) (#543).
        let mut seed = 43u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 3];
        for i in 0..80 {
            let stock = next(201);
            let point = [20.0, 50.0, 80.0][i % 3];
            for (col, v) in columns
                .iter_mut()
                .zip([stock, point, (2.0 * point - stock).max(0.0)])
            {
                col.push(v);
            }
        }
        let table = Table {
            names: ["stock", "reorder_point", "order_qty"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0); 3],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let q = found.iter().find(|d| d.target == 2).expect("order_qty");
        assert_eq!(q.formula_text, "max(2 * reorder_point - stock, 0)");
        assert_eq!(q.matched, 80);
    }

    #[test]
    fn an_average_weighted_by_credits() {
        // gpa = (cr1 * g1 + cr2 * g2 + cr3 * g3) / credits (#544).
        let mut seed = 44u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut columns = vec![vec![]; 8];
        for _ in 0..60 {
            let c: Vec<f64> = (0..3)
                .map(|_| [3.0, 4.0, 6.0][(next() * 3.0) as usize])
                .collect();
            let g: Vec<f64> = (0..3)
                .map(|_| (50.0 + 50.0 * next()).round() / 10.0)
                .collect();
            let credits: f64 = c.iter().sum();
            let gpa = (c.iter().zip(&g).map(|(a, b)| a * b).sum::<f64>() / credits * 100.0).round()
                / 100.0;
            let row = [c[0], g[0], c[1], g[1], c[2], g[2], credits, gpa];
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["cr1", "g1", "cr2", "g2", "cr3", "g3", "credits", "gpa"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![
                Some(0),
                Some(1),
                Some(0),
                Some(1),
                Some(0),
                Some(1),
                Some(0),
                Some(2),
            ],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let gpa = found.iter().find(|d| d.target == 7).expect("gpa");
        assert_eq!(
            gpa.formula_text,
            "(cr1 * g1 + cr2 * g2 + cr3 * g3) / credits"
        );
        assert_eq!(gpa.matched, 60);
    }

    #[test]
    fn overtime_is_found_apart_from_the_pay() {
        // pay = rate * (hours + 0.5 * overtime), overtime = max(hours - 40,
        // 0): overtime is not the pay turned around, and hours no bent
        // function of pay / rate (#511).
        let mut seed = 21u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..90 {
            let hours = 20.0 + next(36);
            let rate = 10.0 + next(3000) / 100.0;
            let overtime = (hours - 40.0f64).max(0.0);
            let pay = (rate * (hours.min(40.0) + 1.5 * overtime) * 100.0).round() / 100.0;
            for (col, v) in columns.iter_mut().zip([hours, rate, overtime, pay]) {
                col.push(v);
            }
        }
        let table = Table {
            names: ["hours", "rate", "overtime", "pay"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(2), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| d.formula_text.clone())
        };
        assert_eq!(text(2).as_deref(), Some("max(hours - 40, 0)"));
        assert_eq!(text(0), None, "{found:?}");
        assert!(text(3).is_some_and(|t| t.contains("overtime")));
    }

    #[test]
    fn unit_conversions_of_rounded_readings_are_found() {
        // temp_f = round(1.8 * t + 32, 1) from temp_c = round(t, 1): the
        // reading's rounding, times 1.8, is more than temp_f's own (#445).
        let mut seed = 30u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let round = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        let mut columns = vec![vec![]; 4];
        for _ in 0..300 {
            let (v, t) = (40.0 * next(), -5.0 + 40.0 * next());
            let row = [
                round(v, 2),
                round(3.6 * v, 1),
                round(t, 1),
                round(1.8 * t + 32.0, 1),
            ];
            for (c, x) in columns.iter_mut().zip(row) {
                c.push(x);
            }
        }
        let table = Table {
            names: ["speed_ms", "speed_kmh", "temp_c", "temp_f"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(2), Some(1), Some(1), Some(1)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let text = |t: usize| {
            found
                .iter()
                .find(|d| d.target == t)
                .map(|d| (d.formula_text.clone(), d.matched))
                .unwrap_or_default()
        };
        assert_eq!(text(1), ("3.6 * speed_ms".to_string(), 300));
        assert_eq!(text(3), ("1.8 * temp_c + 32".to_string(), 300));
    }

    #[test]
    fn the_amount_is_reported_rather_than_a_discount_of_three_values() {
        // importe = round(u * p * (1 - d / 100), 2), d one of 0, 5, 10: the
        // relation is shown for the amount, not the discount (#436).
        let mut seed = 9u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..60 {
            let u = 1.0 + next(50) as f64;
            let p = (100 + next(9800)) as f64 / 100.0;
            let d = [0.0, 5.0, 10.0][next(3) as usize];
            let i = (u * p * (1.0 - d / 100.0) * 100.0).round() / 100.0;
            for (c, v) in columns.iter_mut().zip([u, p, d, i]) {
                c.push(v);
            }
        }
        let table = Table {
            names: ["Unidades", "Precio", "Descuento", "Importe"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(2), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        assert!(found.iter().all(|d| d.target != 2));
        let d = found.iter().find(|d| d.target == 3).expect("Importe");
        assert_eq!(d.formula_text, "Unidades * Precio * (1 - 0.01 * Descuento)");
        assert_eq!(d.matched, 60);
    }

    #[test]
    fn minutes_of_a_count_of_seconds() {
        // m = (seconds mod 3600) div 60, not a fitted line within rounding.
        let seconds: Vec<f64> = (0..60).map(|i| ((i * 7919 + 13) % 86400) as f64).collect();
        let h: Vec<f64> = seconds.iter().map(|s| (s / 3600.0).floor()).collect();
        let m: Vec<f64> = seconds
            .iter()
            .map(|s| ((s % 3600.0) / 60.0).floor())
            .collect();
        let table = Table {
            names: ["seconds", "h", "m"].map(String::from).to_vec(),
            columns: vec![seconds, h, m],
            decimals: vec![Some(0); 3],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 2).expect("m");
        assert_eq!(d.formula_text, "(seconds mod 3600) div 60");
    }

    #[test]
    fn a_formula_that_leaves_out_the_tip_gives_way() {
        // each = round(bill * (1 + tip / 100) / people, 2), people 1 to 8:
        // `people = 1.15 * bill / each` stays within 0.5 of the people but
        // leaves out the tip; the relation is stated in full.
        let mut seed = 21u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..60 {
            let bill = (2000 + next(28000)) as f64 / 100.0;
            let tip = [10.0, 15.0, 20.0][next(3) as usize];
            let people = 1.0 + next(8) as f64;
            let each = (bill * (1.0 + tip / 100.0) / people * 100.0).round() / 100.0;
            for (c, v) in columns.iter_mut().zip([bill, tip, people, each]) {
                c.push(v);
            }
        }
        let table = Table {
            names: ["bill", "tip_pct", "people", "each"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(2), Some(0), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        for d in found.iter().filter(|d| d.target == 2) {
            assert!(d.inputs.contains(&1), "{}", d.formula_text);
        }
    }

    #[test]
    fn a_loan_payment_is_found() {
        // payment = P * i / (1 - (1 + i)^(-n)), i = rate_pct / 1200.
        let mut seed = 21u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..60 {
            let p = 1000.0 * (5 + next(46)) as f64;
            let rate = [3.0, 4.0, 5.0, 6.0][next(4) as usize];
            let n = [12.0, 24.0, 36.0, 60.0][next(4) as usize];
            let i = rate / 1200.0;
            let pay = (p * i / (1.0 - (1.0 + i).powf(-n)) * 100.0).round() / 100.0;
            for (c, v) in columns.iter_mut().zip([p, rate, n, pay]) {
                c.push(v);
            }
        }
        let table = Table {
            names: ["principal", "rate_pct", "months", "payment"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(0), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 3).expect("payment");
        assert_eq!(
            d.formula_text,
            "principal * rate_pct / 1200 / (1 - (1 + rate_pct / 1200)^(-months))"
        );
        assert_eq!(d.matched, 60);
    }

    #[test]
    fn a_loan_payment_over_years_paid_monthly_is_found() {
        // payment = P * r / 12 / (1 - (1 + r / 12)^(-12 * years)) (#584).
        let mut seed = 5u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..50 {
            let p = 2500.0 * (2 + next(119)) as f64;
            let rate = [0.03, 0.035, 0.04, 0.045, 0.05, 0.06][next(6) as usize];
            let years = [5.0, 10.0, 15.0, 20.0, 30.0][next(5) as usize];
            let i: f64 = rate / 12.0;
            let pay = (p * i / (1.0 - (1.0 + i).powf(-12.0 * years)) * 100.0).round() / 100.0;
            for (c, v) in columns.iter_mut().zip([p, rate, years, pay]) {
                c.push(v);
            }
        }
        let table = Table {
            names: ["principal", "annual_rate", "years", "monthly_payment"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(3), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 3).expect("payment");
        assert!(d.formula_text.contains("12 * years"), "{}", d.formula_text);
        assert_eq!(d.matched, 50);
    }

    #[test]
    fn a_distance_and_resistors_in_parallel_from_rounded_values() {
        // sqrt(dx^2 + dy^2) and r1 * r2 / (r1 + r2), to 2 and 3 decimals:
        // longer than the usual search, found by the one for few inputs.
        let mut seed = 31u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let round = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        let (mut a, mut b, mut c) = (vec![], vec![], vec![]);
        let (mut p, mut q, mut r) = (vec![], vec![], vec![]);
        for _ in 0..60 {
            let (dx, dy) = ((1 + next(100)) as f64, (1 + next(100)) as f64);
            a.push(dx);
            b.push(dy);
            c.push(round(dx.hypot(dy), 2));
            let (r1, r2) = (
                (100 + next(900)) as f64 / 100.0,
                (100 + next(900)) as f64 / 100.0,
            );
            p.push(r1);
            q.push(r2);
            r.push(round(r1 * r2 / (r1 + r2), 3));
        }
        let hyp = Table {
            names: ["dx", "dy", "distance"].map(String::from).to_vec(),
            columns: vec![a, b, c],
            decimals: vec![Some(0), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&hyp, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 2).expect("distance");
        assert_eq!(d.formula_text, "sqrt(dx^2 + dy^2)");
        let parallel = Table {
            names: ["r1", "r2", "r_parallel"].map(String::from).to_vec(),
            columns: vec![p, q, r],
            decimals: vec![Some(2), Some(2), Some(3)],
            ..Table::default()
        };
        let found = scan(&parallel, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 2).expect("r_parallel");
        assert_eq!(d.formula_text, "r1 * r2 / (r1 + r2)");
    }

    #[test]
    fn compound_interest_is_found() {
        // balance = round(principal * (1 + rate_pct / 100)^years, 2) (#430).
        let mut seed = 3u64;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as f64
        };
        let mut columns = vec![vec![]; 4];
        for _ in 0..60 {
            let p = 1000.0 + next(19_001);
            let r = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0][next(7) as usize];
            let y = 1.0 + next(30);
            let b = (p * (1.0_f64 + r / 100.0).powf(y) * 100.0).round() / 100.0;
            for (c, v) in columns.iter_mut().zip([p, r, y, b]) {
                c.push(v);
            }
        }
        let table = Table {
            names: ["principal", "rate_pct", "years", "balance"]
                .map(String::from)
                .to_vec(),
            columns,
            decimals: vec![Some(0), Some(1), Some(0), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let d = found.iter().find(|d| d.target == 3).expect("balance");
        assert_eq!(d.formula_text, "principal * (1 + rate_pct / 100)^years");
        assert_eq!(d.matched, 60);
    }

    #[test]
    fn a_column_that_barely_varies_does_not_stand_in_for_a_constant() {
        // Trips (#394): `start` and `end` are minutes since 1970, varying
        // by 0.3 % over the file, and speed is rounded to 0.1 km/h.
        // `5.6e-10 * end * minutes * speed_kmh` held as well as `minutes *
        // speed_kmh / 60` and was reported.
        let gaps: [u32; 59] = [
            277, 387, 145, 178, 155, 190, 224, 249, 71, 259, 33, 125, 286, 144, 138, 140, 135, 202,
            120, 264, 179, 170, 166, 33, 316, 231, 65, 164, 194, 266, 327, 102, 278, 346, 288, 168,
            337, 188, 94, 253, 100, 298, 242, 335, 49, 223, 319, 242, 218, 249, 138, 330, 348, 256,
            323, 211, 268, 177, 337,
        ];
        let minutes: [u32; 60] = [
            84, 106, 8, 88, 19, 53, 6, 40, 25, 22, 21, 31, 116, 30, 28, 119, 51, 38, 109, 81, 13,
            66, 66, 12, 100, 7, 51, 62, 84, 20, 49, 37, 80, 115, 16, 83, 48, 16, 44, 85, 66, 15,
            56, 110, 23, 107, 21, 21, 18, 24, 42, 71, 93, 40, 120, 110, 85, 28, 70, 51,
        ];
        let tenths: [u32; 60] = [
            212, 555, 674, 51, 304, 440, 588, 154, 612, 498, 114, 621, 142, 436, 753, 313, 338, 61,
            486, 546, 255, 560, 383, 212, 293, 444, 307, 47, 765, 607, 415, 623, 601, 244, 175,
            296, 228, 257, 150, 128, 138, 789, 35, 208, 54, 400, 785, 508, 143, 56, 122, 368, 586,
            240, 126, 791, 750, 80, 628, 60,
        ];
        let mut start = vec![29_539_200.0];
        for g in gaps {
            start.push(start[start.len() - 1] + f64::from(g));
        }
        let minutes: Vec<f64> = minutes.iter().map(|&m| f64::from(m)).collect();
        let end: Vec<f64> = start.iter().zip(&minutes).map(|(s, m)| s + m).collect();
        let distance: Vec<f64> = tenths.iter().map(|&d| f64::from(d) / 10.0).collect();
        let speed: Vec<f64> = distance
            .iter()
            .zip(&minutes)
            .map(|(d, m)| (d / m * 600.0).round() / 10.0)
            .collect();
        let table = Table {
            names: ["start", "end", "minutes", "distance_km", "speed_kmh"]
                .map(String::from)
                .to_vec(),
            columns: vec![start, end, minutes, distance, speed],
            decimals: vec![Some(0), Some(0), Some(0), Some(1), Some(1)],
            timestamps: vec![true, true, false, false, false],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        let distance = found.iter().filter(|d| d.target == 3);
        assert!(
            distance.clone().all(|d| d.formula.vars() == vec![2, 4]),
            "{texts:?}"
        );
    }

    #[test]
    fn a_whole_number_column_does_not_take_a_formula_that_only_holds_rounded() {
        // total = qty * unit_price * (1 - discount), exactly. qty = total /
        // (unit_price - discount) gives 0.91 for a quantity of 1, which
        // rounds to it, but only total's formula is right.
        let qty = vec![2.0, 1.0, 5.0, 3.0, 10.0, 4.0, 2.0, 6.0];
        let price = vec![12.5, 8.0, 3.2, 12.5, 1.1, 8.0, 3.2, 1.1];
        let discount = vec![0.0, 0.1, 0.0, 0.1, 0.05, 0.0, 0.05, 0.0];
        let total = vec![25.0, 7.2, 16.0, 33.75, 10.45, 32.0, 6.08, 6.6];
        let table = Table {
            names: vec![
                "qty".into(),
                "unit_price".into(),
                "discount".into(),
                "total".into(),
            ],
            columns: vec![qty, price, discount, total],
            decimals: vec![Some(0), Some(2), Some(2), Some(2)],
            ..Table::default()
        };
        let found = scan(&table, &ScanConfig::default());
        let texts: Vec<&str> = found.iter().map(|d| d.formula_text.as_str()).collect();
        assert!(found.iter().all(|d| d.target != 0), "{texts:?}");
        let total = found.iter().find(|d| d.target == 3).expect("total");
        assert_eq!(total.matched, 8, "{texts:?}");
    }

    #[test]
    fn complicated_formulas_need_enough_rows() {
        // Six unrelated rows: some long formula may fit them, but it is not evidence.
        let table = Table {
            names: vec!["id".into(), "x".into()],
            columns: vec![
                vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
                vec![2.5, 1.25, 3.0, 10.0, 0.5, 7.0],
            ],
            decimals: vec![Some(0), Some(2)],
            ..Table::default()
        };
        assert!(explain_column(&table, 0, &ScanConfig::default()).is_none());
    }

    #[test]
    fn units_from_the_table_are_used() {
        use crate::units::parse_unit;
        // Kinetic energy with units: E = 0.5 * m * v^2.
        let m = [1.0, 2.0, 3.5, 0.5, 7.0, 4.0, 2.5, 6.0, 1.5, 9.0];
        let v = [3.0, 1.0, 2.0, 8.0, 0.5, 4.0, 6.0, 1.5, 2.5, 3.0];
        let e: Vec<f64> = m.iter().zip(&v).map(|(m, v)| 0.5 * m * v * v).collect();
        let table = Table {
            names: vec!["m".into(), "v".into(), "E".into()],
            columns: vec![m.to_vec(), v.to_vec(), e],
            units: ["kg", "m/s", "J"]
                .iter()
                .map(|u| parse_unit(u).ok())
                .collect(),
            ..Table::default()
        };
        let d = explain_column(&table, 2, &ScanConfig::default()).unwrap();
        assert_eq!(d.formula_text, "0.5 * m * v^2");
    }

    #[test]
    fn nested_transcendentals_are_not_near_misses() {
        let parse = |t: &str| crate::parse::parse_template(t, &["x", "y"]).unwrap().0;
        for t in [
            "a - b * sin(log(x))^2",
            "a * x * cos(sin(y)) - 1",
            "exp(cos(x))",
        ] {
            assert!(nests_transcendentals(&parse(t)), "{t}");
        }
        for t in [
            "a * exp(-x^2)",
            "sin(x) * cos(y)",
            "log(x) + sqrt(y)",
            "a * x / y",
        ] {
            assert!(!nests_transcendentals(&parse(t)), "{t}");
        }
    }

    #[test]
    fn missing_values_are_skipped() {
        let mut table = invoices();
        table.columns[0][2] = f64::NAN;
        let d = explain_column(&table, 2, &ScanConfig::default()).unwrap();
        assert_eq!(d.formula_text, "price * quantity");
        assert_eq!(d.checked, 11);
    }

    #[test]
    fn samples_are_distinct_and_reproducible() {
        let rows: Vec<usize> = (0..40).collect();
        let s = samples(&rows, 8, 4);
        assert_eq!(s, samples(&rows, 8, 4));
        assert!(s
            .iter()
            .all(|x| x.len() == 8 && x.windows(2).all(|w| w[0] < w[1])));
        assert_ne!(s[0], s[1]);
    }

    #[test]
    fn subsets_cover_different_rows() {
        let rows: Vec<usize> = (0..100).collect();
        let s = subsets(&rows, 10, 3);
        assert_eq!(s.len(), 3);
        assert!(s.iter().all(|x| x.len() == 10));
        assert_ne!(s[0], s[1]);
        assert_eq!(subsets(&rows[..5], 10, 3), vec![rows[..5].to_vec()]);
    }
}
