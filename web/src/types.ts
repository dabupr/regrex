// Shapes of the JSON exchanged with the Rust engine (see crates/regrex-wasm).

export interface ColumnInfo {
  name: string;
  decimals: number | null;
  missing: number;
  /** How the cells were read when they are not plain numbers. */
  read_as: string | null;
  /** Its header in the file when that is not its name: "net (EUR)" for net, read with its unit. */
  header?: string;
  /** Different values, counted up to 1000. */
  distinct: number;
  /** Whether every value is larger than the one before, as in an ID. */
  increasing: boolean;
}

export interface DatasetInfo {
  rows: number;
  header: string[];
  preview: string[][];
  sheets: string[];
  columns: ColumnInfo[];
  skipped: string[];
  /** Lines above the header that were left out (a title, a date, a blank line). */
  lines_above_header: number;
  total_row_left_out: boolean;
  header_rows_left_out: number;
  lines_below_data: number;
  second_header_line: boolean;
  rows_with_extra_cells: number[];
  formulas_without_values: { column: string; formula: string }[];
  /** Text columns read as categories: they decide which formula applies. */
  categories: string[];
  /** How the table is laid out and what each column is for. */
  structure: Structure;
  /** Relations between text columns, such as `key = line + "|" + track`. */
  text_relations: TextRelation[];
  /** Flags and categories set by a condition on other columns, such as `adult_male = 1 when who = man, else 0`. */
  rules: Rule[];
  /** How the rows of a second file were matched, when one was added. */
  joined: Joined | null;
}

export interface TextRelation {
  column: string;
  /** `line + "|" + track`, `one to one with name` or `set by code`. */
  formula: string;
  inputs: string[];
  matched_rows: number;
  checked_rows: number;
}

export interface Rule {
  column: string;
  /** `1 when sibsp = 0 and parch = 0, else 0`, or `child when age < 16; otherwise man when sex = male; woman when sex = female`. */
  rule: string;
  inputs: string[];
  matched_rows: number;
  checked_rows: number;
  wrong_count: number;
  /** The first rows that break it, from 1. */
  wrong_rows?: number[];
}

export interface Joined {
  file: string;
  keys: string[];
  matched: number;
  rows: number;
  repeated: number;
  /** For a match on the nearest point, the median distance between the points. */
  median_distance: number | null;
  /** Columns added with where each point falls along the other file's line and how far to its right. */
  along: string[];
}

/** A formula per value of a text column, such as a curve type. */
export interface Regime {
  column: string;
  pieces: {
    value: string;
    formula: string;
    per_run: boolean;
    rows: number;
    matched_rows: number;
    runs?: number;
    within?: number;
  }[];
}

export interface Structure {
  groups: string[];
  order: string | null;
  roles: { column: string; role: string; category: boolean; distinct: number; mean_run?: number }[];
}

export interface ExceptionDetail {
  row: number;
  actual: number;
  /** null where the formula has no value, such as 0 / 0. */
  expected: number | null;
  diagnosis: Diagnosis | null;
}

export interface Diagnosis {
  kind: string;
  description: string;
  formula: string | null;
}

export interface KnownQuantity {
  symbol: string;
  name: string;
  unit: string;
  column: string | null;
  value: number | null;
}

export interface Known {
  id: string;
  name: string;
  domain: string;
  description: string | null;
  expression: string;
  output: KnownQuantity;
  variables: KnownQuantity[];
  changed_constant: { id: string; library_value: number; value: number } | null;
  exact: boolean;
  source_title: string;
  source_url: string | null;
}

export interface LibraryQuantity {
  symbol: string;
  name: string;
  unit: string;
}

export interface LibraryFormula {
  id: string;
  name: string;
  domain: string;
  description: string | null;
  expression: string;
  output: LibraryQuantity;
  variables: LibraryQuantity[];
  tags: string[];
  source_title: string;
  source_url: string | null;
}

export interface Library {
  domains: { id: string; name: string; description: string }[];
  formulas: LibraryFormula[];
}

export interface OtherFormula {
  formula: string;
  rows: number[];
  split: { column: string; rule: string; accuracy: number } | null;
}

export interface Derived {
  /** Found on a sample of rows by a quick first look, still to be checked on all rows (set by the page). */
  provisional?: boolean;
  column: string;
  formula: string;
  inputs: string[];
  complexity: number;
  matched_rows: number;
  checked_rows: number;
  match_ratio: number;
  /** How sure the formula is. */
  confidence?: "sure" | "likely" | "doubtful";
  /** Why, such as "holds on all 1000 rows" or "2 fitted constants on 40 rows". */
  confidence_reasons?: string[];
  exception_rows: number[];
  exceptions: ExceptionDetail[];
  known: Known | null;
  other: OtherFormula | null;
  /** Further formulas, after `other`, for rows that follow neither (a third tax rate). */
  more_formulas?: OtherFormula[];
  /** The column this one is a copy of (same values, maybe shifted or scaled). */
  copy_of?: string | null;
  /** A formula per value of a text column. */
  regime?: Regime;
  /** Whether the formula links each row to the previous one. */
  between_rows?: boolean;
  /** For an approximate relation, its largest error. */
  within?: number;
  /** The same relation solved for its other columns, which get no card of their own. */
  equivalent?: { column: string; formula: string }[];
  /** For a product with a 0/1 column, the formula where that column is 1 (it is 0 elsewhere). */
  /** `formula` where `column` is 1; `otherwise` (absent: 0) where it is 0. */
  when?: { column: string; formula: string; otherwise?: string };
  /** The formula as code, for the "Copy as" menu (set by the engine for formulas found on all rows). */
  export?: Partial<Record<ExportTarget, Exported>>;
}

/** An approximate relation of a column no formula explains (`trends` of a scan report). */
export interface Trend {
  column: string;
  formula: string;
  inputs: string[];
  r2_holdout: number;
  typical_error: number;
  rows: number;
}

/** A language the formulas can be copied as. */
export type ExportTarget = "sql" | "python" | "excel";

/** One formula as code: `code` is missing when it cannot be exported, and `note` says why. */
export interface Exported {
  column: string;
  code?: string;
  note?: string;
}

/**
 * A formula the search found but did not report: it holds on too few rows,
 * or only where another column has some values. Where to look next.
 */
export interface NearMiss {
  column: string;
  formula: string;
  inputs: string[];
  complexity: number;
  matched_rows: number;
  checked_rows: number;
  match_ratio: number;
  /** `coverage`, `usual_value`, `no_split_rule` or `other_values`. */
  reason: string;
  reason_text: string;
  /** A rule on another column that picks out the rows where it holds. */
  holds_when: { column: string; rule: string; accuracy: number } | null;
  /** The regime (value of a regime column) it was searched within, if any. */
  regime: string | null;
  missed_count: number;
  /** The first rows (numbered from 1) where it does not hold. */
  missed_rows: number[];
}

/** What the search for one column is doing, sent while it runs. */
export type SearchEvent =
  | { kind: "started"; column: string; inputs: string[]; rows: number }
  | {
      kind: "best";
      column: string;
      formula: string;
      matched: number;
      checked: number;
      /** Rows of the table, when the search only checked a sample of them. */
      rows_total?: number;
    }
  | { kind: "confirming"; column: string; formula: string; sample: number; rows: number }
  | { kind: "second_formula"; column: string; rows: number }
  | { kind: "done"; column: string; found: boolean; near_misses: number };

/** The answer to an `explain` request. */
export interface Explained {
  found: Derived | null;
  near_misses: NearMiss[];
}

export interface Candidate {
  formula: string;
  complexity: number;
  mse: number;
  r2: number;
  max_abs_error: number;
  exact: boolean;
  /** Share of rows (0 to 1) within 1 %. */
  within_1pct: number;
  known: Known | null;
}

export interface FitReport {
  schema_version: number;
  target: string;
  inputs: string[];
  rows: number;
  /** `within_1pct` for positive values spanning orders of magnitude. */
  ranked_by: "r2" | "within_1pct";
  candidates: Candidate[];
}

/** One formula of a saved report, checked again on the open file. */
export interface Recheck {
  column: string;
  formula: string;
  status: "holds" | "worse" | "broken" | "missing_columns" | "not_checkable";
  reason?: string;
  match_ratio_before: number | null;
  match_ratio: number | null;
  result?: Derived;
}

/** The formulas of a saved report checked on the open file. */
export interface RecheckReport {
  report: string;
  report_file: string | null;
  rows: number;
  tolerance?: number;
  checks: Recheck[];
}

export interface ExplainOptions {
  ignore: string[];
  /** Search a sample of about this many rows first, then check on all rows. */
  sample?: number;
  /** With `sample`, only search the sample: a quick first look. */
  sample_only?: boolean;
  /** How far to look: fast, normal (default) or deep, as `regrex scan --depth`. */
  depth?: "fast" | "normal" | "deep";
  max_size?: number;
  max_params?: number;
  small_samples?: number;
  operators?: string[];
  min_match?: number;
  rel_tolerance?: number;
  max_inputs?: number;
  /** Formulas per column, the main one included (1 to 5, default 2). */
  max_formulas?: number;
  deepen_to?: number;
  library_only?: boolean;
  domain?: string;
  /** Only search these rows (numbered from 1). */
  rows?: number[];
}

/** The parts of a derived column the chart needs (see `chartItem`). */
export interface ChartItem {
  column: string;
  formula: string;
  exception_rows: number[];
  other: { formula: string; rows: number[] } | null;
  more_formulas: { formula: string; rows: number[] }[];
  rounding: string | null;
  copy_of: string | null;
  regime: { column: string; pieces: { value: string; formula: string; per_run: boolean }[] } | null;
  between_rows: boolean;
}

/** What to draw for a derived column, from the engine. */
export interface ChartMeta {
  /** `formula`: the file against the formula; `along`: the file along the order of the rows. */
  view: "formula" | "along";
  /** Whether the formula gives a value on some rows (else only `along` can be drawn). */
  has_prediction: boolean;
  /** The column the rows are ordered by (or "row"), once the `along` view was asked for. */
  along_label: string | null;
  x_label: string;
  y_label: string;
  /** One per formula, or per category of a formula per category. */
  groups: { label: string; kind: "formula" | "category" | "none"; rows: number; broken: number }[];
  /** All the points: [x0, x1, y0, y1]. */
  bounds: [number, number, number, number] | null;
  /** The part drawn. */
  window: [number, number, number, number] | null;
  /** Rows drawn in this view; rows with no value to draw. */
  rows: number;
  not_plotted: number;
  in_window: number;
  /** Points sent, and whether they stand for more rows. */
  points: number;
  thinned: boolean;
}

/** Points come 6 numbers each: x, y, row (from 1), group, broken (0 or 1), rows it stands for. */
export interface ChartData {
  meta: ChartMeta;
  points: Float64Array;
}

/** A domain of the built-in formula library. */
export interface Domain {
  id: string;
  name: string;
  description: string;
}

export type Request =
  | { kind: "load"; name: string; bytes: ArrayBuffer; sheet?: string; with?: { name: string; bytes: ArrayBuffer } }
  | { kind: "explain"; column: string; options: ExplainOptions }
  | { kind: "formula"; column: string; text: string }
  | { kind: "fit"; target: string; options: { inputs: string[] } }
  | { kind: "rows"; rows: number[] }
  | { kind: "prepare_charts" }
  | { kind: "chart"; options: { derived: ChartItem; view?: string; window?: [number, number, number, number] } }
  | { kind: "domains" }
  | { kind: "trends"; options: { ignore: string[]; derived: Derived[] } }
  | { kind: "render_export"; target: ExportTarget; exported: Exported[]; table: string }
  | { kind: "check_report"; report: string; name: string }
  | { kind: "review"; options: { ignore: string[]; derived?: Derived[] } };

export type Response =
  | { id: number; ok: true; value: unknown }
  | { id: number; ok: false; error: string }
  /** Sent while a request runs, before its answer. */
  | { id: number; event: SearchEvent };
