//! Reading JSON data into rows of text cells, like a CSV file.
//!
//! Accepted shapes:
//!
//! - an array of objects, one per row: `[{"net": 10, "vat": 2.1}, ...]`;
//! - JSON lines (`.ndjson`, `.jsonl`): one object per line;
//! - an object of columns: `{"net": [10, 20], "vat": [2.1, 4.2]}`;
//! - an array of arrays whose first row holds the column names;
//! - any of these under a single key, such as `{"data": [...]}`;
//! - what pandas' `to_json` writes: an object of columns, each an object of
//!   rows by index (the default), an object of rows by index, or
//!   `{"columns": [...], "data": [[...]]}` (`orient="split"`).
//!
//! Nested objects become columns named with dots (`price.net`). Columns
//! appear in the order they are first seen.

use crate::{err, LoadError};
use serde_json::{Map, Value};

type Rows = (Vec<String>, Vec<Vec<String>>);

/// Parses JSON or JSON lines into a header and rows of text cells.
pub(crate) fn parse(text: &str) -> Result<Rows, LoadError> {
    let value = match serde_json::from_str::<Value>(text) {
        Ok(v) => v,
        Err(whole) => {
            // JSON lines: one value per non-empty line.
            let lines: Result<Vec<Value>, _> = text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(serde_json::from_str)
                .collect();
            match lines {
                Ok(values) if values.len() > 1 => Value::Array(values),
                _ => return Err(err(format!("invalid JSON: {whole}"))),
            }
        }
    };
    from_value(value)
}

fn from_value(value: Value) -> Result<Rows, LoadError> {
    match value {
        Value::Array(items) => from_array(items),
        Value::Object(mut map) => {
            // GeoJSON: a row per feature, its properties and, for a point,
            // its longitude and latitude.
            if map.get("type").and_then(Value::as_str) == Some("FeatureCollection") {
                if let Some(Value::Array(features)) = map.remove("features") {
                    return from_array(features.into_iter().map(feature_row).collect());
                }
            }
            // pandas' `to_json(orient="split")`.
            let split_names = match (map.get("columns"), map.get("data")) {
                (Some(Value::Array(names)), Some(Value::Array(_)))
                    if names.iter().all(Value::is_string) =>
                {
                    Some(names.iter().map(cell).collect::<Vec<String>>())
                }
                _ => None,
            };
            if let Some(header) = split_names {
                let Some(Value::Array(data)) = map.remove("data") else {
                    unreachable!("checked above");
                };
                let rows = data
                    .iter()
                    .map(|row| match row {
                        Value::Array(cells) => cells.iter().map(cell).collect(),
                        other => vec![cell(other)],
                    })
                    .collect();
                return Ok((header, rows));
            }
            // A wrapper such as {"data": {"net": [...], ...}}.
            if map.len() == 1 {
                if let Some(Value::Object(inner)) = map.values().next() {
                    if !inner.is_empty() && inner.values().all(|v| v.is_object() || v.is_array()) {
                        let (_, inner) = map.into_iter().next().expect("one key");
                        return from_value(inner);
                    }
                }
            }
            // pandas' `to_json()` (columns of rows by index) and
            // `orient="index"` (rows of columns): objects of plain values.
            // A web API's parts ({"meta": ..., "data": {"items": ...}}) hold
            // objects and arrays, and are looked into below.
            let plain = |v: &Value| {
                v.as_object()
                    .is_some_and(|m| m.values().all(|c| !c.is_object() && !c.is_array()))
            };
            if !map.is_empty() && map.values().all(plain) {
                return from_keyed(map);
            }
            if map.values().all(Value::is_array) && map.len() > 1 {
                return from_columns(map);
            }
            // A wrapper such as {"data": [...]}: the only array inside.
            let arrays = map.values().filter(|v| v.is_array()).count();
            if arrays == 1 {
                let inner = map.into_iter().find(|(_, v)| v.is_array()).map(|(_, v)| v);
                return from_value(inner.expect("counted above"));
            }
            // An answer of a web API, {"meta": {...}, "data": {"items":
            // [...]}}: the longest array of rows, however deep.
            let mut found = Vec::new();
            arrays_of_rows(&Value::Object(map.clone()), "", 0, &mut found);
            found.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            match found.as_slice() {
                [(path, n), rest @ ..] if rest.first().is_none_or(|(_, m)| m < n) => {
                    let mut value = Value::Object(map);
                    for key in path.split('/').filter(|k| !k.is_empty()) {
                        value = match value {
                            Value::Object(mut m) => m.remove(key).unwrap_or(Value::Null),
                            other => other,
                        };
                    }
                    from_value(value)
                }
                _ => Err(err(
                    "expected an array of rows, an object of columns or JSON lines",
                )),
            }
        }
        _ => Err(err(
            "expected an array of rows, an object of columns or JSON lines",
        )),
    }
}

/// A GeoJSON feature as a row: its properties, and `longitude` and
/// `latitude` when it is a point.
fn feature_row(feature: Value) -> Value {
    let Value::Object(mut feature) = feature else {
        return feature;
    };
    let mut row = match feature.remove("properties") {
        Some(Value::Object(p)) => p,
        _ => serde_json::Map::new(),
    };
    if let Some(Value::Object(geometry)) = feature.get("geometry") {
        let point = geometry.get("type").and_then(Value::as_str) == Some("Point");
        if let (true, Some(Value::Array(xy))) = (point, geometry.get("coordinates")) {
            if let (Some(x), Some(y)) = (xy.first(), xy.get(1)) {
                row.entry("longitude").or_insert_with(|| x.clone());
                row.entry("latitude").or_insert_with(|| y.clone());
            }
        }
    }
    Value::Object(row)
}

/// The arrays of rows (objects or arrays) inside `value`, up to four
/// levels deep: their path of keys, joined with `/`, and their length.
fn arrays_of_rows(value: &Value, path: &str, depth: usize, found: &mut Vec<(String, usize)>) {
    let Value::Object(map) = value else {
        return;
    };
    if depth > 4 {
        return;
    }
    for (key, v) in map {
        let inner = format!("{path}/{key}");
        match v {
            Value::Array(items)
                if items.len() > 1 && items.iter().all(|i| i.is_object() || i.is_array()) =>
            {
                found.push((inner, items.len()));
            }
            Value::Object(_) => arrays_of_rows(v, &inner, depth + 1, found),
            _ => {}
        }
    }
}

fn from_array(items: Vec<Value>) -> Result<Rows, LoadError> {
    if items.first().is_some_and(Value::is_array) {
        let mut rows = items.into_iter().map(|row| match row {
            Value::Array(cells) => cells.iter().map(cell).collect::<Vec<_>>(),
            other => vec![cell(&other)],
        });
        let header = rows.next().unwrap_or_default();
        return Ok((header, rows.collect()));
    }
    let mut header: Vec<String> = Vec::new();
    let mut flat_rows = Vec::with_capacity(items.len());
    for item in &items {
        let Value::Object(map) = item else {
            return Err(err("every row must be a JSON object"));
        };
        let mut flat = Vec::new();
        flatten("", map, &mut flat);
        for (name, _) in &flat {
            if !header.contains(name) {
                header.push(name.clone());
            }
        }
        flat_rows.push(flat);
    }
    let rows = flat_rows
        .into_iter()
        .map(|flat| {
            header
                .iter()
                .map(|h| {
                    flat.iter()
                        .find(|(n, _)| n == h)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    Ok((header, rows))
}

/// Whether every key reads as a row index: `0`, `1`, `17`.
fn index_keys<'a>(mut keys: impl Iterator<Item = &'a String>) -> bool {
    keys.all(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
}

/// An object of objects, as pandas writes a table: columns, each an object
/// of rows by index (`orient="columns"`, the default), or rows by index,
/// each an object of columns (`orient="index"`). Outer keys that read as
/// row numbers are rows; so are they when the inner ones don't and there
/// are more outer keys than inner ones.
fn from_keyed(map: Map<String, Value>) -> Result<Rows, LoadError> {
    let inner: Vec<&Map<String, Value>> = map.values().filter_map(Value::as_object).collect();
    let inner_keys = inner.iter().flat_map(|m| m.keys());
    let outer_rows = index_keys(map.keys())
        || (!index_keys(inner_keys)
            && map.len() > inner.iter().map(|m| m.len()).max().unwrap_or(0));
    if outer_rows {
        return from_array(map.into_iter().map(|(_, v)| v).collect());
    }
    // Columns: the rows in the order their index first appears.
    let mut index: Vec<&String> = Vec::new();
    for m in &inner {
        for k in m.keys() {
            if !index.contains(&k) {
                index.push(k);
            }
        }
    }
    let header: Vec<String> = map.keys().cloned().collect();
    let rows = index
        .iter()
        .map(|k| {
            inner
                .iter()
                .map(|m| m.get(*k).map(cell).unwrap_or_default())
                .collect()
        })
        .collect();
    Ok((header, rows))
}

fn from_columns(map: Map<String, Value>) -> Result<Rows, LoadError> {
    let header: Vec<String> = map.keys().cloned().collect();
    let columns: Vec<Vec<Value>> = map
        .into_iter()
        .map(|(_, v)| match v {
            Value::Array(items) => items,
            _ => Vec::new(),
        })
        .collect();
    let n = columns.iter().map(Vec::len).max().unwrap_or(0);
    let rows = (0..n)
        .map(|r| {
            columns
                .iter()
                .map(|c| c.get(r).map(cell).unwrap_or_default())
                .collect()
        })
        .collect();
    Ok((header, rows))
}

/// Object fields as `(name, text)`, with nested objects named `a.b`.
fn flatten(prefix: &str, map: &Map<String, Value>, out: &mut Vec<(String, String)>) {
    for (key, value) in map {
        let name = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(inner) => flatten(&name, inner, out),
            other => out.push((name, cell(other))),
        }
    }
}

/// A JSON value as the text of a cell.
fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Rows {
        parse(text).unwrap()
    }

    #[test]
    fn array_of_objects() {
        let (header, data) =
            rows(r#"[{"net": 10, "vat": 2.1}, {"net": 20.5, "vat": null, "note": "x"}]"#);
        assert_eq!(header, ["net", "vat", "note"]);
        assert_eq!(data, [vec!["10", "2.1", ""], vec!["20.5", "", "x"]]);
    }

    #[test]
    fn pandas_to_json_shapes() {
        let expected = (
            vec!["a".to_string(), "b".to_string()],
            vec![
                vec!["1".to_string(), "3".to_string()],
                vec!["2".to_string(), "4".to_string()],
            ],
        );
        let same = |text: &str| {
            let (header, data) = rows(text);
            assert_eq!((header, data), expected, "{text}");
        };
        // orient="columns", the default of DataFrame.to_json.
        same(r#"{"a": {"0": 1, "1": 2}, "b": {"0": 3, "1": 4}}"#);
        // orient="index".
        same(r#"{"0": {"a": 1, "b": 3}, "1": {"a": 2, "b": 4}}"#);
        // orient="split".
        same(r#"{"columns": ["a", "b"], "index": [0, 1], "data": [[1, 3], [2, 4]]}"#);
        // Row labels that are not numbers, in either orient.
        let (header, data) =
            rows(r#"{"x": {"r1": 1, "r2": 2, "r3": 5}, "y": {"r1": 3, "r2": 4, "r3": 6}}"#);
        assert_eq!(header, ["x", "y"]);
        assert_eq!(data.len(), 3);
        let (header, data) = rows(r#"{"data": {"a": [1, 2], "b": [3, 4]}}"#);
        assert_eq!((header, data), expected);
    }

    #[test]
    fn columns_keep_the_order_of_the_file() {
        let (header, _) = rows(r#"[{"zeta": 1, "alpha": 2}]"#);
        assert_eq!(header, ["zeta", "alpha"]);
        let (header, _) = rows(r#"{"zeta": [1], "alpha": [2]}"#);
        assert_eq!(header, ["zeta", "alpha"]);
    }

    #[test]
    fn json_lines_and_nested_objects() {
        let (header, data) = rows(
            "{\"id\": 1, \"price\": {\"net\": 10}}\n\n{\"id\": 2, \"price\": {\"net\": 12}}\n",
        );
        assert_eq!(header, ["id", "price.net"]);
        assert_eq!(data, [vec!["1", "10"], vec!["2", "12"]]);
    }

    #[test]
    fn object_of_columns_and_wrappers() {
        let (header, data) = rows(r#"{"net": [10, 20], "vat": [2.1, 4.2]}"#);
        assert_eq!(header, ["net", "vat"]);
        assert_eq!(data, [vec!["10", "2.1"], vec!["20", "4.2"]]);
        let (header, data) = rows(r#"{"data": [["net", "vat"], [10, 2.1]], "count": 1}"#);
        assert_eq!(header, ["net", "vat"]);
        assert_eq!(data, [vec!["10", "2.1"]]);
    }

    #[test]
    fn the_shapes_pandas_writes() {
        let split =
            r#"{"columns": ["net", "vat"], "index": [0, 1], "data": [[10, 2.1], [20, 4.2]]}"#;
        let (header, data) = rows(split);
        assert_eq!(header, ["net", "vat"]);
        assert_eq!(data, [vec!["10", "2.1"], vec!["20", "4.2"]]);
        let (header, data) =
            rows(r#"{"0": {"net": 10, "vat": 2.1}, "1": {"net": 20, "vat": 4.2}}"#);
        assert_eq!(header, ["net", "vat"]);
        assert_eq!(data, [vec!["10", "2.1"], vec!["20", "4.2"]]);
    }

    #[test]
    fn rows_inside_the_answer_of_a_web_api() {
        let text = r#"{"meta": {"page": 1, "total": 2},
            "data": {"items": [{"net": 10, "vat": 2.1}, {"net": 20, "vat": 4.2}]}}"#;
        let (header, data) = rows(text);
        assert_eq!(header, ["net", "vat"]);
        assert_eq!(data, [vec!["10", "2.1"], vec!["20", "4.2"]]);
        let (header, _) = rows(r#"{"result": {"rows": [{"a": 1}, {"a": 2}, {"a": 3}]}}"#);
        assert_eq!(header, ["a"]);
    }

    #[test]
    fn geojson_features_are_rows() {
        let text = r#"{"type": "FeatureCollection", "features": [
            {"type": "Feature", "properties": {"w": 2, "h": 3},
             "geometry": {"type": "Point", "coordinates": [2.1, 41.3]}},
            {"type": "Feature", "properties": {"w": 4, "h": 5}, "geometry": null}]}"#;
        let (header, data) = rows(text);
        assert_eq!(header, ["w", "h", "longitude", "latitude"]);
        assert_eq!(data[0], ["2", "3", "2.1", "41.3"]);
        assert_eq!(data[1][..2], ["4", "5"]);
    }

    #[test]
    fn helpful_errors() {
        assert!(parse("42").unwrap_err().0.contains("expected an array"));
        assert!(parse("[1, {").unwrap_err().0.contains("invalid JSON"));
        assert!(parse(r#"[{"a": 1}, 2]"#)
            .unwrap_err()
            .0
            .contains("JSON object"));
    }
}
