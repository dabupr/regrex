//! # regrex-core
//!
//! The engine behind [Regrex](https://github.com/dabupr/regrex): given input
//! columns and a target column, find readable formulas that explain the
//! target, ranked by accuracy and simplicity.
//!
//! ```
//! use regrex_core::{search, SearchConfig};
//!
//! // Total = Price * Quantity * 1.21
//! let price = vec![10.0, 5.5, 3.2, 8.0, 1.25];
//! let quantity = vec![2.0, 4.0, 1.0, 3.0, 10.0];
//! let total: Vec<f64> = price.iter().zip(&quantity).map(|(p, q)| p * q * 1.21).collect();
//!
//! let mut config = SearchConfig::default();
//! config.max_size = 5;
//! let results = search(&[price, quantity], &total, &config).unwrap();
//! let names = ["price".to_string(), "quantity".to_string()];
//! let best = &results[0];
//! assert!(best.exact);
//! assert_eq!(best.expr.display_with(&names).to_string(), "1.21 * price * quantity");
//! ```
//!
//! To find which columns of a table are computed from the others, see
//! [`scan`](crate::scan::scan).
//!
//! How it works:
//!
//! 1. [`enumerate`](crate::enumerate::enumerate) builds every distinct formula
//!    up to a size limit, skipping duplicates by canonical form and by value.
//! 2. Free constants are fitted with Levenberg–Marquardt and snapped to nice
//!    values (`0.5`, `π`, `1.21`) when that does not hurt accuracy.
//! 3. Candidates are scored by error and complexity and the Pareto front is
//!    returned.

#![warn(missing_docs)]

pub(crate) mod bands;
pub mod confidence;
pub(crate) mod constants;
pub(crate) mod decompose;
pub mod diagnose;
pub mod enumerate;
pub(crate) mod error;
pub mod expr;
pub(crate) mod fit;
pub(crate) mod linear;
pub mod offsets;
pub mod parse;
pub mod placeholders;
pub mod profile;
pub mod program;
pub(crate) mod progress;
pub mod progressive;
pub mod regime;
pub(crate) mod relations;
pub mod rounding;
pub mod rules;
pub mod scan;
pub mod search;
pub mod simplify;
pub(crate) mod solve;
pub(crate) mod stages;
pub(crate) mod steps;
pub(crate) mod stop;
pub(crate) mod sums;
pub(crate) mod surrogate;
pub mod trends;
pub mod units;

pub use error::Error;
pub use expr::{BinaryOp, Expr, UnaryOp};
pub use profile::{profile, ColumnProfile, Profile, Role};
pub use progress::{Explanation, NearMiss, Rejection, ScanEvent};
pub use progressive::{confirm, sample_rows, scan_quick, sub_table, QuickScan};
pub use relations::{same_relations, solved_for_their_columns, solved_form_text};
pub use scan::{
    check_formula, diagnose_exception, explain_column, explain_column_detailed,
    explain_column_detailed_in, explain_column_in, explain_column_with_copies, find_copies,
    fit_shape, infer_decimals, inputs_tried, inputs_tried_all, scan, scan_detailed,
    unrelated_columns, unrelated_in_wide_table, Depth, DerivedColumn, ScanConfig, ScanResult,
    Table,
};
pub use search::{
    robust_power_law, search, search_on_sample, spans_orders_of_magnitude, Candidate, SearchConfig,
};
pub use stages::{scan_in_stages, stages_to, StageUpdate};
pub use stop::Stop;
