//! Choosing which operators a search may use, by name.

use regrex_core::{ScanConfig, UnaryOp};

/// The operator names a search can be restricted to: `-` also allows the
/// negation, `^` the square, `div` and `mod` the integer pass.
pub const OPERATORS: [&str; 12] = [
    "+", "-", "*", "/", "^", "sqrt", "exp", "log", "sin", "cos", "div", "mod",
];

/// Keeps in `config` only the operators named in `ops` (see [`OPERATORS`]).
/// Fails on an unknown name.
pub fn restrict_operators<S: AsRef<str>>(config: &mut ScanConfig, ops: &[S]) -> Result<(), String> {
    for op in ops {
        if !OPERATORS.contains(&op.as_ref()) {
            return Err(format!(
                "unknown operator {:?}, expected one of {}",
                op.as_ref(),
                OPERATORS.join(" ")
            ));
        }
    }
    let has = |name: &str| ops.iter().any(|o| o.as_ref() == name);
    config.search.binary_ops.retain(|op| has(op.symbol()));
    config.search.unary_ops.retain(|op| match op {
        UnaryOp::Neg => has("-"),
        UnaryOp::Square => has("^"),
        other => has(other.name()),
    });
    config.integer_ops.retain(|op| has(op.symbol()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_the_named_operators() {
        let mut config = ScanConfig::default();
        restrict_operators(&mut config, &["+", "*"]).unwrap();
        assert!(config
            .search
            .binary_ops
            .iter()
            .all(|op| ["+", "*"].contains(&op.symbol())));
        assert!(config.search.unary_ops.is_empty());
        assert!(config.integer_ops.is_empty());
        assert!(restrict_operators(&mut config, &["tan"]).is_err());
    }
}
