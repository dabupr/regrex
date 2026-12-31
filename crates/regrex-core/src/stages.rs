//! A scan in stages: every column at [`Depth::Fast`] first, then at
//! [`Depth::Normal`], then (for [`Depth::Deep`]) the deeper search of the
//! columns still not explained well. Each stage keeps what the earlier ones
//! found unless it does better, so a caller can show formulas within
//! seconds and let them improve, and a scan stopped by a time limit
//! ([`crate::Stop`]) still gives the best formula found for every column.
//!
//! The scan at the last stage gives the same formulas as [`crate::scan_detailed`]
//! at that depth: the fast stage only adds a quick first answer, and costs
//! a small part of the normal one.

use crate::progress::{Explanation, ScanEvent};
use crate::scan::{
    better_of, explain_column_detailed_in, explained_well, find_copies, Depth, DerivedColumn,
    ScanConfig, ScanResult,
};
use crate::Table;
use std::sync::Mutex;

/// What [`scan_in_stages`] tells as it goes.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum StageUpdate<'a> {
    /// The search of a column at this depth ended (or was stopped).
    Column {
        /// The stage.
        depth: Depth,
        /// The column searched.
        target: usize,
        /// Its best formula so far, from this stage or an earlier one.
        found: Option<&'a DerivedColumn>,
        /// Whether this stage changed it.
        improved: bool,
    },
    /// Every column of the stage was searched, or the scan was stopped.
    Finished {
        /// The stage.
        depth: Depth,
        /// The best formulas of every column so far. Its `stopped` lists the
        /// columns whose search at this stage did not end.
        result: &'a ScanResult,
    },
}

/// The depths [`scan_in_stages`] goes through to reach `depth`.
pub fn stages_to(depth: Depth) -> &'static [Depth] {
    match depth {
        Depth::Fast => &[Depth::Fast],
        Depth::Normal => &[Depth::Fast, Depth::Normal],
        Depth::Deep => &[Depth::Fast, Depth::Normal, Depth::Deep],
    }
}

/// Scans every column in stages up to `config.depth` (see the module
/// documentation), telling `on_update` each time a column's search ends and
/// each time a stage ends. `on_event` gets the events of each search, as in
/// [`crate::scan_detailed`], except [`ScanEvent::Done`]: a column is done
/// once per stage, which `on_update` tells.
///
/// With the `parallel` feature, columns are searched in parallel and
/// `on_update` may be called from several threads, one call at a time.
pub fn scan_in_stages(
    table: &Table,
    config: &ScanConfig,
    on_event: &(dyn Fn(ScanEvent) + Sync),
    on_update: &(dyn Fn(StageUpdate) + Sync),
) -> ScanResult {
    let n = table.columns.len();
    let copies = find_copies(table, config);
    let profile = crate::profile::profile(table);
    let stop = &config.search.stop;
    let quiet = |event: ScanEvent| {
        if !matches!(event, ScanEvent::Done { .. }) {
            on_event(event);
        }
    };
    // The best explanation of each column so far, and whether its search
    // at the latest stage that reached it did not end.
    let state = Mutex::new((vec![Explanation::default(); n], vec![true; n]));
    let mut result = ScanResult::default();
    for &depth in stages_to(config.depth) {
        if stop.is_stopped() {
            break;
        }
        let stage = match depth {
            Depth::Fast => config.fast_look(),
            Depth::Normal => {
                let mut c = config.clone();
                c.depth = Depth::Normal;
                c
            }
            Depth::Deep => match config.deeper() {
                Some(c) => c,
                None => break,
            },
        };
        let columns: Vec<usize> = {
            let mut s = state.lock().unwrap();
            let columns: Vec<usize> = (0..n)
                .filter(|&t| {
                    depth != Depth::Deep
                        || (copies[t].is_none() && !explained_well(s.0[t].found.as_ref()))
                })
                .collect();
            for &t in &columns {
                s.1[t] = true;
            }
            columns
        };
        let search = |&t: &usize| {
            if stop.is_stopped() {
                return;
            }
            let e = explain_column_detailed_in(table, t, &stage, &copies, &profile, &quiet);
            let ended = !stop.is_stopped();
            let mut s = state.lock().unwrap();
            let before = s.0[t].clone();
            let after = merge(depth, before.clone(), e, ended);
            let improved = key(&before) != key(&after);
            s.0[t] = after;
            s.1[t] = !ended;
            on_update(StageUpdate::Column {
                depth,
                target: t,
                found: s.0[t].found.as_ref(),
                improved,
            });
        };
        #[cfg(feature = "parallel")]
        {
            use rayon::prelude::*;
            columns.par_iter().for_each(search);
        }
        #[cfg(not(feature = "parallel"))]
        columns.iter().for_each(search);
        let s = state.lock().unwrap();
        let mut derived: Vec<_> = s.0.iter().filter_map(|e| e.found.clone()).collect();
        crate::scan::drop_rounded_restatements(table, &mut derived);
        result = ScanResult {
            derived,
            near_misses: s.0.iter().flat_map(|e| e.near_misses.clone()).collect(),
            stopped: (0..n).filter(|&t| s.1[t]).collect(),
        };
        on_update(StageUpdate::Finished {
            depth,
            result: &result,
        });
    }
    if result.derived.is_empty() && result.stopped.is_empty() && stop.is_stopped() {
        // Stopped before the first stage started.
        result.stopped = (0..n).collect();
    }
    result
}

/// A column's explanation after a stage: `before` from the earlier
/// stages, `now` from this one (whose search may not have `ended`).
fn merge(depth: Depth, before: Explanation, now: Explanation, ended: bool) -> Explanation {
    if depth == Depth::Deep {
        return better_of(before, now);
    }
    if now.found.is_none() && before.found.is_some() {
        // A deeper search that finds nothing (stopped, or rejecting the
        // simple formula on its own grounds) does not take back an answer
        // already given.
        return before;
    }
    if !ended && before.found.is_some() {
        // A stopped search keeps the earlier formula unless it explains more.
        return better_of(before, now);
    }
    now
}

/// What tells whether a column's answer changed.
fn key(e: &Explanation) -> Option<(&str, usize, usize)> {
    e.found
        .as_ref()
        .map(|d| (d.formula_text.as_str(), d.matched, d.exceptions.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stages_end_with_the_formulas_of_a_plain_scan() {
        let n = 40;
        let a: Vec<f64> = (0..n).map(|i| 1.0 + (i * 7 % 13) as f64).collect();
        let b: Vec<f64> = (0..n).map(|i| 2.0 + (i * 5 % 11) as f64).collect();
        let c: Vec<f64> = a.iter().zip(&b).map(|(a, b)| a * b + 3.0).collect();
        let mut table = Table {
            names: vec!["a".into(), "b".into(), "c".into()],
            columns: vec![a, b, c],
            decimals: Vec::new(),
            units: Vec::new(),
            timestamps: Vec::new(),
            labels: Vec::new(),
        };
        table.infer_decimals();
        let config = ScanConfig::with_depth(Depth::Normal);
        let plain = crate::scan_detailed(&table, &config, &|_| {});
        let updates = Mutex::new(Vec::new());
        let staged = scan_in_stages(&table, &config, &|_| {}, &|u| {
            if let StageUpdate::Finished { depth, result } = u {
                updates.lock().unwrap().push((depth, result.derived.len()));
            }
        });
        let texts = |r: &ScanResult| {
            r.derived
                .iter()
                .map(|d| d.formula_text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&staged), texts(&plain));
        assert!(staged.stopped.is_empty());
        let updates = updates.into_inner().unwrap();
        assert_eq!(
            updates.iter().map(|u| u.0).collect::<Vec<_>>(),
            [Depth::Fast, Depth::Normal]
        );
        // The fast stage already finds c = a * b + 3.
        assert!(updates[0].1 >= 1, "{updates:?}");
    }
}
