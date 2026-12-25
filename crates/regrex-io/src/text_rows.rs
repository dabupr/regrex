//! The rows of a file as text, kept in one buffer.
//!
//! A `Vec<Vec<String>>` costs about 50 bytes per cell besides the text
//! itself (a `String` and its allocation), which made a file of a few
//! million rows take twenty times its size in memory. Here every cell is
//! written one after the other in one `String`, and only where each ends
//! is kept.

use serde::ser::{Serialize, SerializeSeq, Serializer};
use std::fmt;
use std::ops::Index;

/// Rows of text cells, each row with its own number of cells.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TextRows {
    text: String,
    /// Where each cell ends, from the start of its row's text: 4 bytes a
    /// cell (a row of more than 4 GB of text is cut).
    ends: Vec<u32>,
    /// For each row, its first cell in `ends` and where its text starts.
    starts: Vec<(usize, usize)>,
}

impl TextRows {
    /// No rows.
    pub fn new() -> Self {
        Self::default()
    }

    /// No rows, with room for `rows` rows, `cells` cells and `bytes` of
    /// text, so that reading a large file does not grow (and copy) them
    /// again and again.
    pub fn with_capacity(rows: usize, cells: usize, bytes: usize) -> Self {
        TextRows {
            text: String::with_capacity(bytes),
            ends: Vec::with_capacity(cells),
            starts: Vec::with_capacity(rows),
        }
    }

    /// Adds a row at the end.
    pub fn push<S: AsRef<str>>(&mut self, cells: impl IntoIterator<Item = S>) {
        let from = self.text.len();
        self.starts.push((self.ends.len(), from));
        for cell in cells {
            let cell = cell.as_ref();
            if self.text.len() - from + cell.len() > u32::MAX as usize {
                break;
            }
            self.text.push_str(cell);
            self.ends.push((self.text.len() - from) as u32);
        }
    }

    /// Gives back the room kept for more rows.
    pub fn shrink_to_fit(&mut self) {
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
        self.starts.shrink_to_fit();
    }

    /// Number of rows.
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// Row `r` (0-based). Panics when there is no such row.
    pub fn row(&self, r: usize) -> Row<'_> {
        assert!(r < self.len(), "row {r} of {}", self.len());
        Row { rows: self, r }
    }

    /// Row `r`, when there is one.
    pub fn get(&self, r: usize) -> Option<Row<'_>> {
        (r < self.len()).then_some(Row { rows: self, r })
    }

    /// Cell `c` of row `r`, or `""` when the row is shorter.
    pub fn cell(&self, r: usize, c: usize) -> &str {
        self.row(r).get(c).unwrap_or("")
    }

    /// The rows in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_>> + DoubleEndedIterator + '_ {
        (0..self.len()).map(move |r| Row { rows: self, r })
    }

    /// The rows as owned vectors, for a copy to change.
    pub fn to_vecs(&self) -> Vec<Vec<String>> {
        self.iter().map(|r| r.to_vec()).collect()
    }

    fn cells(&self, r: usize) -> std::ops::Range<usize> {
        let from = self.starts[r].0;
        let to = self.starts.get(r + 1).map_or(self.ends.len(), |s| s.0);
        from..to
    }

    /// Cell `c` of row `r`, which has it.
    fn text_of(&self, r: usize, c: usize) -> &str {
        let (first, base) = self.starts[r];
        let from = if c == 0 {
            0
        } else {
            self.ends[first + c - 1] as usize
        };
        let to = self.ends[first + c] as usize;
        &self.text[base + from..base + to]
    }
}

impl<S: AsRef<str>> FromIterator<Vec<S>> for TextRows {
    fn from_iter<I: IntoIterator<Item = Vec<S>>>(iter: I) -> Self {
        let mut rows = TextRows::new();
        for row in iter {
            rows.push(row);
        }
        rows.shrink_to_fit();
        rows
    }
}

impl From<Vec<Vec<String>>> for TextRows {
    fn from(rows: Vec<Vec<String>>) -> Self {
        rows.into_iter().collect()
    }
}

impl<'a> IntoIterator for &'a TextRows {
    type Item = Row<'a>;
    type IntoIter = Box<dyn Iterator<Item = Row<'a>> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl fmt::Debug for TextRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl Serialize for TextRows {
    fn serialize<Z: Serializer>(&self, s: Z) -> Result<Z::Ok, Z::Error> {
        let mut seq = s.serialize_seq(Some(self.len()))?;
        for row in self.iter() {
            seq.serialize_element(&row)?;
        }
        seq.end()
    }
}

/// One row of [`TextRows`].
#[derive(Clone, Copy)]
pub struct Row<'a> {
    rows: &'a TextRows,
    r: usize,
}

impl<'a> Row<'a> {
    /// Number of cells.
    pub fn len(&self) -> usize {
        self.rows.cells(self.r).len()
    }

    /// Whether the row has no cells.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Cell `c`, when the row has it.
    pub fn get(&self, c: usize) -> Option<&'a str> {
        let cells = self.rows.cells(self.r);
        (c < cells.len()).then(|| self.rows.text_of(self.r, c))
    }

    /// The cells in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a str> + 'a {
        let (rows, r) = (self.rows, self.r);
        (0..rows.cells(r).len()).map(move |c| rows.text_of(r, c))
    }

    /// The cells as owned strings.
    pub fn to_vec(&self) -> Vec<String> {
        self.iter().map(str::to_string).collect()
    }
}

impl Index<usize> for Row<'_> {
    type Output = str;
    fn index(&self, c: usize) -> &str {
        self.get(c)
            .unwrap_or_else(|| panic!("cell {c} of a row of {}", self.len()))
    }
}

impl fmt::Debug for Row<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<S: AsRef<str>> PartialEq<[S]> for Row<'_> {
    fn eq(&self, other: &[S]) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(a, b)| a == b.as_ref())
    }
}

impl<S: AsRef<str>, const N: usize> PartialEq<[S; N]> for Row<'_> {
    fn eq(&self, other: &[S; N]) -> bool {
        *self == other[..]
    }
}

impl Serialize for Row<'_> {
    fn serialize<Z: Serializer>(&self, s: Z) -> Result<Z::Ok, Z::Error> {
        let mut seq = s.serialize_seq(Some(self.len()))?;
        for cell in self.iter() {
            seq.serialize_element(cell)?;
        }
        seq.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_different_lengths_keep_their_cells() {
        let rows: TextRows = vec![vec!["a", "bc", ""], vec![], vec!["déu", "x"]]
            .into_iter()
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.row(0), ["a", "bc", ""]);
        assert!(rows.row(1).is_empty());
        assert_eq!(rows.row(2)[0], *"déu");
        assert_eq!(rows.cell(2, 1), "x");
        assert_eq!(rows.cell(2, 5), "");
        assert!(rows.get(3).is_none());
        assert_eq!(rows.to_vecs()[0], ["a", "bc", ""]);
        assert_eq!(
            serde_json::to_string(&rows).unwrap(),
            r#"[["a","bc",""],[],["déu","x"]]"#
        );
    }
}
