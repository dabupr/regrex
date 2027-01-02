//! Checking a rule as a scan writes it: `late = yes when delivered > due,
//! else no`, `band = low when income < 20000; mid when 20000 <= income <
//! 50000; high when income >= 50000`, `alone = 1 when sibsp = 0 and parch
//! = 0, else 0` (#610).
//!
//! The branches are tried in order and the first whose condition holds
//! gives the label (`otherwise` before a branch says the same). A row is
//! checked when the column is known and a branch holds, or every value the
//! rule reads is known.

use regrex_core::parse::parse_expr;
use regrex_core::Table;

use crate::report::{RuleJson, RuleMiss};

/// Whether `text` (after an optional `column =`) is a rule rather than a
/// formula: it has `label when condition`.
pub fn is_rule(text: &str) -> bool {
    let text = normalized(text);
    let body = split_rule(&text).1;
    body.contains(" when ") || body.trim_end().ends_with(" when") || regime_as_rule(body).is_some()
}

/// `text` in the words the rule reader takes: `≥`, `≤`, `≠` and `&&` as an
/// assistant may write them, and Python's conditional expression, `fee ==
/// 0.1 * amount if segment == 'retail' else 0`, as `fee = 0.1 * amount when
/// segment == 'retail', else 0` (#673).
fn normalized(text: &str) -> String {
    let text = text
        .replace('≥', ">=")
        .replace('≤', "<=")
        .replace('≠', "!=")
        .replace(" && ", " and ")
        .replace(",else ", ", else ");
    let text = crate::own_formula::without_frame(&crate::own_formula::sql_alias(&text));
    let text = condition_words(&sql_words(&text));
    if let Some(rule) = case_as_rule(&text).or_else(|| select_as_rule(&text)) {
        return rule;
    }
    if let Some(rule) = call_as_rule(&text) {
        return rule;
    }
    if text.contains(" when ") || !text.contains(" if ") {
        return text;
    }
    // `fee == …`: the column the rule sets, as Python compares it.
    let text = match text.split_once("==") {
        Some((left, right))
            if !left.trim().is_empty()
                && !left.contains(" if ")
                && left.trim().chars().all(|c| c.is_alphanumeric() || c == '_') =>
        {
            format!("{} ={right}", left.trim_end())
        }
        _ => text,
    };
    // `a if c1 else b if c2 else c`: `a when c1; b when c2, else c`.
    let parts: Vec<&str> = text.split(" else ").map(str::trim).collect();
    let (last, cases) = parts.split_last().expect("split gives one part");
    let mut out: Vec<String> = Vec::new();
    for case in cases {
        match case.split_once(" if ") {
            Some((label, condition)) => {
                out.push(format!("{} when {}", label.trim(), condition.trim()))
            }
            None => return text,
        }
    }
    let joined = out.join("; ");
    match last.split_once(" if ") {
        Some((label, condition)) => {
            let sep = if joined.is_empty() { "" } else { "; " };
            format!("{joined}{sep}{} when {}", label.trim(), condition.trim())
        }
        None if joined.is_empty() => text,
        None => format!("{joined}, else {last}"),
    }
}

/// Conditions as a spreadsheet or pandas writes them, in the rule's words
/// (#681): `OR(a, b)` and `AND(a, b)`, `x.isin(['a', 'b'])` as `x in ('a',
/// 'b')`, and pandas' `(a) & (b)` and `(a) | (b)`.
fn condition_words(text: &str) -> String {
    let mut text = text.replace(" & ", " and ").replace(" | ", " or ");
    // `OR(…)` and `AND(…)`, innermost first.
    'calls: loop {
        let lower = text.to_ascii_lowercase();
        for (name, join) in [("or(", " or "), ("and(", " and ")] {
            let mut from = 0;
            while let Some(i) = lower[from..].find(name).map(|i| i + from) {
                from = i + 1;
                let at_word = lower[..i]
                    .chars()
                    .last()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
                if !at_word {
                    continue;
                }
                let open = i + name.len();
                let Some(close) = closing(&text, open) else {
                    continue;
                };
                let Some(args) = top_level_args(&text[open..close]) else {
                    continue;
                };
                if args.len() < 2 {
                    continue;
                }
                let joined: Vec<&str> = args.iter().map(|a| a.trim()).collect();
                text = format!("{}{}{}", &text[..i], joined.join(join), &text[close + 1..]);
                continue 'calls;
            }
        }
        break;
    }
    // `region.isin(['north', 'south'])`.
    while let Some(i) = text.find(".isin(") {
        let open = i + ".isin(".len();
        let Some(close) = closing(&text, open) else {
            break;
        };
        let inner = text[open..close].trim();
        let inner = inner
            .strip_prefix('[')
            .and_then(|x| x.strip_suffix(']'))
            .or_else(|| inner.strip_prefix('(').and_then(|x| x.strip_suffix(')')))
            .unwrap_or(inner);
        text = format!("{} in ({inner}){}", &text[..i], &text[close + 1..]);
    }
    text
}

/// SQL's `AND`, `OR`, `IN`, `NOT IN` and `<>` in the rule's words, outside
/// quotes (#682).
fn sql_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quote = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ' ') => {
                let word = [
                    (" NOT IN ", " not in "),
                    (" AND ", " and "),
                    (" OR ", " or "),
                    (" IN ", " in "),
                    (" <> ", " != "),
                ]
                .iter()
                .find(|(sql, _)| rest.starts_with(sql));
                if let Some((sql, ours)) = word {
                    out.push_str(ours);
                    rest = &rest[sql.len()..];
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// SQL's `CASE WHEN c1 THEN a WHEN c2 THEN b ELSE d END` as the rule `a
/// when c1; b when c2, else d` (#682). `None` for other text.
fn case_as_rule(text: &str) -> Option<String> {
    let (named, body) = match split_rule(text) {
        (Some(name), body) => (format!("{name} = "), body),
        (None, body) => (String::new(), body),
    };
    let body = body.trim();
    let upper = body.to_ascii_uppercase();
    if !upper.starts_with("CASE ") || !upper.ends_with(" END") {
        return None;
    }
    // Keywords outside quotes, in order.
    let mut marks: Vec<(usize, &str)> = Vec::new();
    let mut quote = None;
    for (i, c) in body.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ' ') => {
                for k in [" WHEN ", " THEN ", " ELSE ", " END"] {
                    if upper[i..].starts_with(k) {
                        marks.push((i, k.trim()));
                    }
                }
            }
            _ => {}
        }
    }
    let mut cases = Vec::new();
    let mut otherwise = None;
    for (n, &(at, word)) in marks.iter().enumerate() {
        let start = at + word.len() + 1;
        let end = marks.get(n + 1).map_or(body.len(), |m| m.0);
        let part = body.get(start..end)?.trim();
        match word {
            "WHEN" => cases.push((part, None)),
            "THEN" => cases.last_mut()?.1 = Some(part),
            "ELSE" => otherwise = Some(part),
            _ => {}
        }
    }
    let branches = cases
        .iter()
        .map(|(cond, label)| Some(format!("{} when {cond}", (*label)?)))
        .collect::<Option<Vec<_>>>()?;
    if branches.is_empty() {
        return None;
    }
    let else_part = otherwise.map(|o| format!(", else {o}")).unwrap_or_default();
    Some(format!("{named}{}{else_part}", branches.join("; ")))
}

/// NumPy's `np.select([c1, c2], [a, b], default=d)`, as `--export python`
/// writes a rule, as `a when c1; b when c2, else d` (#682).
fn select_as_rule(text: &str) -> Option<String> {
    let (named, body) = match split_rule(text) {
        (Some(name), body) => (format!("{name} = "), body),
        (None, body) => (String::new(), body),
    };
    let body = body.trim();
    let open = ["np.select(", "numpy.select(", "select("]
        .iter()
        .find_map(|f| body.starts_with(f).then_some(f.len()))?;
    if closing(body, open)? != body.len() - 1 {
        return None;
    }
    let args = top_level_args(&body[open..body.len() - 1])?;
    let list = |a: &str| -> Option<Vec<String>> {
        let inner = a.trim().strip_prefix('[')?.strip_suffix(']')?;
        top_level_args(inner)
    };
    let conditions = list(args.first()?)?;
    let labels = list(args.get(1)?)?;
    if conditions.len() != labels.len() || conditions.is_empty() {
        return None;
    }
    let default = args.get(2).map(|d| {
        let d = d.trim();
        d.strip_prefix("default")
            .map_or(d, |r| r.trim_start().trim_start_matches('=').trim())
    });
    let branches: Vec<String> = labels
        .iter()
        .zip(&conditions)
        .map(|(l, c)| {
            let c = c.trim();
            let c = c
                .strip_prefix('(')
                .and_then(|x| x.strip_suffix(')'))
                .filter(|_| closing(c, 1) == Some(c.len() - 1))
                .unwrap_or(c);
            format!("{} when {}", l.trim(), c.trim())
        })
        .collect();
    let else_part = match default {
        Some(d) if d != "None" && d != "np.nan" => format!(", else {d}"),
        _ => String::new(),
    };
    Some(format!("{named}{}{else_part}", branches.join("; ")))
}

/// Where the parenthesis opened just before `open` closes.
pub(crate) fn closing(text: &str, open: usize) -> Option<usize> {
    let mut depth = 1;
    let mut quote = None;
    for (j, c) in text[open..].char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + j);
                }
            }
            _ => {}
        }
    }
    None
}

/// The parts of a condition joined by `or` (or `||`), outside parentheses
/// and quotes.
fn or_parts(cond: &str) -> Result<Vec<&str>, String> {
    let cond = cond.trim();
    let b = cond.as_bytes();
    let (mut depth, mut quote, mut start, mut parts) = (0i32, None, 0, Vec::new());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(c),
            (None, b'(' | b'{' | b'[') => depth += 1,
            (None, b')' | b'}' | b']') => depth -= 1,
            _ => {}
        }
        if quote.is_none() {
            for sep in [" or ", " || "] {
                if cond[i..].starts_with(sep) {
                    if depth != 0 {
                        return Err(format!(
                            "`{cond}`: write `or` outside parentheses, as `a and b or c`"
                        ));
                    }
                    parts.push(&cond[start..i]);
                    start = i + sep.len();
                    i = start - 1;
                    break;
                }
            }
        }
        i += 1;
    }
    parts.push(&cond[start..]);
    Ok(parts)
}

/// `IF(cond, a, b)` as a spreadsheet writes it, or `np.where(cond, a, b)`,
/// nested in `b` too, as `a when cond, else b` (#674). `None` for other
/// text.
fn call_as_rule(text: &str) -> Option<String> {
    let (named, body) = match split_rule(text) {
        (Some(name), body) => (format!("{name} = "), body),
        (None, body) => (String::new(), body),
    };
    let mut cases = Vec::new();
    let mut rest = body.trim().trim_start_matches('=').trim().to_string();
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(open) = ["if(", "np.where(", "numpy.where(", "where("]
            .iter()
            .find_map(|f| lower.starts_with(f).then_some(f.len()))
        else {
            break;
        };
        if !rest.ends_with(')') {
            return None;
        }
        let args = top_level_args(&rest[open..rest.len() - 1])?;
        let [cond, yes, no] = args.as_slice() else {
            return None;
        };
        // `=` in a spreadsheet's condition is a comparison, as it is in a rule.
        cases.push(format!("{} when {}", yes.trim(), cond.trim()));
        rest = no.trim().to_string();
    }
    if cases.is_empty() {
        return None;
    }
    Some(format!("{named}{}, else {rest}", cases.join("; ")))
}

/// The comma-separated arguments of a call, `None` when the parentheses or
/// quotes do not balance.
pub(crate) fn top_level_args(text: &str) -> Option<Vec<String>> {
    let (mut depth, mut quote, mut out, mut current) = (0i32, None, Vec::new(), String::new());
    for c in text.chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        if depth < 0 {
            return None;
        }
        current.push(c);
    }
    (depth == 0 && quote.is_none()).then(|| {
        out.push(current);
        out
    })
}

/// A formula per category as a scan writes it, `by segment: staff: 0;
/// retail: 0.1 * amount`, as the rule it is: `0 when segment = staff; 0.1 *
/// amount when segment = retail` (#660). `None` for other text, and for a
/// piece with constants fitted per run of rows.
fn regime_as_rule(body: &str) -> Option<String> {
    let (column, pieces) = body.trim().strip_prefix("by ")?.split_once(':')?;
    let column = column.trim();
    if column.is_empty() || column.contains(['(', ')', '*', '+']) {
        return None;
    }
    let mut branches = Vec::new();
    for piece in pieces.split(';') {
        let (value, formula) = piece.trim().split_once(": ")?;
        let (value, formula) = (value.trim(), formula.trim());
        if value.is_empty() || formula.is_empty() || formula.contains("per run") {
            return None;
        }
        let value = if value
            .chars()
            .all(|c| c.is_alphanumeric() || "_-.".contains(c))
        {
            value.to_string()
        } else {
            format!("'{value}'")
        };
        branches.push(format!("{formula} when {column} = {value}"));
    }
    Some(branches.join("; "))
}

/// `late = yes when …` as `(Some("late"), "yes when …")`: the column is
/// before the first `=` when no `when` comes before it.
fn split_rule(text: &str) -> (Option<&str>, &str) {
    let b = text.as_bytes();
    for i in 0..b.len() {
        let before = i.checked_sub(1).map(|j| b[j]);
        if b[i] == b'='
            && !matches!(before, Some(b'<' | b'>' | b'!' | b'='))
            && b.get(i + 1) != Some(&b'=')
        {
            let left = &text[..i];
            if left.contains(" when ") || left.trim().is_empty() {
                break;
            }
            return (Some(left.trim()), text[i + 1..].trim());
        }
    }
    (None, text.trim())
}

/// One side of a comparison.
pub(crate) enum Operand {
    Column(usize),
    Number(f64),
    Formula(Vec<f64>, regrex_core::Expr),
    Text(String),
}

/// A value on one row.
#[derive(PartialEq)]
enum Value<'a> {
    Number(f64),
    Text(&'a str),
}

#[derive(Clone, Copy)]
pub(crate) enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

pub(crate) enum Atom {
    /// `a < b`, or `a <= b < c` (two comparisons of the middle one).
    Compare(Vec<Operand>, Vec<Cmp>),
    /// `x in {a, b}` (`negated`: `not in`).
    In(Operand, Vec<String>, bool),
}

/// What a branch gives: a label, or a formula's values (`0.9 * price when
/// member = 1, else price`, as a scan writes a formula per case).
pub(crate) struct Label {
    pub(crate) text: String,
    values: Option<Vec<f64>>,
    /// The formula, when the label is one.
    pub(crate) formula: Option<regrex_core::Expr>,
}

impl Label {
    fn new(table: &Table, column: usize, text: &str, inputs: &mut Vec<usize>) -> Self {
        // A quoted label is the label itself, `'yes'` (#673).
        let quoted = unquoted(text.trim());
        let text = quoted.unwrap_or(text.trim()).to_string();
        // A column of text labels takes labels, even one named like a
        // column.
        if quoted.is_some() || table.labels.get(column).is_some_and(Option::is_some) {
            return Label {
                text,
                values: None,
                formula: None,
            };
        }
        let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
        let formula = parse_expr(&text, &names)
            .ok()
            .filter(|e| !e.vars().is_empty());
        for c in formula.iter().flat_map(regrex_core::Expr::vars) {
            if !inputs.contains(&c) {
                inputs.push(c);
            }
        }
        let values = formula
            .as_ref()
            .map(|e| e.eval(&table.columns, &[], table.n_rows()));
        Label {
            text,
            values,
            formula,
        }
    }

    /// The label on row `r`: its text, and its number when it is a formula
    /// (`None` where the formula has no value).
    fn at(&self, r: usize) -> Option<Said<'_>> {
        match &self.values {
            Some(v) => v[r].is_finite().then_some((self.text.as_str(), Some(v[r]))),
            None => Some((self.text.as_str(), None)),
        }
    }
}

/// A label said on a row, with its number when it is a formula.
type Said<'a> = (&'a str, Option<f64>);

pub(crate) struct Branch {
    pub(crate) label: Label,
    pub(crate) all: Vec<Atom>,
}

/// A rule read against a table.
pub(crate) struct Parsed {
    pub(crate) column: usize,
    body: String,
    pub(crate) branches: Vec<Branch>,
    pub(crate) otherwise: Option<Label>,
    inputs: Vec<usize>,
}

impl Parsed {
    /// `text` read against `table`; a text value that no row of its column
    /// says is a mistake only when `strict`.
    pub(crate) fn new(table: &Table, target: Option<&str>, text: &str) -> Result<Self, String> {
        Self::read(table, target, text, false)
    }

    fn read(table: &Table, target: Option<&str>, text: &str, strict: bool) -> Result<Self, String> {
        let text = crate::own_formula::with_spaced_names(&normalized(text), &table.names);
        let (named, body) = split_rule(&text);
        let regime = regime_as_rule(body);
        let body = regime.as_deref().unwrap_or(body);
        let name = named
            .or(target)
            .ok_or("give the column the rule sets: `late = yes when delivered > due, else no`")?;
        let column = find_column(table, name)?;
        if let (Some(a), Some(b)) = (named, target) {
            if find_column(table, a)? != find_column(table, b)? {
                return Err(format!("the rule is for {a}, not for {b}"));
            }
        }
        let mut inputs: Vec<usize> = Vec::new();
        // `, else no`, or `,else no`.
        let (list, otherwise) = match body.rfind(", else ").or_else(|| body.rfind(",else ")) {
            Some(i) => {
                let rest = body[i + 1..].trim_start();
                (&body[..i], rest.strip_prefix("else "))
            }
            None => (body, None),
        };
        let mut branches: Vec<Branch> = Vec::new();
        for b in list.split("; ") {
            let b = b.trim();
            let b = b.strip_prefix("otherwise ").unwrap_or(b);
            let (label, cond) = b
                .split_once(" when ")
                .or_else(|| b.strip_suffix(" when").map(|l| (l, "")))
                .ok_or_else(|| format!("`{b}` has no `when`: write `label when condition`"))?;
            if cond.trim().is_empty() {
                return Err(format!("`{b}` has no condition after `when`"));
            }
            // `a or b` gives the label as `label when a; label when b` does,
            // with `and` binding tighter (#675).
            for any in or_parts(cond)? {
                let all = any
                    .split(" and ")
                    .map(|a| atom(table, a.trim(), strict, &mut inputs))
                    .collect::<Result<Vec<_>, String>>()?;
                let label = Label::new(table, column, label, &mut inputs);
                branches.push(Branch { label, all });
            }
        }
        let otherwise = otherwise.map(|e| Label::new(table, column, e, &mut inputs));
        Ok(Parsed {
            column,
            body: body.trim().to_string(),
            branches,
            otherwise,
            inputs,
        })
    }

    /// The label the rule gives row `r`, if it gives one.
    fn said(&self, table: &Table, r: usize) -> Option<Said<'_>> {
        // A branch that reads a missing value does not hold, as in a
        // scan: `child when age < 16; otherwise …` goes on to the next
        // branch without the age. Only the `else` needs every value.
        let mut unknown = false;
        for b in &self.branches {
            match holds_all(table, &b.all, r) {
                Some(true) => return b.label.at(r),
                Some(false) => {}
                None => unknown = true,
            }
        }
        if unknown {
            return None;
        }
        // With no `else` and no branch that holds, the rule says nothing.
        self.otherwise.as_ref()?.at(r)
    }
}

/// Checks `text` on `table`: the rule for column `target` (or the column
/// before its `=`), with the rows it holds on and those that break it.
pub fn check_rule(table: &Table, target: Option<&str>, text: &str) -> Result<RuleJson, String> {
    checked(table, Parsed::read(table, target, text, true)?)
}

/// [`check_rule`] for a rule saved from another file: a value that no row
/// says here is no mistake.
pub(crate) fn recheck_rule(table: &Table, column: &str, text: &str) -> Result<RuleJson, String> {
    checked(table, Parsed::new(table, Some(column), text)?)
}

fn checked(table: &Table, rule: Parsed) -> Result<RuleJson, String> {
    let (mut matched, mut checked, mut wrong) = (0usize, 0usize, Vec::new());
    for r in 0..table.n_rows() {
        let Some(actual) = value(table, rule.column, r) else {
            continue;
        };
        let Some(said) = rule.said(table, r) else {
            continue;
        };
        checked += 1;
        if same(table, rule.column, &actual, said) {
            matched += 1;
        } else {
            wrong.push(r);
        }
    }
    if checked == 0 {
        return Err("no row has the column and every value the rule reads".into());
    }
    Ok(RuleJson {
        column: table.names[rule.column].clone(),
        rule: rule.body.clone(),
        inputs: rule
            .inputs
            .iter()
            .map(|&i| table.names[i].clone())
            .collect(),
        matched_rows: matched,
        checked_rows: checked,
        wrong_count: wrong.len(),
        wrong_rows: wrong
            .iter()
            .take(crate::agent::MAX_ROWS)
            .map(|w| w + 1)
            .collect(),
        wrong: wrong
            .iter()
            .take(MAX_SHOWN)
            .map(|&r| RuleMiss {
                row: r + 1,
                actual: value(table, rule.column, r).map_or_else(String::new, |v| shown(&v)),
                expected: rule
                    .said(table, r)
                    .map_or_else(String::new, |(text, number)| {
                        number.map_or_else(|| text.to_string(), |y| shown(&Value::Number(y)))
                    }),
                values: rule
                    .inputs
                    .iter()
                    .filter_map(|&i| Some((table.names[i].clone(), shown(&value(table, i, r)?))))
                    .collect(),
            })
            .collect(),
    })
}

/// How many breaking rows a checked rule shows with their values.
const MAX_SHOWN: usize = 5;

/// A value as the file writes it (whole numbers without `.0`).
fn shown(v: &Value) -> String {
    match v {
        Value::Text(t) => (*t).to_string(),
        Value::Number(x) => {
            let x = (x * 1e9).round() / 1e9;
            format!("{x}")
        }
    }
}

/// The label a rule gives a row (`None` where it gives none), and whether
/// the row's own value follows it (`None` where the row has none).
pub type RowLabel = (Option<String>, Option<bool>);

/// What the rule `text` for column `column` gives each row of `table`
/// (`None` where it gives nothing), and whether each row's own value
/// follows it (`None` where the row has none): what `fill` writes into
/// empty cells.
pub fn labels(table: &Table, column: &str, text: &str) -> Result<Vec<RowLabel>, String> {
    let rule = Parsed::new(table, Some(column), text)?;
    Ok((0..table.n_rows())
        .map(|r| {
            let said = rule.said(table, r);
            let follows = value(table, rule.column, r)
                .and_then(|v| said.map(|s| same(table, rule.column, &v, s)));
            let text = said.map(|(text, number)| match number {
                Some(x) => match table.decimals.get(rule.column).copied().flatten() {
                    Some(d) => format!("{x:.*}", d as usize),
                    None => regrex_core::expr::format_number(x),
                },
                None => text.to_string(),
            });
            (text, follows)
        })
        .collect())
}

fn find_column(table: &Table, name: &str) -> Result<usize, String> {
    let name = name.trim().trim_matches('`');
    if let Some(i) = table.names.iter().position(|n| n == name) {
        return Ok(i);
    }
    if let Some(i) = table
        .names
        .iter()
        .position(|n| n.eq_ignore_ascii_case(name))
    {
        return Ok(i);
    }
    // `shipping_regrex`, as `--export` names the column it computes (#683).
    if let Some(bare) = name.strip_suffix("_regrex") {
        return find_column(table, bare);
    }
    let hint = crate::own_formula::likely_column(name, &table.names)
        .map(|c| format!(" (did you mean {c}?)"))
        .unwrap_or_default();
    Err(format!(
        "no column named \"{name}\"{hint}. Columns: {}",
        table.names.join(", ")
    ))
}

fn atom(table: &Table, text: &str, strict: bool, inputs: &mut Vec<usize>) -> Result<Atom, String> {
    // `(delivered > due)` is `delivered > due`.
    let text = match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) if !inner.contains(['(', ')']) => inner.trim(),
        _ => text,
    };
    for (word, negated) in [(" not in ", true), (" in ", false)] {
        if let Some((left, set)) = text.split_once(word) {
            let set = set.trim();
            // `{a, b}`, and `(a, b)` or `[a, b]` as SQL and Python write it.
            let list = [('{', '}'), ('(', ')'), ('[', ']')]
                .iter()
                .find_map(|&(open, close)| set.strip_prefix(open)?.strip_suffix(close));
            if let Some(list) = list {
                let values: Vec<String> = list
                    .split(',')
                    .map(|v| unquoted(v.trim()).unwrap_or(v.trim()).to_string())
                    .filter(|v| !v.is_empty())
                    .collect();
                if values.is_empty() {
                    return Err(format!("`{text}` lists no value"));
                }
                let left = operand(table, left.trim(), inputs)?;
                if !matches!(left, Operand::Column(_) | Operand::Formula(..)) {
                    let word = text.split(" in ").next().unwrap_or(text).trim();
                    let word = word.strip_suffix(" not").unwrap_or(word);
                    return Err(find_column(table, word)
                        .err()
                        .unwrap_or_else(|| format!("`{text}` reads no column")));
                }
                if let (true, Operand::Column(c)) = (strict, &left) {
                    let c = *c;
                    let known = values.iter().any(|v| has_value(table, c, v));
                    if !known {
                        return Err(not_a_value(table, c, &values.join(", ")));
                    }
                }
                return Ok(Atom::In(left, values, negated));
            }
        }
    }
    let (parts, cmps) = split_comparisons(text);
    if cmps.is_empty() || cmps.len() > 2 {
        return Err(format!(
            "`{text}` is not a condition: compare with <, <=, >, >=, = or !="
        ));
    }
    let parts: Vec<Operand> = parts
        .iter()
        .map(|p| operand(table, p.trim(), inputs))
        .collect::<Result<_, String>>()?;
    // A word that is no column, where a number is needed (`totl >= 90`) or
    // with no column beside it (`totl = A`), is a misspelled column.
    let reads = |o: &Operand| matches!(o, Operand::Column(_) | Operand::Formula(..));
    let ordered = cmps.iter().any(|c| !matches!(c, Cmp::Eq | Cmp::Ne));
    let no_column = !parts.iter().any(reads);
    if ordered || no_column {
        if let Some(Operand::Text(word)) = parts.iter().find(|o| matches!(o, Operand::Text(_))) {
            return Err(find_column(table, word)
                .err()
                .unwrap_or_else(|| format!("`{text}` compares no column")));
        }
    }
    if no_column {
        return Err(format!("`{text}` compares no column"));
    }
    // `country = ZZ`, where `country` never says `ZZ`.
    for pair in parts.windows(2).filter(|_| strict) {
        if let [Operand::Column(c), Operand::Text(t)] | [Operand::Text(t), Operand::Column(c)] =
            pair
        {
            if !has_value(table, *c, t) {
                return Err(not_a_value(table, *c, t));
            }
        }
    }
    Ok(Atom::Compare(parts, cmps))
}

/// `a <= x < b` as `["a", "x", "b"]` and `[Le, Lt]`, outside brackets.
fn split_comparisons(text: &str) -> (Vec<&str>, Vec<Cmp>) {
    let bytes = text.as_bytes();
    let (mut parts, mut cmps) = (Vec::new(), Vec::new());
    let (mut depth, mut quoted, mut start, mut i) = (0i32, false, 0usize, 0usize);
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        match c {
            b'`' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => depth -= 1,
            b'<' | b'>' | b'=' | b'!' if !quoted && depth == 0 => {
                let (cmp, len) = match (c, next) {
                    (b'<', Some(b'=')) => (Cmp::Le, 2),
                    (b'>', Some(b'=')) => (Cmp::Ge, 2),
                    (b'!', Some(b'=')) => (Cmp::Ne, 2),
                    (b'=', Some(b'=')) => (Cmp::Eq, 2),
                    (b'<', _) => (Cmp::Lt, 1),
                    (b'>', _) => (Cmp::Gt, 1),
                    (b'=', _) => (Cmp::Eq, 1),
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                parts.push(&text[start..i]);
                cmps.push(cmp);
                i += len;
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    (parts, cmps)
}

/// Whether text column `c` says `value` on some row (a column of numbers
/// may say anything).
fn has_value(table: &Table, c: usize, value: &str) -> bool {
    match table.labels.get(c).and_then(Option::as_ref) {
        Some(labels) => labels
            .iter()
            .any(|l| l.trim().eq_ignore_ascii_case(value.trim())),
        None => true,
    }
}

fn not_a_value(table: &Table, c: usize, value: &str) -> String {
    let labels = table.labels[c].as_deref().unwrap_or_default();
    let mut shown: Vec<&str> = labels.iter().map(String::as_str).take(12).collect();
    if labels.len() > shown.len() {
        shown.push("…");
    }
    format!(
        "{} never says {value}. Its values: {}",
        table.names[c],
        shown.join(", ")
    )
}

/// `"BR"` or `'BR'` as `BR`.
fn unquoted(text: &str) -> Option<&str> {
    ['"', '\'']
        .iter()
        .find_map(|&q| text.strip_prefix(q)?.strip_suffix(q))
}

fn operand(table: &Table, text: &str, inputs: &mut Vec<usize>) -> Result<Operand, String> {
    // A quoted value is text, unless `"…"` names a column.
    if let Some(inner) = unquoted(text.trim()) {
        let column = text
            .trim()
            .starts_with('"')
            .then(|| table.names.iter().position(|n| n == inner))
            .flatten();
        match column {
            Some(c) => {
                if !inputs.contains(&c) {
                    inputs.push(c);
                }
                return Ok(Operand::Column(c));
            }
            None => return Ok(Operand::Text(inner.to_string())),
        }
    }
    let bare = text.trim_matches('`');
    if bare.is_empty() {
        return Err("a comparison misses a value on one side (as in `delivered >`)".into());
    }
    let column = table.names.iter().position(|n| n == bare).or_else(|| {
        table
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(bare))
    });
    if let Some(c) = column {
        if !inputs.contains(&c) {
            inputs.push(c);
        }
        return Ok(Operand::Column(c));
    }
    if let Ok(v) = bare.replace('_', "").parse::<f64>() {
        return Ok(Operand::Number(v));
    }
    let names: Vec<&str> = table.names.iter().map(String::as_str).collect();
    if let Ok(e) = parse_expr(text, &names) {
        let vars = e.vars();
        if !vars.is_empty() {
            for c in vars {
                if !inputs.contains(&c) {
                    inputs.push(c);
                }
            }
            let values = e.eval(&table.columns, &[], table.n_rows());
            return Ok(Operand::Formula(values, e));
        }
        // A formula of numbers alone, such as `1/2`.
        let v = e.eval(&table.columns, &[], 1);
        if let Some(v) = v.first().filter(|v| v.is_finite()) {
            return Ok(Operand::Number(*v));
        }
    }
    Ok(Operand::Text(bare.to_string()))
}

fn value(table: &Table, c: usize, r: usize) -> Option<Value<'_>> {
    let v = table.columns[c][r];
    if !v.is_finite() {
        return None;
    }
    Some(match table.label(c, v) {
        Some(l) => Value::Text(l),
        None if table.labels.get(c).is_some_and(Option::is_some) => return None,
        None => Value::Number(v),
    })
}

fn at<'a>(table: &'a Table, o: &'a Operand, r: usize) -> Option<Value<'a>> {
    match o {
        Operand::Column(c) => value(table, *c, r),
        Operand::Number(v) => Some(Value::Number(*v)),
        Operand::Formula(v, _) => v[r].is_finite().then_some(Value::Number(v[r])),
        Operand::Text(t) => Some(Value::Text(t)),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(x) => Some(*x),
        Value::Text(t) => t.trim().parse().ok(),
    }
}

/// Whether a value of column `c` is the label `said`: the same text, or the
/// same number (`1` and `1.0`, `true` and `1`), or a formula's value within
/// the column's rounding.
fn same(table: &Table, c: usize, v: &Value, (said, number): Said) -> bool {
    if let Some(y) = number {
        let Some(x) = self::number(v) else {
            return false;
        };
        let half = table
            .decimals
            .get(c)
            .copied()
            .flatten()
            .map_or(0.0, |d| 0.5 / 10f64.powi(d as i32));
        return (x - y).abs() <= half * (1.0 + 1e-9) + 1e-9 * y.abs().max(1.0);
    }
    let truth = |s: &str| match s.to_ascii_lowercase().as_str() {
        "true" | "yes" => Some(1.0),
        "false" | "no" => Some(0.0),
        _ => None,
    };
    match v {
        Value::Text(t) => t.trim() == said || t.trim().eq_ignore_ascii_case(said),
        Value::Number(x) => said
            .parse::<f64>()
            .ok()
            .or_else(|| truth(said))
            .is_some_and(|s| (s - x).abs() <= 1e-9 * s.abs().max(1.0)),
    }
}

fn equal(a: &Value, b: &Value) -> bool {
    match (number(a), number(b)) {
        (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
        _ => match (a, b) {
            (Value::Text(x), Value::Text(y)) => x.trim().eq_ignore_ascii_case(y.trim()),
            _ => false,
        },
    }
}

fn compare(a: &Value, cmp: Cmp, b: &Value) -> Option<bool> {
    match cmp {
        Cmp::Eq => return Some(equal(a, b)),
        Cmp::Ne => return Some(!equal(a, b)),
        _ => {}
    }
    let (x, y) = (number(a)?, number(b)?);
    Some(match cmp {
        Cmp::Lt => x < y,
        Cmp::Le => x <= y,
        Cmp::Gt => x > y,
        Cmp::Ge => x >= y,
        Cmp::Eq | Cmp::Ne => unreachable!(),
    })
}

/// Whether every condition holds on row `r`; `None` when a value it reads
/// is missing.
fn holds_all(table: &Table, all: &[Atom], r: usize) -> Option<bool> {
    let mut out = true;
    for a in all {
        let holds = match a {
            Atom::In(o, set, negated) => {
                let v = at(table, o, r)?;
                let inside = set.iter().any(|s| equal(&v, &Value::Text(s)));
                inside != *negated
            }
            Atom::Compare(parts, cmps) => {
                let mut ok = true;
                for (i, &cmp) in cmps.iter().enumerate() {
                    let (a, b) = (at(table, &parts[i], r)?, at(table, &parts[i + 1], r)?);
                    ok &= compare(&a, cmp, &b)?;
                }
                ok
            }
        };
        out &= holds;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> Table {
        // due, delivered, late (no/yes), band (high/low)
        let due = vec![10.0, 12.0, 8.0, 20.0, 5.0];
        let done = vec![12.0, 12.0, 7.0, 25.0, 5.0];
        let late = vec![1.0, 0.0, 0.0, 1.0, 1.0];
        let n = 4;
        Table {
            names: ["due", "delivered", "late", "n"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![due, done, late, vec![3.0, 4.0, 5.0, 6.0, 7.0]],
            decimals: vec![None; n],
            units: Vec::new(),
            timestamps: Vec::new(),
            labels: vec![
                None,
                None,
                Some(vec!["no".to_string(), "yes".to_string()]),
                None,
            ],
        }
    }

    #[test]
    fn checks_a_comparison_of_two_columns() {
        let r = check_rule(&table(), None, "late = yes when delivered > due, else no").unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (4, 5));
        // Row 5 (from 1) is on time but marked late.
        assert_eq!(r.wrong_rows, [5]);
        assert_eq!(r.inputs, ["delivered", "due"]);
    }

    #[test]
    fn reads_python_conditional_expressions() {
        // #673
        let t = table();
        let python = "late == 'yes' if delivered > due else 'no'";
        assert!(is_rule(python));
        let r = check_rule(&t, None, python).unwrap();
        assert_eq!((r.matched_rows, r.wrong_rows), (4, vec![5]));
        assert_eq!(
            normalized("late = 'no' if n in {4, 5} else 'yes' if n >= 3 else 'no'"),
            "late = 'no' when n in {4, 5}; 'yes' when n >= 3, else 'no'"
        );
        // A spreadsheet's IF and NumPy's where (#674).
        assert_eq!(
            normalized("late = IF(delivered > due, \"yes\", IF(n = 3, 'x', \"no\"))"),
            "late = \"yes\" when delivered > due; 'x' when n = 3, else \"no\""
        );
        let r = check_rule(&t, None, "late = np.where(delivered > due, 'yes', 'no')").unwrap();
        assert_eq!(r.wrong_rows, [5]);
        // `or`, with `and` binding tighter (#675).
        let r = check_rule(
            &t,
            None,
            "late = yes when delivered > due or n = 7, else no",
        )
        .unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (5, 5));
        let r = check_rule(
            &t,
            None,
            "late = yes when n = 3 and due = 10 || n >= 6, else no",
        )
        .unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (5, 5));
        assert!(check_rule(&t, None, "late = yes when (n = 3 or n = 4), else no").is_err());
        // Spreadsheet and pandas conditions (#681).
        assert_eq!(
            normalized("late = IF(OR(n = 3, AND(n = 4, due = 12)), 'yes', 'no')"),
            "late = 'yes' when n = 3 or n = 4 and due = 12, else 'no'"
        );
        let r = check_rule(
            &t,
            None,
            "late = np.where((n >= 6) | n.isin([3]), 'yes', 'no')",
        )
        .unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (5, 5));
        // SQL (#682).
        assert_eq!(
            normalized("late = CASE WHEN n IN (3, 6) AND due <> 5 THEN 'yes' WHEN n = 7 THEN 'yes' ELSE 'no' END"),
            "late = 'yes' when n in (3, 6) and due != 5; 'yes' when n = 7, else 'no'"
        );
        assert_eq!(
            normalized("late = np.select([(n >= 6), n == 3], ['yes', 'yes'], default='no')"),
            "late = 'yes' when n >= 6; 'yes' when n == 3, else 'no'"
        );
        // A formula with no `if` is left as it is.
        assert!(!is_rule("late = 0.5 * n"));
    }

    #[test]
    fn checks_branches_sets_and_formulas() {
        let t = table();
        let r = check_rule(&t, Some("late"), "yes when n mod 2 = 1, else no").unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (3, 5));
        let r = check_rule(
            &t,
            None,
            "late = no when n in {4, 5}; otherwise yes when n >= 3",
        )
        .unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (5, 5));
        let r = check_rule(&t, None, "late = yes when 3 <= n < 4 and due = 10, else no").unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (3, 5));
    }

    #[test]
    fn checks_a_formula_per_case() {
        // `that is: 0.9 * price when member = 1, else price`, as a scan
        // writes a formula with a flag, within the column's cents.
        let t = Table {
            names: ["member", "price", "paid"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            columns: vec![
                vec![1.0, 0.0, 1.0, 0.0],
                vec![34.72, 5.44, 10.0, 8.0],
                vec![31.25, 5.44, 9.0, 7.5],
            ],
            decimals: vec![Some(0), Some(2), Some(2)],
            units: Vec::new(),
            timestamps: Vec::new(),
            labels: vec![None; 3],
        };
        let r = check_rule(&t, None, "paid = 0.9 * price when member = 1, else price").unwrap();
        assert_eq!((r.matched_rows, r.checked_rows), (3, 4));
        assert_eq!(r.wrong_rows, [4]);
        assert_eq!(r.inputs, ["member", "price"]);
    }

    #[test]
    fn says_what_is_wrong() {
        let t = table();
        assert!(check_rule(&t, None, "lat = yes when n > 3, else no")
            .unwrap_err()
            .contains("did you mean late?"));
        assert!(
            check_rule(&t, None, "late = yes when delivred >= 3, else no")
                .unwrap_err()
                .contains("did you mean delivered?")
        );
        assert!(check_rule(
            &t,
            None,
            "late = yes when n in {3, 4} and duee = 10, else no"
        )
        .unwrap_err()
        .contains("did you mean due?"));
        assert!(check_rule(&t, None, "late = yes when n, else no")
            .unwrap_err()
            .contains("not a condition"));
        // A formula per category as a scan writes it (#660).
        let r = check_rule(&t, None, "n = by late: no: 3; yes: due - 7").unwrap();
        assert_eq!(r.rule, "3 when late = no; due - 7 when late = yes");
        assert!(is_rule("n = by late: no: 3; yes: 4"));
        assert!(!is_rule("n = by + 3"));
        // Quoted values, and sets as SQL and Python write them.
        for rule in [
            "n = 3 when late = 'no', else 4",
            "n = 3 when late = \"no\", else 4",
            "n = 3 when late in ('no'), else 4",
            "n = 3 when late in [\"no\"], else 4",
        ] {
            let r = check_rule(&t, None, rule).unwrap();
            assert_eq!(r.checked_rows, 5, "{rule}");
        }
        // A value the column never says is a mistake, but not in a rule
        // saved from another file.
        let e = check_rule(&t, None, "n = 3 when late = maybe, else 4").unwrap_err();
        assert!(
            e.starts_with("late never says maybe. Its values: no, yes"),
            "{e}"
        );
        assert!(recheck_rule(&t, "n", "3 when late = maybe, else 4").is_ok());
        // Rules written wrong say what is wrong.
        for (bad, says) in [
            ("late = yes when , else no", "no condition"),
            ("late = yes when", "no condition"),
            ("late = yes when n >, else no", "misses a value"),
            ("late = yes when n in {}, else no", "lists no value"),
        ] {
            let e = check_rule(&t, None, bad).err().unwrap_or_default();
            assert!(e.contains(says), "{bad}: {e}");
        }
        let r = check_rule(&t, None, "late = yes when (n > 3),else no").unwrap();
        assert_eq!(r.rule, "yes when (n > 3), else no");
        // `≥` and `&&` as an assistant may write them.
        let r = check_rule(&t, None, "late = yes when 3 ≤ n < 4 && due = 10, else no").unwrap();
        assert_eq!(r.rule, "yes when 3 <= n < 4 and due = 10, else no");
        assert!(is_rule("late = yes when n > 3, else no"));
        assert!(!is_rule("total = qty * price"));
    }
}
