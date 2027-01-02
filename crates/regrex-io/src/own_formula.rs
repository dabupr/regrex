//! Formulas written by a person or an AI agent to be checked against a
//! file, such as `vat = rate * net`.
//!
//! Names that are not columns are constants to fit, which is how
//! `rate * net` finds the VAT rate. A mistyped column name would become a
//! constant the same way and pass unnoticed, so this module resolves names
//! that differ from a column only in case, lists the names fitted as
//! constants, and warns about those that look like a misspelled column.

use regrex_core::{fit_shape, parse::parse_template, DerivedColumn, Expr, ScanConfig, Table};
use serde_json::{json, Map, Value};

/// At most this many constants are fitted in a formula given by hand.
pub const MAX_CONSTANTS: usize = 4;

/// A formula given by hand, parsed over the columns of a table.
#[derive(Debug, Clone)]
pub struct OwnFormula {
    /// The column the formula computes.
    pub target: usize,
    /// The formula, with [`Expr::Param`] for the constants to fit.
    pub shape: Expr,
    /// The names fitted as constants, in the order of their parameters.
    pub constants: Vec<String>,
    /// Notes for the caller: names read as another column's case, and
    /// constants that look like a misspelled column.
    pub warnings: Vec<String>,
}

/// `text` without the rounding or margin a scan writes after a formula
/// (`, rounded to 2 decimals`, `, truncated to cents`, `, in steps of
/// 0.05`, `, within 0.01`), and the margin when there was one.
pub(crate) fn without_scan_suffix(text: &str) -> (&str, Option<&str>) {
    let Some((formula, last)) = text.rsplit_once(',') else {
        return (text, None);
    };
    let last = last.trim();
    if let Some(m) = last.strip_prefix("within ") {
        return (formula.trim_end(), Some(m.trim()));
    }
    let rounding = ["rounded ", "truncated ", "in steps of "]
        .iter()
        .any(|w| last.starts_with(w));
    if rounding {
        (formula.trim_end(), None)
    } else {
        (text, None)
    }
}

/// Functions the parser knows, as Python, NumPy or a spreadsheet may
/// write them: `np.sqrt`, `math.floor`, `SQRT`, `np.maximum` (#676).
const FUNCTIONS: [(&str, &str); 12] = [
    ("sqrt", "sqrt"),
    ("exp", "exp"),
    ("log", "log"),
    ("ln", "ln"),
    ("sin", "sin"),
    ("cos", "cos"),
    ("abs", "abs"),
    ("fabs", "abs"),
    ("floor", "floor"),
    ("round", "round"),
    ("maximum", "max"),
    ("minimum", "min"),
];

/// `text` with `**` as `^` and functions named as the parser names them:
/// `np.sqrt`, `math.floor`, `SQRT` and `np.maximum` as `sqrt`, `floor`,
/// `sqrt` and `max` (#676).
pub fn as_regrex_writes(text: &str) -> String {
    // `np.vectorize(round)(x, 2)`, as `--export python` rounds (#683).
    let text = without_frame(&sql_alias(text))
        .replace("**", "^")
        .replace("np.vectorize(round)(", "round(");
    let text = two_argument_calls(&pandas_dates(&text));
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    'scan: while !rest.is_empty() {
        let at_word = out
            .chars()
            .last()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        if at_word {
            for prefix in ["np.", "numpy.", "math.", ""] {
                let Some(after) = rest.get(prefix.len()..) else {
                    continue;
                };
                if !rest[..prefix.len()].eq_ignore_ascii_case(prefix) {
                    continue;
                }
                let known = FUNCTIONS
                    .iter()
                    .copied()
                    .chain([("max", "max"), ("min", "min")]);
                for (name, ours) in known {
                    let Some(word) = after.get(..name.len()) else {
                        continue;
                    };
                    if word.eq_ignore_ascii_case(name)
                        && after[name.len()..].trim_start().starts_with('(')
                        && (!prefix.is_empty() || word != ours)
                    {
                        out.push_str(ours);
                        rest = &after[name.len()..];
                        continue 'scan;
                    }
                }
            }
        }
        let c = rest.chars().next().expect("not empty");
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// `text` with pandas' `df["net"]`, `df['net']` and `df.net` as the column
/// `net` (a name with spaces in backticks), as pandas code writes a column
/// (#683).
pub fn without_frame(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("df") {
        let before = rest[..i].chars().last().or_else(|| out.chars().last());
        let before_ok = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        let after = &rest[i + 2..];
        let taken = before_ok
            .then(|| {
                for q in ['"', '\''] {
                    let open = format!("[{q}");
                    if let Some(inner) = after.strip_prefix(open.as_str()) {
                        let end = inner.find(&format!("{q}]"))?;
                        return Some((inner[..end].to_string(), 2 + end + 2));
                    }
                }
                let name = after.strip_prefix('.')?;
                let len = name
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(name.len());
                // `df.loc`, `df.groupby(`: not a column.
                (len > 0 && !name[len..].starts_with('('))
                    .then(|| (name[..len].to_string(), 1 + len))
            })
            .flatten();
        match taken {
            Some((name, len)) => {
                out.push_str(&rest[..i]);
                if name.contains(' ') {
                    out.push_str(&format!("`{name}`"));
                } else {
                    out.push_str(&name);
                }
                rest = &after[len..];
            }
            None => {
                out.push_str(&rest[..i + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The date arithmetic `--export python` writes, as the columns it reads
/// (#683): `(pd.to_datetime(start) - pd.Timestamp("1970-01-01")) /
/// pd.Timedelta(minutes=1)` is `start` in minutes, as Regrex reads a date,
/// and `pd.Timestamp("1970-01-01") + pd.to_timedelta(x, unit="min")` is `x`.
fn pandas_dates(text: &str) -> String {
    let mut text = text.to_string();
    for unit in ["minutes=1", "days=1"] {
        let tail = format!(" - pd.Timestamp(\"1970-01-01\")) / pd.Timedelta({unit})");
        while let Some(i) = text.find("(pd.to_datetime(") {
            let open = i + "(pd.to_datetime(".len();
            let Some(close) = crate::rule_check::closing(&text, open) else {
                break;
            };
            if !text[close + 1..].starts_with(&tail) {
                break;
            }
            let name = text[open..close].to_string();
            text = format!("{}{name}{}", &text[..i], &text[close + 1 + tail.len()..]);
        }
    }
    for head in ["pd.Timestamp(\"1970-01-01\") + pd.to_timedelta("] {
        while let Some(i) = text.find(head) {
            let open = i + head.len();
            let Some(close) = crate::rule_check::closing(&text, open) else {
                break;
            };
            let Some(args) = crate::rule_check::top_level_args(&text[open..close]) else {
                break;
            };
            let Some(first) = args.first() else {
                break;
            };
            text = format!("{}({}){}", &text[..i], first.trim(), &text[close + 1..]);
        }
    }
    text
}

/// `POWER(a, b)`, `np.power(a, b)` and `pow(a, b)` as `(a)^(b)`, and
/// `MOD(a, b)` and `np.mod(a, b)` as `(a) mod (b)`, as SQL, a spreadsheet
/// and NumPy write them (#683).
fn two_argument_calls(text: &str) -> String {
    let mut text = text.to_string();
    'again: loop {
        let lower = text.to_ascii_lowercase();
        for (name, op) in [
            ("np.power(", "^"),
            ("numpy.power(", "^"),
            ("power(", "^"),
            ("pow(", "^"),
            ("np.mod(", "mod"),
            ("numpy.mod(", "mod"),
            ("mod(", "mod"),
        ] {
            let mut from = 0;
            while let Some(i) = lower[from..].find(name).map(|i| i + from) {
                from = i + 1;
                let at_word = lower[..i]
                    .chars()
                    .last()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
                let open = i + name.len();
                let close = crate::rule_check::closing(&text, open);
                let args = close.and_then(|c| crate::rule_check::top_level_args(&text[open..c]));
                if let (true, Some(close), Some([a, b])) = (at_word, close, args.as_deref()) {
                    let joined = if op == "^" {
                        format!("({})^({})", a.trim(), b.trim())
                    } else {
                        format!("({}) mod ({})", a.trim(), b.trim())
                    };
                    text = format!("{}{joined}{}", &text[..i], &text[close + 1..]);
                    continue 'again;
                }
            }
        }
        return text;
    }
}

/// Adds a warning to `own` for a column written with `%` that the formula
/// divides by 100: Regrex reads `10%` as 0.1 already (#688).
pub fn warn_about_percent(loaded: &crate::Loaded, own: &mut OwnFormula) {
    let names = &loaded.table.names;
    let text = own.shape.display_with(names).to_string();
    for c in own.shape.vars() {
        let name = &names[c];
        if !text.contains(&format!("{name} / 100")) {
            continue;
        }
        let Some(position) = loaded.header_position(name) else {
            continue;
        };
        let (mut filled, mut percent) = (0, 0);
        for r in 0..loaded.rows.len() {
            let cell = loaded.rows.cell(r, position).trim();
            if crate::cells::is_missing(cell) {
                continue;
            }
            filled += 1;
            percent += usize::from(cell.ends_with('%'));
        }
        if filled > 0 && percent * 2 > filled {
            own.warnings.push(format!(
                "{name} is written with % and read as a share (10% is 0.1): leave out the / 100"
            ));
        }
    }
}

/// `text` with `unit_price` as the column `unit price` (or `unit-price`),
/// as code that renames columns to snake case writes it (#687): a word
/// with `_` that is no column, but one column once spaces and dashes are
/// `_` and case is left aside. Quoted text is left as it is.
pub fn with_spaced_names(text: &str, names: &[String]) -> String {
    let key = |n: &str| n.to_lowercase().replace([' ', '-'], "_");
    let spaced: Vec<(String, &String)> = names
        .iter()
        .filter(|n| n.contains([' ', '-']))
        .map(|n| (key(n), n))
        .collect();
    if spaced.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut quote = None;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let exact = names.iter().any(|n| n.eq_ignore_ascii_case(word));
        let found: Vec<&&String> = spaced
            .iter()
            .filter(|(k, _)| word.contains('_') && !exact && *k == key(word))
            .map(|(_, n)| n)
            .collect();
        match found.as_slice() {
            [one] => out.push_str(&format!("`{one}`")),
            _ => out.push_str(word),
        }
        word.clear();
    };
    for c in text.chars() {
        match quote {
            Some(q) => {
                out.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if c.is_alphanumeric() || c == '_' => word.push(c),
            None => {
                flush(&mut word, &mut out);
                if matches!(c, '\'' | '"' | '`') {
                    quote = Some(c);
                }
                out.push(c);
            }
        }
    }
    flush(&mut word, &mut out);
    out
}

/// SQL's `expression AS "name"` as `name = expression` (#683); other text
/// as it is.
pub fn sql_alias(text: &str) -> String {
    let t = text.trim().trim_end_matches(',').trim_end();
    let upper = t.to_ascii_uppercase();
    let Some(i) = upper.rfind(" AS ") else {
        return text.to_string();
    };
    let name = t[i + 4..].trim();
    let bare = name.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
    // `vat = …` already names its column.
    let named = t.split_once('=').is_some_and(|(left, right)| {
        !right.starts_with('=')
            && !left.trim().is_empty()
            && left
                .trim()
                .chars()
                .all(|c| c.is_alphanumeric() || "_`\"".contains(c))
    });
    if named || bare.is_empty() || bare.contains(['(', ')', '=', '\'']) {
        return text.to_string();
    }
    let name = if bare.contains(' ') {
        format!("`{bare}`")
    } else {
        bare.to_string()
    };
    format!("{name} = {}", t[..i].trim())
}

/// `formula` without a `round(…)` around all of it, and the round taken
/// out.
fn without_round(formula: &str) -> (&str, Option<&str>) {
    let mut f = formula.trim();
    // `(round(x, 2))`, as a date column's export wraps it.
    while f.starts_with('(') && crate::rule_check::closing(f, 1) == Some(f.len() - 1) {
        f = f[1..f.len() - 1].trim();
    }
    let Some(inner) = f.strip_prefix("round").map(str::trim_start) else {
        return (formula, None);
    };
    let Some(inner) = inner.strip_prefix('(').and_then(|i| i.strip_suffix(')')) else {
        return (formula, None);
    };
    match crate::rule_check::top_level_args(inner).as_deref() {
        // The first argument is where `inner` starts.
        Some([e]) | Some([e, _]) => (inner[..e.len()].trim(), Some(f)),
        _ => (formula, None),
    }
}

/// Splits `column = formula` into the column and the formula. `None` for
/// the column when the text has no `=` at the top.
pub fn split_target(text: &str) -> (Option<&str>, &str) {
    match text.split_once('=') {
        // `total == price * qty`, as a programmer writes it.
        // A name in backticks or quotes, as formulas write `2024`.
        Some((left, right)) if !left.trim().is_empty() => (
            Some(unquoted(left.trim())),
            right.strip_prefix('=').unwrap_or(right).trim(),
        ),
        _ => (None, text.trim()),
    }
}

/// `name` without the backticks or double quotes around it.
fn unquoted(name: &str) -> &str {
    for q in ['`', '"'] {
        if let Some(inner) = name.strip_prefix(q).and_then(|n| n.strip_suffix(q)) {
            if !inner.is_empty() {
                return inner;
            }
        }
    }
    name
}

/// Whether `text` holds `name` as a whole word (not inside a longer name).
fn uses_name(text: &str, name: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let lower = text.to_lowercase();
    let name = name.to_lowercase();
    lower
        .match_indices(&name)
        .any(|(i, m)| !lower[..i].ends_with(is_word) && !lower[i + m.len()..].starts_with(is_word))
}

/// The column named `name`, or the only one named so ignoring case, or
/// either of these for `name` without a unit (`vat (EUR)`, as the header
/// writes it, is the column `vat`).
fn find_column(names: &[String], name: &str) -> Option<usize> {
    find_named(names, name).or_else(|| {
        let (bare, unit) = regrex_core::units::split_header(name);
        unit.and_then(|_| find_named(names, &bare))
            // `vat_regrex`, as `--export` names the column it computes (#683).
            .or_else(|| find_named(names, name.strip_suffix("_regrex")?))
    })
}

fn find_named(names: &[String], name: &str) -> Option<usize> {
    names.iter().position(|n| n == name).or_else(|| {
        let mut found = names
            .iter()
            .enumerate()
            .filter(|(_, n)| n.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        }
    })
}

/// `text` with the unit after a column name left out, as the header
/// writes it: `distance (km) = speed (km/h) * time (min) / 60` is
/// `distance = speed * time / 60`. Only a bracket that reads as a unit
/// (`(km/h)`, `[EUR]`) right after a column's name goes.
fn without_header_units(text: &str, names: &[String]) -> String {
    let mut names: Vec<&String> = names.iter().filter(|n| !n.is_empty()).collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    'scan: while i < text.len() {
        let rest = &text[i..];
        let boundary = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary {
            for name in &names {
                let Some(after) = rest.strip_prefix(name.as_str()) else {
                    continue;
                };
                let spaced = after.trim_start();
                let close = match spaced.chars().next() {
                    Some('(') => ')',
                    Some('[') => ']',
                    _ => continue,
                };
                let Some(end) = spaced[1..].find(close) else {
                    continue;
                };
                let inside = &spaced[1..1 + end];
                if inside.trim().is_empty()
                    || regrex_core::units::parse_unit(inside.trim()).is_err()
                {
                    continue;
                }
                out.push_str(name);
                i += name.len() + (after.len() - spaced.len()) + end + 2;
                continue 'scan;
            }
        }
        let c = rest.chars().next().expect("not at the end");
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Parses `text`, a formula over the columns of `names` for the column
/// `target` (a name, or `None` when the text is `column = formula`).
///
/// A `column =` before the formula is accepted when it names the target.
/// Names that match a column only ignoring case are that column. Fails
/// when the formula uses the target itself, or has more than
/// [`MAX_CONSTANTS`] constants to fit.
pub fn parse_own_formula(
    names: &[String],
    target: Option<&str>,
    text: &str,
) -> Result<OwnFormula, String> {
    // `…, truncated to 2 decimals` or `…, within 0.01`, as a scan writes a
    // formula (#660): the rounding is found again from the column.
    let (text, margin) = without_scan_suffix(text);
    let text = &without_header_units(text, names);
    let text = &with_spaced_names(&as_regrex_writes(text), names);
    let (left, formula) = split_target(text);
    // `round(net * 0.21, 2)`: the rounding is the column's (#676).
    let (formula, rounded) = without_round(formula);
    let target_name = match (target, left) {
        (Some(t), Some(l)) => {
            if find_column(names, l) == find_column(names, t) {
                t
            } else {
                // `=` inside the formula is not supported; say so plainly.
                return Err(format!(
                    "the formula is written for {l}, but the column to check is {t}"
                ));
            }
        }
        (Some(t), None) => t,
        (None, Some(l)) => l,
        (None, None) => {
            // The only column the formula doesn't use is likely the one.
            let unused: Vec<&String> = names.iter().filter(|n| !uses_name(text, n)).collect();
            let column = match unused.as_slice() {
                [one] => one.as_str(),
                _ => "column",
            };
            return Err(format!(
                "say which column the formula computes, as in \"{column} = {}\"",
                text.trim()
            ));
        }
    };
    let target = find_column(names, target_name).ok_or_else(|| {
        let hint = likely_column(target_name, names)
            .map(|c| format!(" Did you mean {c}?"))
            .unwrap_or_default();
        format!(
            "no column named {target_name:?}.{hint} Columns: {}",
            names.join(", ")
        )
    })?;

    // Names with brackets or dots (`qty (pcs)`, `stats.b`) read as one,
    // as the results write them.
    let names_as_text: Vec<&str> = names.iter().map(String::as_str).collect();
    let (formula, holders) = crate::shown::with_placeholders(formula, &names_as_text);
    let formula = formula.as_str();
    let variables: Vec<&str> = holders.iter().map(String::as_str).collect();
    let (_, first) = parse_template(formula, &variables).map_err(|e| e.to_string())?;
    // Names written in another case than their column: parsed as extra
    // variables, then mapped to the column.
    let mut warnings = Vec::new();
    if let Some(r) = rounded {
        warnings.push(format!(
            "`{r}` is left out: rows are checked within the column's rounding"
        ));
    }
    if let Some(m) = margin {
        warnings.push(format!(
            "`within {m}` is left out: rows are checked within the column's rounding (or --tolerance, a share of the value)"
        ));
    }
    let mut aliases: Vec<(String, usize)> = Vec::new();
    for name in &first {
        if let Some(c) = find_column(names, name) {
            warnings.push(format!("{name} was read as the column {}", names[c]));
            aliases.push((name.clone(), c));
        }
    }
    let mut shape;
    let constants;
    if aliases.is_empty() {
        (shape, constants) = parse_template(formula, &variables).map_err(|e| e.to_string())?;
    } else {
        let mut extended = variables.clone();
        extended.extend(aliases.iter().map(|(a, _)| a.as_str()));
        (shape, constants) = parse_template(formula, &extended).map_err(|e| e.to_string())?;
        let map: Vec<usize> = (0..names.len())
            .chain(aliases.iter().map(|&(_, c)| c))
            .collect();
        shape = remap_vars(&shape, &map);
    }
    if shape.vars().contains(&target) {
        // `total = total` matches every row and explains nothing.
        return Err(format!("the formula uses {} itself", names[target]));
    }
    if constants.len() > MAX_CONSTANTS {
        return Err(format!(
            "too many constants to fit ({}): {}; names that are not columns are fitted as constants, so check the spelling of the column names (columns: {})",
            constants.len(),
            constants.join(", "),
            names.join(", ")
        ));
    }
    for name in &constants {
        if let Some(c) = likely_column(name, names) {
            warnings.push(format!(
                "{name} is not a column of the file, so it was fitted as a constant; did you mean {c}?"
            ));
        }
    }
    Ok(OwnFormula {
        target,
        shape,
        constants,
        warnings,
    })
}

/// Replaces `Var(i)` by `Var(map[i])`.
pub(crate) fn remap_vars(e: &Expr, map: &[usize]) -> Expr {
    match e {
        Expr::Var(i) => Expr::Var(map[*i]),
        Expr::Const(_) | Expr::Param(_) => e.clone(),
        Expr::Unary(op, a) => Expr::unary(*op, remap_vars(a, map)),
        Expr::Binary(op, a, b) => Expr::binary(*op, remap_vars(a, map), remap_vars(b, map)),
    }
}

/// The column a mistyped name most likely stands for, if one is close:
/// the same letters without case, spaces, `_` and `-`, or one edit away in
/// a short name and two in a longer one, or else an abbreviation of it.
/// Names of one or two letters (`a`, `k`, `c0`) are taken as constants on
/// purpose.
pub fn likely_column<'a>(name: &str, names: &'a [String]) -> Option<&'a str> {
    let squash = |s: &str| -> Vec<char> {
        s.chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .flat_map(char::to_lowercase)
            .collect()
    };
    let wanted = squash(name);
    if wanted.len() < 3 {
        return None;
    }
    let mut best: Option<(usize, &str)> = None;
    for column in names {
        let have = squash(column);
        let d = edit_distance(&wanted, &have);
        let allowed = if wanted.len().min(have.len()) <= 4 {
            1
        } else {
            2
        };
        if d <= allowed && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, column));
        }
    }
    // Else the name is one word of a column's name (`price` for
    // `unit_price`), or one name is the other's abbreviation (`qty` for
    // `quantity`, `amt` for `amount`), when only one column fits.
    let word_of = |column: &str| {
        column
            .split(['_', '-', ' ', '.'])
            .any(|w| w.to_lowercase() == name.to_lowercase())
    };
    let only = |mut fits: std::vec::IntoIter<&'a String>| match (fits.next(), fits.next()) {
        (Some(only), None) => Some(only.as_str()),
        _ => None,
    };
    best.map(|(_, c)| c)
        .or_else(|| {
            only(
                names
                    .iter()
                    .filter(|c| word_of(c))
                    .collect::<Vec<_>>()
                    .into_iter(),
            )
        })
        .or_else(|| {
            let mut fits = names
                .iter()
                .filter(|column| abbreviates(&wanted, &squash(column)));
            match (fits.next(), fits.next()) {
                (Some(only), None) => Some(only.as_str()),
                _ => None,
            }
        })
}

/// Whether one of `a` and `b` abbreviates the other: it starts with the
/// same letter, keeps the order of the longer one's letters and is at
/// least two letters shorter.
fn abbreviates(a: &[char], b: &[char]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.len() < 3 || long.len() < short.len() + 2 || short[0] != long[0] {
        return false;
    }
    let mut rest = long.iter();
    short.iter().all(|c| rest.any(|l| l == c))
}

pub(crate) fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b.len()]
}

/// The values the constants of `shape` took in `found`, in the order of
/// the shape's parameters, by matching the two trees. `None` where the
/// formula was rewritten and the constant cannot be found again.
pub fn fitted_constants(shape: &Expr, found: &DerivedColumn) -> Vec<Option<f64>> {
    fn walk(shape: &Expr, fitted: &Expr, out: &mut Vec<Option<f64>>) {
        match (shape, fitted) {
            (Expr::Param(i), Expr::Const(c)) => out[*i] = Some(*c),
            (Expr::Unary(op, a), Expr::Unary(op2, b)) if op == op2 => walk(a, b, out),
            (Expr::Binary(op, a, b), Expr::Binary(op2, c, d)) if op == op2 => {
                walk(a, c, out);
                walk(b, d, out);
            }
            _ => {}
        }
    }
    let mut out = vec![None; shape.num_params()];
    walk(shape, &found.formula, &mut out);
    out
}

/// Checks `own` on `table`: the derived-column JSON of a scan report, even
/// when few rows match, with the fitted `constants` (name to value) and the
/// `warnings` added.
pub fn check_own_formula(
    table: &Table,
    own: &OwnFormula,
    config: &ScanConfig,
) -> Result<(DerivedColumn, Value), String> {
    let found = fit_shape(table, own.target, &own.shape, config)
        .ok_or_else(|| "could not fit the constants of this formula".to_string())?;
    let mut value = serde_json::to_value(crate::report::DerivedJson::new(table, &found))
        .map_err(|e| e.to_string())?;
    if !own.constants.is_empty() {
        let fitted = fitted_constants(&own.shape, &found);
        value["constants"] = own
            .constants
            .iter()
            .zip(fitted)
            .map(|(name, v)| (name.clone(), json!(v)))
            .collect::<Map<_, _>>()
            .into();
    }
    value["warnings"] = json!(own.warnings);
    Ok((found, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_formula_as_a_scan_writes_it_reads() {
        // #661: the rounding or margin after a formula is left out.
        let names: Vec<String> = ["net", "vat"].iter().map(|s| s.to_string()).collect();
        let own =
            parse_own_formula(&names, None, "vat = 0.21 * net, truncated to 2 decimals").unwrap();
        assert!(own.warnings.is_empty());
        let own = parse_own_formula(&names, None, "vat = 0.21 * net, within 0.01").unwrap();
        assert!(own.warnings[0].starts_with("`within 0.01` is left out"));
        assert!(parse_own_formula(&names, None, "vat = max(net, 0)").is_ok());
    }

    #[test]
    fn python_and_spreadsheet_functions_read_as_ours() {
        // #676
        assert_eq!(
            as_regrex_writes("y = np.sqrt(x**2) + math.floor(z) + SQRT(w) + np.maximum(a, b)"),
            "y = sqrt(x^2) + floor(z) + sqrt(w) + max(a, b)"
        );
        // pandas columns (#683).
        assert_eq!(
            without_frame("df['vat'] = df[\"net\"] * 0.21 + df.fee + pdf.x"),
            "vat = net * 0.21 + fee + pdf.x"
        );
        assert_eq!(
            without_frame("df['unit price'] * qty"),
            "`unit price` * qty"
        );
        assert_eq!(
            sql_alias("ROUND(0.21 * \"net\", 2) AS \"vat_regrex\","),
            "vat_regrex = ROUND(0.21 * \"net\", 2)"
        );
        assert_eq!(sql_alias("vat = net AS x"), "vat = net AS x");
        assert_eq!(
            as_regrex_writes("y = POWER(\"r\", 2) + np.mod(a + 4, 5)"),
            "y = (\"r\")^(2) + (a + 4) mod (5)"
        );
        assert_eq!(
            as_regrex_writes("df[\"end_regrex\"] = pd.Timestamp(\"1970-01-01\") + pd.to_timedelta(np.vectorize(round)(((pd.to_datetime(df[\"start\"]) - pd.Timestamp(\"1970-01-01\")) / pd.Timedelta(minutes=1)) + 90, 0), unit=\"min\")"),
            "end_regrex = (round((start) + 90, 0))"
        );
        // snake_case for spaced names (#687).
        let spaced: Vec<String> = ["unit price", "line-total", "qty"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            with_spaced_names(
                "line_total = Unit_Price * qty + 'a_b' + unit_pricex",
                &spaced
            ),
            "`line-total` = `unit price` * qty + 'a_b' + unit_pricex"
        );
        // A column whose name holds a function's stays.
        assert_eq!(as_regrex_writes("y = maxlen * 2"), "y = maxlen * 2");
        let names: Vec<String> = ["net", "vat"].iter().map(|s| s.to_string()).collect();
        let own = parse_own_formula(&names, None, "vat = ROUND(net * 0.21, 2)").unwrap();
        assert!(own.warnings[0].starts_with("`round(net * 0.21, 2)` is left out"));
    }

    #[test]
    fn units_after_names_are_left_out() {
        let names: Vec<String> = ["speed", "time", "distance", "price"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            without_header_units("distance (km) = speed (km/h) * time [min] / 60", &names),
            "distance = speed * time / 60"
        );
        // A bracket that is no unit stays.
        assert_eq!(
            without_header_units("price (1 + time)", &names),
            "price (1 + time)"
        );
    }

    fn names() -> Vec<String> {
        ["total_bill", "tip", "size"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn warns_about_a_misspelled_column() {
        let own = parse_own_formula(&names(), Some("tip"), "0.15 * totalbill").unwrap();
        assert_eq!(own.constants, ["totalbill"]);
        assert_eq!(own.warnings.len(), 1);
        assert!(own.warnings[0].contains("did you mean total_bill?"));
    }

    #[test]
    fn names_with_brackets_and_dots_are_read_as_written() {
        let names: Vec<String> = ["unit price", "qty (pcs)", "stats.b", "line total"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let own = parse_own_formula(
            &names,
            None,
            "line total = unit price * qty (pcs) + stats.b",
        )
        .unwrap();
        assert_eq!(own.target, 3);
        assert!(own.constants.is_empty(), "{:?}", own.constants);
        assert_eq!(own.shape.vars(), [0, 1, 2]);
    }

    #[test]
    fn reads_another_case_as_the_column() {
        let own = parse_own_formula(&names(), None, "Tip = 0.15 * Total_Bill").unwrap();
        assert_eq!(own.target, 1);
        assert!(own.constants.is_empty());
        assert_eq!(own.shape.vars(), [0]);
        assert!(own.warnings[0].contains("read as the column total_bill"));
    }

    #[test]
    fn short_constants_are_not_mistaken_for_columns() {
        let own = parse_own_formula(&names(), Some("tip"), "a * total_bill + b").unwrap();
        assert_eq!(own.constants, ["a", "b"]);
        assert!(own.warnings.is_empty());
        let own = parse_own_formula(&names(), Some("tip"), "rate * total_bill").unwrap();
        assert!(own.warnings.is_empty(), "{:?}", own.warnings);
    }

    #[test]
    fn rejects_the_target_itself_and_another_column_before_equals() {
        assert!(parse_own_formula(&names(), Some("tip"), "tip * 1").is_err());
        let e = parse_own_formula(&names(), Some("tip"), "size = 2 * tip").unwrap_err();
        assert!(e.contains("written for size"), "{e}");
        let e = parse_own_formula(&names(), None, "tipp = 0.15 * total_bill").unwrap_err();
        assert!(e.contains("Did you mean tip?"), "{e}");
    }

    #[test]
    fn an_abbreviation_is_taken_for_its_column() {
        let names: Vec<String> = ["price", "quantity", "amount", "total"]
            .map(String::from)
            .into();
        assert_eq!(likely_column("qty", &names), Some("quantity"));
        assert_eq!(likely_column("amt", &names), Some("amount"));
        assert_eq!(likely_column("rate", &names), None);
        // Two columns it could abbreviate: no guess.
        let names: Vec<String> = ["number_a", "number_b"].map(String::from).into();
        assert_eq!(likely_column("num", &names), None);
    }

    #[test]
    fn a_word_of_one_column_is_taken_for_it() {
        let names: Vec<String> = ["qty", "unit_price", "total"].map(String::from).into();
        assert_eq!(likely_column("price", &names), Some("unit_price"));
        // A word of two columns: no guess.
        let names: Vec<String> = ["unit_price", "list price"].map(String::from).into();
        assert_eq!(likely_column("price", &names), None);
    }

    #[test]
    fn double_equals_and_a_formula_without_its_column() {
        let names: Vec<String> = ["price", "qty", "total"].map(String::from).into();
        let f = parse_own_formula(&names, None, "total == price * qty").unwrap();
        assert_eq!(names[f.target], "total");
        let e = parse_own_formula(&names, None, "price * qty")
            .err()
            .unwrap();
        assert!(e.contains("\"total = price * qty\""), "{e}");
        // Two columns left: no guess.
        let e = parse_own_formula(&names, None, "2 * qty").err().unwrap();
        assert!(e.contains("\"column = 2 * qty\""), "{e}");
    }

    #[test]
    fn edit_distance_counts_edits() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(edit_distance(&c("kitten"), &c("sitting")), 3);
        assert_eq!(edit_distance(&c("net"), &c("nett")), 1);
    }
}
