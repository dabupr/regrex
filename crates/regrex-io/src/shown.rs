//! Reading back a formula as Regrex writes it, with the column names as
//! they are: `line total / qty (pcs)`, `sum - stats.b`.
//!
//! The formula parser reads plain names (letters, digits, `_`). A name
//! with spaces, dots or brackets is swapped for a placeholder first, the
//! longest first, wherever it is not part of a longer word.

use regrex_core::parse::{parse_expr, ParseError};
use regrex_core::Expr;

/// Whether `name` reads as one name in a formula: letters, digits, `_`
/// and `#`, not starting with a digit.
fn plain_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '#')
}

fn placeholder(i: usize) -> String {
    format!("regrex_column_{i}_")
}

/// `text` with every name of `names` that is not a plain word swapped for
/// a placeholder, and the names to parse it with: `names`, with those
/// swapped too. A name that reads as a number is left alone.
pub fn with_placeholders(text: &str, names: &[&str]) -> (String, Vec<String>) {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '#';
    let mut odd: Vec<usize> = (0..names.len())
        .filter(|&i| !plain_name(names[i]) && names[i].trim().parse::<f64>().is_err())
        .collect();
    odd.sort_by_key(|&i| std::cmp::Reverse(names[i].len()));
    let mut shown = text.to_string();
    for &i in &odd {
        let name = names[i];
        let mut out = String::with_capacity(shown.len());
        let mut rest = shown.as_str();
        while let Some(at) = rest.find(name) {
            let before = rest[..at].chars().next_back();
            let after = rest[at + name.len()..].chars().next();
            let alone = !(before.is_some_and(word) && name.starts_with(word))
                && !(after.is_some_and(word) && name.ends_with(word));
            out.push_str(&rest[..at]);
            if alone {
                out.push_str(&placeholder(i));
            } else {
                out.push_str(name);
            }
            rest = &rest[at + name.len()..];
        }
        out.push_str(rest);
        shown = out;
    }
    let vars = (0..names.len())
        .map(|i| {
            if odd.contains(&i) {
                placeholder(i)
            } else {
                names[i].to_string()
            }
        })
        .collect();
    (shown, vars)
}

/// Parses a formula as Regrex writes it, over the columns `names`.
pub fn parse_shown(text: &str, names: &[&str]) -> Result<Expr, ParseError> {
    let (shown, vars) = with_placeholders(text, names);
    let vars: Vec<&str> = vars.iter().map(String::as_str).collect();
    parse_expr(&shown, &vars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_as_shown_read_back_with_any_column_names() {
        let names = [
            "unit price",
            "qty (pcs)",
            "stats.b",
            "qty",
            "line total",
            "2020",
        ];
        let row = [4.0, 3.0, 10.0, 7.0, 12.0, 1.0];
        let eval = |t: &str| parse_shown(t, &names).unwrap().eval_row(&row, &[]);
        assert_eq!(eval("line total / qty (pcs)"), 4.0);
        assert_eq!(eval("unit price * qty - stats.b"), 18.0);
        assert_eq!(eval("sqrt(qty (pcs) + 1) * qty"), 14.0);
        // A number stays a number, even when a column has it as its name.
        assert_eq!(eval("2020 * qty"), 14140.0);
        assert!(parse_shown("unit * qty", &names).is_err());
    }
}
