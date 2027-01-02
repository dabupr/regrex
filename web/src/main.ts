import { asRead, dependencyGraph } from "./charts";
import { formulaChart } from "./formulaChart";
import { Engine } from "./engine";
import { groups, loadChoice, saveChoice, suggestions } from "./columns";
import { colorize, columnColor, columnName, setColumns } from "./colors";
import { EXAMPLES, type Example } from "./examples";
import { zipEntries } from "./zip";
import { columnarFormat, readColumnar } from "./formats";
import type {
  DatasetInfo,
  ExceptionDetail,
  Derived,
  ExplainOptions,
  Exported,
  ExportTarget,
  Known,
  NearMiss,
  OtherFormula,
  Recheck,
  RecheckReport,
  SearchEvent,
  TextRelation,
  Trend,
} from "./types";
import {
  ADVANCED,
  ADVANCED_DEFAULTS,
  DEFAULTS,
  OPERATORS,
  defaultLabel,
  describe,
  loadSettings,
  saveSettings,
  searchOptions,
  type Profile,
  type Settings,
  type Source,
} from "./settings";

// `?workers=1` runs the scan on one worker, to compare timings.
const workersParam = Number(new URLSearchParams(location.search).get("workers"));
const engine = workersParam > 0 ? new Engine(Math.min(16, Math.floor(workersParam))) : new Engine();

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const ui = {
  start: $("start"),
  drop: $<HTMLLabelElement>("drop"),
  reading: $("reading"),
  file: $<HTMLInputElement>("file"),
  example: $<HTMLButtonElement>("example"),
  error: $("error"),
  data: $("data"),
  fileName: $("file-name"),
  fileSummary: $("file-summary"),
  sheetWrap: $("sheet-wrap"),
  sheetLabel: $("sheet-label"),
  sheet: $<HTMLSelectElement>("sheet"),
  scan: $<HTMLButtonElement>("scan"),
  preview: $<HTMLTableElement>("preview"),
  progress: $("progress"),
  meter: $("meter-fill"),
  progressText: $("progress-text"),
  readingGuide: $("reading-guide"),
  progressLive: $("progress-live"),
  almost: $<HTMLDetailsElement>("almost"),
  almostCount: $("almost-count"),
  almostList: $("almost-list"),
  results: $("results"),
  graph: $<HTMLDetailsElement>("graph"),
  graphWrap: $("graph-wrap"),
  cards: $("cards"),
  independent: $("independent"),
  copies: $<HTMLDetailsElement>("copies"),
  copiesCount: $("copies-count"),
  copiesList: $("copies-list"),
  download: $<HTMLButtonElement>("download"),
  copyAll: $<HTMLDivElement>("copy-all"),
  trends: $<HTMLDetailsElement>("trends"),
  trendsCount: $<HTMLSpanElement>("trends-count"),
  trendsList: $<HTMLUListElement>("trends-list"),
  summary: $("summary"),
  suspicious: $("suspicious"),
  suspiciousTable: $<HTMLTableElement>("suspicious-table"),
  suspiciousMore: $<HTMLButtonElement>("suspicious-more"),
  export: $<HTMLButtonElement>("export"),
  settingsSummary: $("settings-summary"),
  settingsPanel: $<HTMLDetailsElement>("settings"),
  only: $<HTMLSelectElement>("only"),
  wideNote: $("wide-note"),
  operators: $("operators"),
  reset: $<HTMLButtonElement>("reset"),
  advancedFields: $("advanced-fields"),
  domain: $<HTMLSelectElement>("domain"),
  stop: $<HTMLButtonElement>("stop"),
  ownForm: $<HTMLFormElement>("own-form"),
  ownColumn: $<HTMLSelectElement>("own-column"),
  ownUnits: $<HTMLElement>("own-units"),
  ownFormula: $<HTMLInputElement>("own-formula"),
  ownError: $("own-error"),
  ownResult: $("own-result"),
  previewMore: $<HTMLButtonElement>("preview-more"),
  columnsPanel: $<HTMLDetailsElement>("columns-panel"),
  columnsSummary: $("columns-summary"),
  columnFilter: $<HTMLInputElement>("column-filter"),
  tickAll: $<HTMLButtonElement>("tick-all"),
  untickAll: $<HTMLButtonElement>("untick-all"),
  untickSuggested: $<HTMLButtonElement>("untick-suggested"),
  suggested: $("suggested"),
  columnGroups: $("column-groups"),
  how: $("how"),
  structure: $("structure"),
  otherFile: $<HTMLInputElement>("other-file"),
  addOther: $<HTMLButtonElement>("add-other"),
  moreTools: $<HTMLDetailsElement>("more-tools"),
  another: $<HTMLButtonElement>("another"),
  savedReport: $<HTMLInputElement>("saved-report"),
  checkSaved: $<HTMLButtonElement>("check-saved"),
  rechecked: $("rechecked"),
  recheckedTitle: $("rechecked-title"),
  recheckedSummary: $("rechecked-summary"),
  recheckedList: $("rechecked-list"),
  joined: $("joined"),
  removeOther: $<HTMLButtonElement>("remove-other"),
  textRelations: $<HTMLDetailsElement>("text-relations"),
  textCount: $("text-count"),
  textList: $("text-list"),
};

let settings: Settings = loadSettings();
/**
 * The visitor's own advanced settings while an example's ones are applied,
 * or null. An example's tolerance holds for that example only: it is never
 * saved, and the next file or example gets the visitor's settings back.
 */
let userAdvanced: Settings["advanced"] | null = null;


/**
 * When at most this share of the rows break a formula, they are treated as
 * mistakes. A larger group is more likely a separate kind of row that follows
 * another rule (for example another tax rate), not an error.
 */
const MISTAKE_SHARE = 0.05;

/** A suspicious row: its number, its cells as text and why it is suspicious. */
interface Suspect {
  row: number;
  cells: string[];
  /** `blamed` is false when the column only breaks because another cell is wrong. */
  reasons: { column: string; text: string; blamed: boolean }[];
}

interface State {
  name: string;
  bytes: ArrayBuffer;
  info: DatasetInfo;
  ignored: Set<string>;
  derived: Derived[];
  /** Every formula found, also the other forms of a relation folded into one card. */
  allForms?: Derived[];
  /** Formulas found but not reported, best first. */
  nearMisses: NearMiss[];
  /** Approximate relations of the columns with no formula. */
  trends?: Trend[];
  /** The options of the last scan, to search part of the rows again. */
  options?: ReturnType<typeof scanOptions>;
  suspects: Suspect[];
  /** The sheet or table being shown, when the file has several. */
  sheet?: string;
  /** A second file whose rows are matched with this one's. */
  other?: { name: string; bytes: ArrayBuffer };
}
let state: State | undefined;

/** Creates an element. Text is always set with textContent (file contents are untrusted). */
function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<Record<string, string>> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v === undefined) continue;
    if (k === "class") node.className = v;
    else node.setAttribute(k, v);
  }
  node.append(...children);
  return node;
}

function showError(message: string | null) {
  ui.error.hidden = message === null;
  ui.error.textContent = message ?? "";
  // The message sits at the top; a second file or a saved report is chosen
  // far below it, where it would go unseen.
  if (message !== null) {
    const box = ui.error.getBoundingClientRect();
    if (box.top < 0 || box.bottom > window.innerHeight) ui.error.scrollIntoView({ behavior: "smooth", block: "center" });
  }
}

/** Loads one sheet (or SQLite table) of a file into the engine. */
/** A file as the engine reads it: columnar formats are read in the page and handed over as JSON. */
async function engineFile(name: string, bytes: ArrayBuffer, sheet?: string) {
  const format = columnarFormat(name, bytes);
  if (!format) return { name, bytes, sheet, sheets: null as string[] | null };
  // Read in the page (the reader is loaded on demand), then handed over as JSON.
  const table = await readColumnar(format, bytes, sheet);
  return { name: `${name}.json`, bytes: table.json, sheet: undefined, sheets: table.sheets };
}

async function loadSheet(
  name: string,
  bytes: ArrayBuffer,
  sheet?: string,
  other?: { name: string; bytes: ArrayBuffer },
): Promise<DatasetInfo> {
  const first = await engineFile(name, bytes, sheet);
  const second = other ? await engineFile(other.name, other.bytes) : undefined;
  const info = await engine.load(first.name, first.bytes, first.sheet, second && { name: second.name, bytes: second.bytes });
  return first.sheets ? { ...info, sheets: first.sheets } : info;
}

async function openFile(name: string, bytes: ArrayBuffer, sheet?: string, other?: { name: string; bytes: ArrayBuffer }) {
  showError(null);
  abandonScan();
  // A large file takes seconds to read: say so, or the page seems to ignore it.
  const busy = setTimeout(() => {
    ui.reading.textContent = `Reading ${name} (${megabytes(bytes.byteLength)})…`;
    ui.reading.hidden = false;
    ui.drop.classList.add("busy");
  }, 300);
  try {
    let info = await loadSheet(name, bytes, sheet, other);
    // Without a choice, skip sheets or tables with fewer than the two numeric
    // columns a formula needs (a cover sheet, a list of customers with an ID).
    if (info.columns.length < 2 && sheet === undefined) {
      for (const otherSheet of info.sheets.slice(1)) {
        const next = await loadSheet(name, bytes, otherSheet, other).catch(() => null);
        if (next && next.columns.length >= 2) {
          info = next;
          sheet = otherSheet;
          break;
        }
      }
    }
    if (info.preview.length === 0) {
      const blank = bytes.byteLength <= 65_536 && new TextDecoder().decode(bytes).trim() === "";
      throw new Error(blank ? "The file is empty." : "The file has a header but no rows of data.");
    }
    if (info.columns.length === 0) {
      // A PDF, an image or a Word file has bytes that a text file never has.
      const ext = name.toLowerCase().split(".").pop() ?? "";
      const binaryFormat = ["xlsx", "xlsm", "xlsb", "xls", "ods", "gz"].includes(ext) || columnarFormat(name, bytes);
      const zero = new Uint8Array(bytes, 0, Math.min(4096, bytes.byteLength)).includes(0);
      throw new Error(
        zero && !binaryFormat
          ? "This is not a table: open a CSV, TSV, Excel, JSON, Parquet, Arrow or SQLite file."
          : "No numeric columns found in this file.",
      );
    }
    const suggested = suggestions(info);
    const ignored =
      loadChoice(name, info) ?? new Set([...suggested].filter(([, s]) => s.untick).map(([n]) => n));
    state = { name, bytes, info, ignored, derived: [], nearMisses: [], suspects: [], sheet, other };
    setColumns([...info.header.map(headerName), ...info.columns.map((c) => c.name)]);
    renderData();
  } catch (e) {
    const what = other ? `${name} with ${other.name}` : name;
    showError(typeof WebAssembly === "undefined" ? NO_WASM : `Could not read ${what}: ${(e as Error).message}`);
  } finally {
    clearTimeout(busy);
    ui.reading.hidden = true;
    ui.drop.classList.remove("busy");
  }
}

/** Stops a search still running on the file shown, without its results. */
function abandonScan() {
  if (!scanStop) return;
  scanStop("replaced");
  ui.scan.disabled = false;
  ui.download.disabled = false;
  ui.download.title = "";
  ui.progress.hidden = true;
  ui.progressLive.replaceChildren();
}

/** A file size as people read it: "18 MB", "640 kB". */
function megabytes(bytes: number): string {
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(bytes >= 1e7 ? 0 : 1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1e3))} kB`;
}

/** Shown when the browser has WebAssembly turned off. */
const NO_WASM =
  "This browser has WebAssembly turned off (as in Lockdown Mode on an iPhone or a Mac), and Regrex needs it to run. Allow it for this site, or use another browser.";

/** The page's own title, shown again on the start page. */
const START_TITLE = document.title;

/**
 * The tab's title names the file and, once a search runs, where it is, so a
 * visitor who waits in another tab sees when it ends.
 */
function setTitle(status?: string) {
  document.title = state ? `${status ? `${status} · ` : ""}${state.name} – Regrex` : START_TITLE;
}

/** What the search found, short enough for a tab: `2 formulas, 3 suspicious rows`. */
function foundTitle(): string {
  if (!state) return "";
  const found = state.derived.filter((d) => !d.copy_of).length;
  const n = state.suspects.length;
  const formulas = found === 0 ? "No formula" : found === 1 ? "1 formula" : `${found} formulas`;
  return n ? `${formulas}, ${n === 1 ? "1 suspicious row" : `${n} suspicious rows`}` : formulas;
}

function renderData() {
  if (!state) return;
  const { info, name } = state;
  setTitle();
  // Leaving the start page: Back in the browser comes back to it.
  // It also starts at the top: the example clicked may sit low on the start page.
  // Keyboard focus moves to the file name: the example or drop zone it was
  // on is gone.
  if (!ui.start.hidden) {
    history.pushState({ view: "data" }, "");
    window.scrollTo(0, 0);
    queueMicrotask(() => ui.fileName.focus({ preventScroll: true }));
  }
  hiddenByBack = [];
  ui.start.hidden = true;
  ui.how.hidden = true;
  ui.results.hidden = true;
  ui.suspicious.hidden = true;
  ui.rechecked.hidden = true;
  ui.data.hidden = false;
  ui.fileName.textContent = name;
  const texts = info.skipped.length + info.categories.length;
  const text = texts ? `, ${texts} text` : "";
  const many = (n: number, what: string) => `${n} ${n === 1 ? what : `${what}s`}`;
  const was = (n: number) => (n === 1 ? "was" : "were");
  // What Regrex left out or joined to read the table, so no one wonders where a row went.
  const notes = [
    info.lines_above_header
      ? `${many(info.lines_above_header, "line")} above the header ${was(info.lines_above_header)} left out (a title or a note)`
      : "",
    info.second_header_line ? "the header takes two lines, joined in the column names" : "",
    info.total_row_left_out ? "the last row, a total of the rows above, was left out" : "",
    info.header_rows_left_out
      ? `${many(info.header_rows_left_out, "row")} repeating the header ${was(info.header_rows_left_out)} left out`
      : "",
    info.lines_below_data ? `${many(info.lines_below_data, "note")} below the data ${was(info.lines_below_data)} left out` : "",
    info.rows_with_extra_cells.length
      ? `${many(info.rows_with_extra_cells.length, "row")} ${info.rows_with_extra_cells.length === 1 ? "has" : "have"} more cells than there are column names ` +
        `(${rowList(info.rows_with_extra_cells)}): ` +
        "a comma inside a value that is not in quotes moves the cells after it, so check those rows"
      : "",
  ].filter(Boolean);
  const unsaved = info.formulas_without_values;
  if (unsaved.length)
    notes.push(
      `${unsaved.map((f) => (f.formula.startsWith("=") ? `${f.column} (${f.formula})` : `${f.column} = ${f.formula}`)).join(", ")}: ${unsaved.length === 1 ? "a formula" : "formulas"} ` +
        "with no saved values, so Regrex cannot read them; open and save the file in Excel or LibreOffice first",
    );
  const title = notes.map((n) => `. ${n[0].toUpperCase()}${n.slice(1)}`).join("");
  // A number read out of a text column is not one more column of the file.
  const numeric = info.columns.filter((c) => !HIDDEN.test(c.name)).length;
  ui.fileSummary.textContent =
    `${info.rows.toLocaleString("en-US")} ${info.rows === 1 ? "row" : "rows"}, ` +
    `${numeric} numeric ${numeric === 1 ? "column" : "columns"}${text}${title}`;

  ui.sheetWrap.hidden = info.sheets.length < 2;
  ui.sheetLabel.textContent = columnarFormat(name, state.bytes) === "sqlite" ? "Table" : "Sheet";
  ui.sheet.replaceChildren(...info.sheets.map((s) => el("option", { value: s }, s)));
  if (state.sheet && info.sheets.includes(state.sheet)) ui.sheet.value = state.sheet;

  renderStructure();
  renderPreview(false);
  renderColumnPanel();
  renderColumnChoices();
  ui.ownResult.replaceChildren();
  showOwnError(null);
}

/** What each kind of column is for, in a few words. */
const ROLE_NAMES: Record<string, string> = {
  constant: "constant",
  flag: "yes / no",
  "group key": "groups rows",
  order: "order",
  regime: "type",
  code: "code",
  identifier: "ID",
  measurement: "measurement",
};

/** The role of each column, by name. */
function roles(): Map<string, string> {
  return new Map((state?.info.structure.roles ?? []).map((r) => [r.column, ROLE_NAMES[r.role] ?? r.role]));
}

/** How the table is laid out, and the second file when one is matched. */
function renderStructure() {
  if (!state) return;
  const { structure, joined } = state.info;
  const types = structure.roles.filter((r) => r.role === "regime").map((r) => r.column);
  const chip = (label: string, value: string, tip: string) =>
    el("li", { title: tip }, el("span", { class: "muted" }, `${label} `), el("b", {}, value));
  const items: HTMLElement[] = [];
  if (structure.groups.length)
    items.push(chip("Rows grouped by", structure.groups.join(", "), "Each group is a separate sequence, such as one track of one line."));
  if (structure.order)
    items.push(chip("In order of", columnLabel(structure.order), "Formulas between consecutive rows are looked for along this column."));
  if (types.length)
    items.push(chip("Types", types.join(", "), "A formula may change with the value of these columns, such as a product type."));
  ui.structure.replaceChildren(...items);
  ui.structure.hidden = items.length === 0;
  if (joined) ui.moreTools.open = true;
  ui.joined.textContent = !joined
    ? ""
    : joined.median_distance != null
      ? `Matched ${joined.matched} of ${joined.rows} rows to the nearest point of the other file on ` +
        `${joined.keys.join(", ")}, median distance ${fmt(joined.median_distance)}.` +
        (joined.along.length
          ? ` Where each point falls along the line and how far to its right: ${joined.along.join(", ")}.`
          : "")
      : `Matched ${joined.matched} of ${joined.rows} rows with ${joined.file} on ${joined.keys.join(", ")}.` +
        (joined.repeated ? ` ${joined.repeated} rows of ${joined.file} repeat an earlier one and were left out.` : "");
  ui.addOther.textContent = joined ? "⇄ Match with another file" : "⇄ Match with a second file";
  ui.removeOther.hidden = !joined;
}

/** With no formula found, the settings that could still find one, as a note with a button to them. */
function nothingTips(): HTMLElement[] {
  const tips = [
    settings.source === "library" ? "Where to look › Any formula, to build formulas that are not in the library" : "",
    settings.profile !== "deep" ? "How hard to search › Deep, for longer formulas" : "",
    settings.advanced.min_match > 70 ? "a lower share of Rows that must follow the formula, for a rule with many exceptions" : "",
    settings.advanced.rel_tolerance < 0.01 ? "a higher Tolerance, for measured or noisy data" : "",
  ].filter(Boolean);
  if (!tips.length) return [];
  const open = el("button", { type: "button", class: "link" }, "Open the search settings");
  open.addEventListener("click", () => {
    ui.settingsPanel.open = true;
    ui.settingsPanel.scrollIntoView({ block: "start" });
    ui.settingsPanel.querySelector("summary")?.focus();
  });
  return [el("p", { class: "note nothing-tips" }, `If you expect a formula, try in Search settings: ${tips.join("; ")}. `, open)];
}

/** Below this many rows, a search with no formula says that the file is too short. */
const FEW_ROWS = 10;

/** Columns of the preview shown before "Show all columns" on wide files. */
const PREVIEW_COLUMNS = 30;

/** The first rows of the file, with a checkbox per numeric column. */
function renderPreview(all: boolean) {
  if (!state) return;
  const { info } = state;
  const wide = info.header.length > PREVIEW_COLUMNS + 10;
  const shown = wide && !all ? info.header.slice(0, PREVIEW_COLUMNS) : info.header;
  ui.previewMore.hidden = !wide;
  ui.previewMore.textContent = all ? `Show the first ${PREVIEW_COLUMNS} columns` : `Show all ${info.header.length} columns`;
  ui.previewMore.onclick = () => renderPreview(!all);
  const numeric = new Set(info.columns.map((c) => c.name));
  const readAs = new Map(info.columns.map((c) => [c.name, c.read_as]));
  // "net (EUR)" in the file is the numeric column net.
  const byHeader = new Map(info.columns.filter((c) => c.header).map((c) => [c.header!, c.name]));
  const role = roles();
  const head = el("tr", {}, el("th", { class: "text" }, "#"));
  for (const header of shown) {
    const col = byHeader.get(header) ?? header;
    if (!numeric.has(col)) {
      const kind = info.categories.includes(col) ? `text, ${role.get(col) ?? "category"}` : "text, skipped";
      head.append(el("th", { class: "text colhead", style: `--col: ${columnColor(col)}` }, col, el("span", { class: "kind" }, kind)));
      continue;
    }
    const as = readAs.get(col);
    const r = role.get(col);
    // A count such as a quantity of 1 to 9 is a "code" to the engine: say what it sees.
    const kind = as ?? (r === "code" ? "number, few values" : r && r !== "measurement" ? `number, ${r}` : "number");
    head.append(el("th", { class: "colhead", style: `--col: ${columnColor(col)}` }, el("label", {}, columnBox(col), header), el("span", { class: "kind" }, kind)));
  }
  const rows = info.preview.map((cells, i) =>
    el(
      "tr",
      { "data-row": String(i + 1) },
      el("td", { class: "rownum" }, String(i + 1)),
      ...shown.map((header) =>
        el("td", numeric.has(byHeader.get(header) ?? header) ? {} : { class: "text" }, cells[info.header.indexOf(header)] ?? ""),
      ),
    ),
  );
  ui.preview.replaceChildren(el("thead", {}, head), el("tbody", {}, ...rows));
  for (const d of state.derived) highlight(d.exception_rows);
}

/** A checkbox that ticks or unticks one column wherever it is shown. */
function columnBox(col: string): HTMLInputElement {
  const box = el("input", { type: "checkbox", "data-column": col });
  box.checked = !state!.ignored.has(col);
  box.addEventListener("change", () => setIgnored([col], !box.checked));
  return box;
}

/** Ticks (`ignored` false) or unticks columns, everywhere, and remembers the choice for the file. */
function setIgnored(columns: string[], ignored: boolean) {
  if (!state) return;
  for (const c of columns) {
    if (ignored) state.ignored.add(c);
    else state.ignored.delete(c);
  }
  saveChoice(state.name, state.ignored);
  syncColumnBoxes();
  renderColumnChoices();
}

function syncColumnBoxes() {
  if (!state) return;
  for (const box of document.querySelectorAll<HTMLInputElement>("input[data-column]")) {
    box.checked = !state.ignored.has(box.dataset.column ?? "");
  }
  for (const box of ui.columnGroups.querySelectorAll<HTMLInputElement>("input[data-group]")) {
    const names = (box.dataset.group ?? "").split("\n");
    const ticked = names.filter((n) => !state!.ignored.has(n)).length;
    box.checked = ticked === names.length;
    box.indeterminate = ticked > 0 && ticked < names.length;
  }
  const n = state.info.columns.length;
  ui.columnsSummary.textContent = `(${n - state.ignored.size} of ${n})`;
  renderWideNote();
}

/** Ticked columns above which a full search takes minutes. */
const WIDE_SEARCH = 150;

/** On a wide file, how to make the search quicker, before it starts. */
function renderWideNote() {
  if (!state) return;
  const ticked = state.info.columns.length - state.ignored.size;
  const slow = ticked > WIDE_SEARCH && settings.profile !== "fast" && !ui.only.value;
  ui.wideNote.hidden = !slow;
  if (slow)
    ui.wideNote.textContent =
      `With ${ticked.toLocaleString()} columns, the search can take several minutes. To make it quicker, untick the ` +
      "columns that are not data under Columns to scan, or in Search settings choose Fast or explain only one column.";
}

/** The "Columns to scan" panel: filter, tick or untick all, suggestions, groups by prefix. */
function renderColumnPanel() {
  if (!state) return;
  const { info } = state;
  const names = info.columns.map((c) => c.name);
  const suggested = suggestions(info);
  ui.columnFilter.value = "";
  ui.columnsPanel.open = names.length > PREVIEW_COLUMNS + 10;
  // One line per reason, naming a few columns each.
  const byReason = new Map<string, string[]>();
  for (const [n, s] of suggested) byReason.set(s.why, [...(byReason.get(s.why) ?? []), n]);
  ui.suggested.replaceChildren(
    ...(suggested.size ? [`Suggested to leave out (${suggested.size}, marked ⚑):`] : []),
    ...[...byReason].map(([why, cols]) => {
      const shown = cols.slice(0, 4).flatMap((n, i) => [i ? ", " : "", el("code", {}, shownName(n))]);
      const more = cols.length > 4 ? ` and ${cols.length - 4} more` : "";
      return el("span", { class: "reason" }, `${cols.length} with ${why}: `, ...shown, more, ".");
    }),
  );
  ui.untickSuggested.hidden = suggested.size === 0;
  ui.untickSuggested.onclick = () => setIgnored([...suggested.keys()], true);
  ui.columnGroups.replaceChildren(
    ...groups(names).map((g) => {
      const all = el("input", { type: "checkbox", "data-group": g.columns.join("\n") });
      all.addEventListener("change", () => setIgnored(g.columns, !all.checked));
      const legend = g.prefix
        ? el("legend", {}, el("label", {}, all, ` ${g.prefix}_… `, el("span", { class: "muted" }, `(${g.columns.length})`)))
        : el("legend", {}, el("label", {}, all, " Other columns ", el("span", { class: "muted" }, `(${g.columns.length})`)));
      return el(
        "fieldset",
        { class: "column-group" },
        legend,
        ...g.columns.map((c) =>
          el("label", { "data-name": c.toLowerCase() }, columnBox(c), " ", shownName(c), suggested.has(c) ? el("span", { class: "muted" }, " ⚑") : ""),
        ),
      );
    }),
  );
  syncColumnBoxes();
}

/** Columns that match the filter box. */
function filteredColumns(): string[] {
  const q = ui.columnFilter.value.trim().toLowerCase();
  return state ? state.info.columns.map((c) => c.name).filter((n) => n.toLowerCase().includes(q)) : [];
}

function filterColumnPanel() {
  const q = ui.columnFilter.value.trim().toLowerCase();
  for (const label of ui.columnGroups.querySelectorAll<HTMLElement>("label[data-name]")) {
    label.hidden = !(label.dataset.name ?? "").includes(q);
  }
  for (const group of ui.columnGroups.querySelectorAll<HTMLElement>("fieldset")) {
    group.hidden = !group.querySelector("label[data-name]:not([hidden])");
  }
}

/** Fills the column choices of the settings and of "Test your own formula". */
function renderColumnChoices() {
  if (!state) return;
  const usable = state.info.columns.map((c) => c.name).filter((n) => !state!.ignored.has(n));
  const only = ui.only.value;
  ui.only.replaceChildren(
    el("option", { value: "" }, "every column"),
    ...usable.map((c) => el("option", { value: c }, `only ${c}`)),
  );
  ui.only.value = usable.includes(only) ? only : "";
  const own = ui.ownColumn.value;
  const all = state.info.columns.map((c) => c.name);
  ui.ownColumn.replaceChildren(...all.map((c) => el("option", { value: c }, shownName(c))));
  if (all.includes(own)) ui.ownColumn.value = own;
  // Times and dates are numbers of minutes or days in a formula: say so, or
  // "Start + Hours / 24", as in a spreadsheet, looks wrong for no reason.
  const of = (test: (how: string) => boolean) =>
    state!.info.columns.filter((c) => c.read_as && test(c.read_as)).map((c) => c.name);
  const times = of((how) => how.includes("minutes"));
  const dates = of((how) => how.startsWith("dates as days"));
  const parts = [
    times.length ? `${andList(times)} ${times.length === 1 ? "counts" : "count"} in minutes (8 hours is 480)` : "",
    dates.length ? `${andList(dates)} ${dates.length === 1 ? "counts" : "count"} in days` : "",
  ].filter(Boolean);
  ui.ownUnits.hidden = parts.length === 0;
  ui.ownUnits.textContent = parts.length ? `In formulas, ${parts.join(", and ")}.` : "";
}

function renderSettings() {
  for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="source"]')) {
    radio.checked = radio.value === settings.source;
  }
  const library = settings.source === "library";
  ui.domain.disabled = !library;
  ui.domain.value = settings.domain;
  for (const part of document.querySelectorAll<HTMLElement>(".search-only")) part.hidden = library;
  for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="profile"]')) {
    radio.checked = radio.value === settings.profile;
  }
  for (const box of ui.operators.querySelectorAll<HTMLInputElement>("input")) {
    box.checked = settings.operators.includes(box.value);
  }
  for (const select of ui.advancedFields.querySelectorAll<HTMLSelectElement>("select")) {
    select.value = String(settings.advanced[select.name as keyof Settings["advanced"]]);
  }
  const domainName = ui.domain.selectedOptions[0]?.value ? ui.domain.selectedOptions[0].textContent ?? undefined : undefined;
  ui.settingsSummary.textContent = `(${describe(settings, domainName)}${userAdvanced ? ", set by the example" : ""})`;
}

function updateSettings(change: Partial<Settings>) {
  settings = { ...settings, ...change };
  // Once the visitor sets an advanced limit, the advanced settings are theirs.
  if (change.advanced) userAdvanced = null;
  saveSettings(userAdvanced ? { ...settings, advanced: userAdvanced } : settings);
  renderSettings();
  renderWideNote();
}

function applyExampleAdvanced(advanced: Partial<Settings["advanced"]> | undefined) {
  const own = userAdvanced ?? settings.advanced;
  settings = { ...settings, advanced: advanced ? { ...own, ...advanced } : own };
  userAdvanced = advanced ? own : null;
  renderSettings();
}

function showOwnError(message: string | null) {
  ui.ownError.hidden = message === null;
  ui.ownError.textContent = message ?? "";
}

async function checkOwnFormula() {
  if (!state) return;
  const column = ui.ownColumn.value;
  // "vat = rate * net" is accepted as well as "rate * net".
  let text = ui.ownFormula.value.trim();
  if (text.startsWith(column) && text.slice(column.length).trimStart().startsWith("=")) {
    text = text.slice(column.length).trimStart().slice(1);
  }
  const names = state.info.columns.map((c) => c.name);
  const written = text;
  const found: { days?: boolean } = {};
  const kinds = new Map(state.info.columns.map((c) => [c.name, c.read_as]));
  text = fromSpreadsheet(text, names, cellColumns(), kinds, column, found);
  const readAs = text.replace(/\s+/g, "") !== written.replace(/\s+/g, "")
    ? [
        el(
          "p",
          { class: "own-note muted" },
          "Read as ",
          el("code", {}, text),
          found.days ? ". A spreadsheet counts dates and times in days, and Regrex in minutes (days for dates)." : ".",
        ),
      ]
    : [];
  showOwnError(null);
  ui.ownResult.replaceChildren(el("p", { class: "muted" }, "Checking…"));
  try {
    const d = await engine.formula(column, text);
    // "Net" written for the column net: said, so the visitor knows.
    const cased = (d.warnings ?? [])
      .filter((w) => w.includes("was read as the column"))
      .map((w) => el("p", { class: "own-note muted" }, `${w[0].toUpperCase()}${w.slice(1)}.`));
    ui.ownResult.replaceChildren(...readAs, ...cased, ...constantsNote(d.constants, names), derivedCard(d));
  } catch (e) {
    ui.ownResult.replaceChildren();
    // A rule with a condition, `IF(gross > 500, …)`: each formula is checked
    // on its own, and the rows it holds on are told.
    const condition = /\bif\s*\(|[<>]/i.test(written);
    showOwnError(
      condition
        ? "Conditions (IF, < and >) can't be checked here. Check each formula on its own, such as gross * 0.8: " +
            "Regrex tells on which rows it holds, and Find derived columns looks for the rule that splits them."
        : `${(e as Error).message}. Write it with column names, numbers, + - * / ^ and the functions ` +
            "sqrt, exp, log, abs, sin, cos and floor, such as price * quantity.",
    );
  }
}

/**
 * A formula written as in a spreadsheet, in the engine's terms: a leading =,
 * × and ÷, Python's **, 21%, "price x quantity", SQRT( and round(..., 2), whose rounding
 * Regrex finds by itself.
 */
/**
 * The numeric columns by their spreadsheet letter (A, B, …, AA), as the file
 * lays them out, for formulas copied from a sheet: `=F2-G2`.
 */
function cellColumns(): Map<string, string> {
  const out = new Map<string, string>();
  if (!state) return out;
  const { header, columns } = state.info;
  header.forEach((h, i) => {
    const c = columns.find((c) => c.name === h || c.header === h);
    if (!c) return;
    let n = i + 1, letters = "";
    while (n > 0) {
      letters = String.fromCharCode(65 + ((n - 1) % 26)) + letters;
      n = Math.floor((n - 1) / 26);
    }
    out.set(letters, c.name);
  });
  return out;
}

/** How a spreadsheet counts a column read as `read_as`, in the engine's terms. */
const SHEET_DAYS: Record<string, { cell: (name: string) => string; result: (expr: string) => string }> = {
  // A time is a fraction of a day, and a date a day counted from 1899-12-30.
  "times as minutes": { cell: (n) => `(${n} / 1440)`, result: (e) => `1440 * (${e})` },
  "dates as days since 1970-01-01": { cell: (n) => `(${n} + 25569)`, result: (e) => `(${e}) - 25569` },
  "dates and times as minutes since 1970-01-01": {
    cell: (n) => `(${n} / 1440 + 25569)`,
    result: (e) => `1440 * ((${e}) - 25569)`,
  },
};

function fromSpreadsheet(
  text: string,
  columns: string[],
  cells = new Map<string, string>(),
  readAs = new Map<string, string | null>(),
  target?: string,
  found: { days?: boolean } = {},
): string {
  const column = new Set(columns);
  let t = text.trim();
  const sheet = t.startsWith("=");
  t = t.replace(/^=/, "").trim();
  // Column names are kept as written while the rest is read: `Tax (15%)`
  // is no function call and no percentage.
  const kept: string[] = [];
  const keep = (name: string) => `\u0000${kept.push(name) - 1}\u0000`;
  for (const name of [...columns].sort((a, b) => b.length - a.length)) {
    if (!/^[A-Za-z_][\w]*$/.test(name) && t.includes(name)) t = t.split(name).join(keep(name));
  }
  // A range along a row (`B2:M2`) is its cells: `SUM(B2:M2)`.
  if (sheet && cells.size) {
    const index = (letters: string) => [...letters].reduce((n, c) => n * 26 + c.charCodeAt(0) - 64, 0);
    const letter = (n: number) => {
      let out = "";
      for (; n > 0; n = Math.floor((n - 1) / 26)) out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
      return out;
    };
    t = t.replace(/\$?\b([A-Z]{1,3})\$?(\d+):\$?([A-Z]{1,3})\$?(\d+)\b/g, (range, a: string, r1: string, b: string, r2: string) => {
      if (r1 !== r2 || index(b) < index(a) || index(b) - index(a) > 200) return range;
      const refs: string[] = [];
      for (let n = index(a); n <= index(b); n++) refs.push(`${letter(n)}${r1}`);
      return refs.join(", ");
    });
  }
  // Cells of a spreadsheet formula (`=F2-G2`) are the columns they're in.
  if (sheet && cells.size) {
    t = t.replace(/\$?\b([A-Z]{1,3})\$?\d+\b/g, (ref: string, letters: string) => {
      const name = cells.get(letters);
      if (!name || column.has(ref)) return ref;
      // A spreadsheet counts times in days: `=(C2-B2)*24` is in hours.
      const days = SHEET_DAYS[readAs.get(name) ?? ""];
      if (days) found.days = true;
      return days ? days.cell(keep(name)) : keep(name);
    });
  }
  t = t.replace(/[×·]/g, "*").replace(/÷/g, "/").replace(/[−–]/g, "-");
  // Python's power, x ** 2, is x ^ 2.
  t = t.replace(/\*\*/g, "^");
  // 21% with nothing after it is a percentage; 7 % 3 stays a remainder.
  t = t.replace(/(\d+(?:\.\d+)?)\s*%(?=\s*(?:$|[),+\-*/^]))/g, (_, n: string) => String(Number(n) / 100));
  for (const x of ["x", "X"]) {
    if (!column.has(x)) t = t.replace(new RegExp(`(?<=[\\w.)])\\s+${x}\\s+(?=[\\w.(])`, "g"), " * ");
  }
  t = t.replace(/\b([A-Za-z][A-Za-z0-9]*)(?=\s*\()/g, (name) => (column.has(name) ? name : name.toLowerCase()));
  t = spreadsheetLists(t);
  // Spreadsheet names of functions Regrex writes otherwise.
  t = t
    .replace(/\blog10\s*\(/g, "(1 / log(10)) * log(")
    .replace(/\bln\s*\(/g, "log(")
    .replace(/\bpi\s*\(\s*\)/g, String(Math.PI));
  const round = /^round\s*\((.*),\s*-?\d+\s*\)$/.exec(t);
  if (round) t = round[1].trim();
  const days = found.days && target !== undefined ? SHEET_DAYS[readAs.get(target) ?? ""] : undefined;
  if (days) t = days.result(t);
  return t.replace(/\u0000(\d+)\u0000/g, (_, i: string) => kept[Number(i)]);
}

/**
 * `sum(a, b, c)`, `average(a, b)` and `product(a, b)`, as spreadsheets write
 * them, as `(a + b + c)`, `((a + b) / 2)` and `(a * b)`.
 */
function spreadsheetLists(text: string): string {
  const call = /\b(sum|average|product)\s*\(/;
  let t = text;
  for (let guard = 0; guard < 20; guard++) {
    const m = call.exec(t);
    if (!m) break;
    const open = m.index + m[0].length;
    const args: string[] = [];
    let depth = 0, start = open, end = -1;
    for (let i = open; i < t.length; i++) {
      const c = t[i];
      if (c === "(") depth++;
      else if (c === ")" && depth > 0) depth--;
      else if (c === ")") {
        end = i;
        break;
      } else if ((c === "," || c === ";") && depth === 0) {
        args.push(t.slice(start, i).trim());
        start = i + 1;
      }
    }
    if (end < 0) break;
    args.push(t.slice(start, end).trim());
    const joined =
      m[1] === "product"
        ? `(${args.join(" * ")})`
        : m[1] === "sum"
          ? `(${args.join(" + ")})`
          : `((${args.join(" + ")}) / ${args.length})`;
    t = t.slice(0, m.index) + joined + t.slice(end + 1);
  }
  return t;
}

/**
 * Says which names of a formula written by the user were fitted as
 * constants, so that a mistyped column name (`distnce * 2`) does not pass
 * silently for one, and names the column it most likely meant.
 */
function constantsNote(constants: string[], columns: string[]): HTMLElement[] {
  if (constants.length === 0) return [];
  // A text column of the file (a name, a code) has no numbers to compute with.
  const header = new Set(state?.info.header ?? []);
  const texts = constants.filter((name) => header.has(name) && !columns.includes(name));
  const notes: HTMLElement[] = [];
  if (texts.length) {
    const hidden = texts.flatMap((t) => columns.filter((c) => HIDDEN.test(c) && c.startsWith(`${t}#`)));
    notes.push(
      el(
        "p",
        { class: "own-note warn" },
        `${texts.join(", ")} ${texts.length === 1 ? "is a text column" : "are text columns"}, ` +
          `so Regrex fitted ${texts.length === 1 ? "it" : "them"} as a constant` +
          (hidden.length ? `. To use the number in it, write ${hidden.join(", ")}.` : "."),
      ),
    );
    constants = constants.filter((name) => !texts.includes(name));
    if (constants.length === 0) return notes;
  }
  const parts = constants.map((name) => {
    const meant = likelyColumn(name, columns);
    return meant ? `${name} (did you mean ${meant}?)` : name;
  });
  const list = parts.join(", ");
  const text =
    constants.length === 1
      ? `${list} is not a column of the file, so Regrex fitted it as a constant.`
      : `${list} are not columns of the file, so Regrex fitted them as constants.`;
  const mistyped = constants.some((name) => likelyColumn(name, columns));
  return [...notes, el("p", { class: mistyped ? "own-note warn" : "own-note muted" }, text)];
}

/** The column a mistyped name most likely stands for, if one is close. */
function likelyColumn(name: string, columns: string[]): string | undefined {
  const lower = name.toLowerCase();
  let best: string | undefined;
  let bestDistance = Infinity;
  for (const c of columns) {
    const d = editDistance(lower, c.toLowerCase());
    // One edit in a short name, two in a longer one.
    if (d < bestDistance && d <= (Math.min(lower.length, c.length) <= 4 ? 1 : 2)) {
      best = c;
      bestDistance = d;
    }
  }
  return best;
}

function editDistance(a: string, b: string): number {
  let previous = Array.from({ length: b.length + 1 }, (_, j) => j);
  for (let i = 1; i <= a.length; i++) {
    const current = [i];
    for (let j = 1; j <= b.length; j++) {
      current[j] = Math.min(previous[j] + 1, current[j - 1] + 1, previous[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    previous = current;
  }
  return previous[b.length];
}

/** The options of a scan with the current settings. */
function scanOptions(ignore: string[]) {
  return { ignore, ...searchOptions(settings, state?.info.rows ?? 0) };
}

/** One line on what the search for a column is doing, from its events. */
function describeEvent(e: SearchEvent): (Node | string)[] {
  const percent = (matched: number, checked: number) => `${Math.floor((100 * matched) / Math.max(1, checked))}%`;
  switch (e.kind) {
    case "started":
      return [`searching ${e.rows.toLocaleString()} rows with ${e.inputs.join(", ") || "no inputs"}`];
    case "best": {
      const sample =
        e.rows_total && e.checked < e.rows_total
          ? [" ", el("span", { class: "provisional" }, `provisional, ${e.checked.toLocaleString()} of ${e.rows_total.toLocaleString()} rows checked`)]
          : [];
      return [
        "best so far ",
        el("code", {}, ...painted(e.formula)),
        ` (${percent(e.matched, e.checked)} of rows)`,
        ...sample,
      ];
    }
    case "confirming":
      return [
        "found ",
        el("code", {}, ...painted(e.formula)),
        ` on ${e.sample.toLocaleString()} sample rows, checking all ${e.rows.toLocaleString()} rows`,
      ];
    case "second_formula":
      return [`looking for a second formula on the ${e.rows.toLocaleString()} rows that break it`];
    case "done":
      return [e.found ? "found" : e.near_misses ? "no formula, kept what came close" : "no formula"];
  }
}

async function scanAll() {
  if (!state) return;
  const usable = state.info.columns.map((c) => c.name).filter((n) => !state!.ignored.has(n));
  const columns = usable.includes(ui.only.value) ? [ui.only.value] : usable;
  const ignore = [...state.ignored];
  const options = scanOptions(ignore);
  state.options = options;
  state.nearMisses = [];
  const hadFocus = document.activeElement === ui.scan;
  ui.scan.disabled = true;
  // The report is written from the finished search: until then it would be empty.
  ui.download.disabled = true;
  ui.download.title = "Available when the search ends";
  // The live list is redrawn at every step, too often to be read out: a
  // screen reader hears that the search started, then the summary.
  $("progress-status").textContent = "Searching for formulas…";
  setTitle("Searching…");
  ui.progress.hidden = false;
  ui.results.hidden = true;
  ui.suspicious.hidden = true;
  // The button is at the top and the progress under the table: bring the
  // progress, and the results that follow it, into view.
  ui.progress.scrollIntoView({ behavior: "smooth", block: "start" });
  // The disabled button would drop the keyboard focus on the page: it goes
  // to Stop, the one thing to press while searching.
  if (hadFocus) ui.stop.focus({ preventScroll: true });
  state.derived = [];
  state.allForms = undefined;
  state.suspects = [];
  const { name, bytes } = state;
  const sheet = state.info.sheets.length > 1 ? ui.sheet.value : undefined;
  // Stopping (by hand or at the time limit) replaces the engine's worker.
  let stopped: "user" | "time" | undefined;
  // Another file opened during the search: its results must not show.
  let replaced = false;
  const stop = (why: "user" | "time") => {
    if (stopped) return;
    stopped = why;
    engine.restart();
  };
  scanStop = (why = "user") => {
    replaced ||= why === "replaced";
    stop("user");
  };
  const limit = settings.advanced.time_limit;
  const timer = limit > 0 ? setTimeout(() => stop("time"), limit * 1000) : undefined;
  // Columns are handed out from a queue to one task per worker, so a slow
  // column does not hold up the others. On a large file there are two
  // passes: a quick look at every column on a sample, whose formulas are
  // shown at once as provisional, then each of them checked on all rows.
  const sample = (options as ExplainOptions).sample ?? 0;
  // Without a sample, a normal or deep search starts with a fast look at
  // every column: its formulas hold on all rows and are shown at once,
  // then replaced by what the full search finds.
  const depth = (options as ExplainOptions).depth;
  const fastFirst = !sample && !("library_only" in options) && (depth === "normal" || depth === "deep");
  const found = new Map<string, Derived>();
  const provisional = new Map<string, Derived>();
  const near = new Map<string, NearMiss[]>();
  const done = new Set<string>();
  const dropped = new Set<string>();
  const running = new Set<string>();
  // What each running column's search is doing, from its events, redrawn
  // at most once per frame.
  const doing = new Map<string, SearchEvent>();
  let drawing = false;
  const drawLive = () => {
    if (drawing) return;
    drawing = true;
    requestAnimationFrame(() => {
      drawing = false;
      // Every column, in order: found, nothing, being searched (with what
      // the search is doing) or still to do.
      ui.progressLive.replaceChildren(
        ...columns.map((c) => {
          const state = (cls: string, mark: string, ...what: (Node | string)[]) =>
            el("li", { class: cls }, el("span", { class: "state", "aria-hidden": "true" }, mark), columnName(c), el("span", { class: "what" }, ...what));
          const formula = (d: Derived) => (d.regime ? ["depends on ", columnName(d.regime.column, "span")] : [el("code", {}, ...painted(d.formula))]);
          if (running.has(c)) {
            const e = doing.get(c);
            const waiting = provisional.has(c) ? "checking on all rows" : found.has(c) ? "looking for a better formula" : "waiting for a worker";
            const li = state("running", "", ...(e ? describeEvent(e) : [waiting]));
            return li;
          }
          const d = found.get(c);
          if (d) return state("found", "✓", ...formula(d));
          if (dropped.has(c)) return state("none", "–", "found on the sample, not on all rows");
          const p = provisional.get(c);
          if (p) return state("provisional", "≈", ...formula(p), el("span", { class: "muted" }, ` · on ${sample.toLocaleString()} rows, to be checked`));
          if (done.has(c)) return state("none", "–", "no formula");
          return el("li", { class: "todo" }, el("span", { class: "state", "aria-hidden": "true" }), columnName(c));
        }),
      );
    });
  };
  ui.progressLive.replaceChildren();
  const started = performance.now();
  // Two queues share the workers: quick looks on the sample first, and each
  // formula a look found is checked on all rows as soon as a worker is
  // free, without waiting for the other looks. A check runs on the worker
  // that found the formula when that one is free (it skips searching the
  // sample again), else on any other.
  const looks: string[] = sample || fastFirst ? [...columns] : [];
  const checks: string[] = sample || fastFirst ? [] : [...columns];
  let looked = 0;
  let checked = 0;
  let checksStarted: number | undefined;
  const progress = () => {
    const names = [...running].slice(0, 3).join(", ") + (running.size > 3 ? "…" : "");
    const rows = state!.info.rows.toLocaleString();
    const total = sample ? columns.length + provisional.size : fastFirst ? 2 * columns.length : columns.length;
    // A quick look is many times faster than a full check, so each pass is
    // timed on its own: while looking, only the look's end can be told.
    const now = performance.now();
    const looking = (sample || fastFirst) && looked < columns.length;
    const left = looking
      ? timeLeft(now - started, looked, columns.length).replace(/ left$/, " left for the fast look")
      : checksStarted === undefined
        ? ""
        : timeLeft(now - checksStarted, checked, sample ? provisional.size : columns.length);
    const what = sample
      ? `Quick look on ${sample.toLocaleString()} of ${rows} rows: ${looked} of ${columns.length} columns` +
        (provisional.size ? ` · checked on all rows: ${checked} of ${provisional.size} formulas` : "")
      : fastFirst
        ? `Fast look: ${looked} of ${columns.length} columns` + (looked ? ` · ${depth} search: ${checked} of ${columns.length}` : "")
        : `Checked ${checked} of ${columns.length} columns`;
    ui.progressText.textContent = `${what}${left ? ` · ${left}` : ""}${names ? ` · now ${names}` : ""}…`;
    // The looks take about a tenth of the time of the checks.
    const toCheck = sample ? provisional.size : columns.length;
    const share =
      sample || fastFirst
        ? 0.1 * (looked / Math.max(1, columns.length)) + (looking ? 0 : 0.9 * (checked / Math.max(1, toCheck)))
        : (looked + checked) / Math.max(1, total);
    ui.meter.style.width = `${100 * share}%`;
  };
  const shown = liveResults(columns);
  const live = {
    add: (d: Derived, all: Derived[]) => replaced || shown.add(d, all),
    remove: (column: string) => replaced || shown.remove(column),
  };
  // The worker that took a quick look at each column, to check it there.
  const slots = new Map<string, number | undefined>();
  // In column order, whatever order they were found in.
  const inOrder = () => columns.filter((c) => found.has(c)).map((c) => found.get(c) as Derived);
  const nearInOrder = () =>
    columns.flatMap((c) => near.get(c) ?? []).sort((a, b) => b.matched_rows - a.matched_rows);
  const keepMisses = (column: string, misses: NearMiss[]) => {
    if (!misses.length) return;
    near.set(column, misses);
    renderNearMisses(nearInOrder());
  };
  const search = async (column: string, look: boolean) => {
    running.add(column);
    progress();
    drawLive();
    const onEvent = (e: SearchEvent) => {
      if (e.kind === "done") return;
      doing.set(column, e);
      drawLive();
    };
    const pinned = slots.get(column);
    const where = { slot: !look && engine.idle(pinned) ? pinned : undefined };
    const opts = !look ? options : fastFirst ? { ...options, depth: "fast" as const } : { ...options, sample_only: true };
    const { found: d, near_misses } = await engine.explain(column, opts, onEvent, where);
    slots.set(column, where.slot);
    running.delete(column);
    doing.delete(column);
    if (stopped) return;
    if (look && fastFirst) {
      looked++;
      if (d) {
        found.set(column, d);
        live.add(d, inOrder());
      }
      checks.push(column);
    } else if (look) {
      looked++;
      keepMisses(column, near_misses);
      if (d) {
        provisional.set(column, d);
        live.add({ ...d, provisional: true }, [...provisional.values()]);
        checks.push(column);
      } else {
        done.add(column);
      }
    } else {
      checked++;
      done.add(column);
      if (!sample) keepMisses(column, near_misses);
      if (d) {
        // The fast look's formula stays when the full search finds none.
        const before = found.get(column);
        found.set(column, d);
        if (!before || before.formula !== d.formula || before.matched_rows !== d.matched_rows) live.add(d, inOrder());
      } else if (sample) {
        dropped.add(column);
        live.remove(column);
      }
    }
    drawLive();
    progress();
  };
  // Hands out work until both queues are empty and nothing is running.
  const runAll = () =>
    new Promise<void>((resolve, reject) => {
      let active = 0;
      const pump = () => {
        while (!stopped && active < engine.workers && (looks.length || checks.length)) {
          // Quick looks first, so every column gets a first answer soon.
          const look = looks.length > 0;
          const column = (look ? looks.shift() : checks.shift()) as string;
          if (!look) checksStarted ??= performance.now();
          active++;
          search(column, look).then(
            () => {
              active--;
              pump();
            },
            reject,
          );
        }
        if (active === 0) resolve();
      };
      pump();
    });
  try {
    progress();
    await runAll();
    ui.meter.style.width = "100%";
    state.derived = inOrder();
    state.nearMisses = nearInOrder();
    if (state.derived.length > 1) {
      const reviewed = await engine.review(ignore, state.derived);
      state.derived = state.derived.map((d, i) =>
        reviewed[i] ? { ...d, exceptions: reviewed[i].exceptions, equivalent: reviewed[i].equivalent } : d,
      );
      state.derived = foldRegimeForms(state.derived);
      // One card per relation: `m = target / (g * z)` goes with `target = m * g * z`.
      // Every form still tells which cell of a row is wrong.
      state.allForms = state.derived;
      const folded = new Set(state.derived.flatMap((d) => (d.equivalent ?? []).map((e) => e.column)));
      state.derived = state.derived.filter((d) => !folded.has(d.column));
    }
  } catch (e) {
    if (!stopped) showError(`Something went wrong: ${(e as Error).message}`);
  } finally {
    clearTimeout(timer);
    scanStop = undefined;
  }
  // The new file is loaded and shown by openFile: nothing more to do here.
  if (replaced) return;
  try {
    // The new worker has no file yet. The formulas found so far are kept,
    // only diagnosed one by one instead of together.
    if (stopped) await engine.load(name, bytes, sheet);
    if (state.name === name) {
      state.suspects = await findSuspects(stopped ? state.derived : (state.allForms ?? state.derived));
      state.trends = await engine.trends(ignore, state.allForms ?? state.derived);
      if (stopped) {
        state.derived = inOrder();
        state.nearMisses = nearInOrder();
      }
      const checked = columns.filter((c) => done.has(c));
      const skipped = columns.filter((c) => !done.has(c));
      renderResults(checked, stopped && { why: stopped, skipped });
      suspectsShown = SUSPECTS_PAGE;
      renderSuspects();
      // The button pressed was disabled during the search, and Stop is
      // hidden now: the keyboard focus goes on to the results.
      const active = document.activeElement;
      if (active === document.body || active === ui.scan || active === ui.stop)
        $("results-title").focus({ preventScroll: true });
      // The first chart opened is then drawn at once.
      engine.prepareCharts();
    }
  } catch (e) {
    showError(`Something went wrong: ${(e as Error).message}`);
  } finally {
    ui.scan.disabled = false;
    ui.download.disabled = false;
    ui.download.title = "";
    ui.progress.hidden = true;
    ui.progressLive.replaceChildren();
    setTitle(ui.results.hidden ? undefined : foundTitle());
  }
}

/**
 * A formula per category that restates a column with two formulas told
 * apart by that category: `net` per year (4.761 * vat, …, 10 * vat) next to
 * `vat = 0.21 * net`, and `0.1 * net` where year >= 2023. It becomes another
 * form of the relation instead of a card of its own.
 */
function foldRegimeForms(derived: Derived[]): Derived[] {
  const columns = (d: Derived, extra: string) => [...new Set([d.column, ...d.inputs, extra])].sort().join("\u0000");
  const extra = new Map<Derived, { column: string; formula: string }[]>();
  for (const b of derived) {
    if (!b.regime) continue;
    const by = b.regime.column;
    const a = derived.find(
      (a) => a !== b && !a.regime && a.other?.split?.column === by && columns(a, by) === columns(b, by),
    );
    if (!a) continue;
    const pieces = b.regime.pieces.map((p) => `${p.formula} for ${by} = ${p.value}`).join("; ");
    extra.set(a, [...(extra.get(a) ?? []), { column: b.column, formula: pieces }]);
  }
  return derived.map((d) => (extra.has(d) ? { ...d, equivalent: [...(d.equivalent ?? []), ...extra.get(d)!] } : d));
}

/** The approximate trends of the columns with no formula. */
function renderTrends(trends: Trend[]) {
  ui.trends.hidden = trends.length === 0;
  ui.trendsCount.textContent = `(${trends.length})`;
  ui.trendsList.replaceChildren(
    ...trends.map((t) =>
      el(
        "li",
        {},
        el("span", { class: "formula-inline" }, columnName(t.column), " ≈ ", ...painted(t.formula)),
        el(
          "span",
          { class: "muted" },
          `  explains ${Math.round(100 * t.r2_holdout)}% of it, typical error ±${t.typical_error.toLocaleString()}`,
        ),
      ),
    ),
  );
}

/**
 * The formulas found but not reported, best first, each with a button that
 * searches the rows where it fails.
 */
function renderNearMisses(misses: NearMiss[]) {
  ui.almost.hidden = misses.length === 0;
  if (misses.length) ui.results.hidden = false;
  ui.almostCount.textContent = `(${misses.length})`;
  ui.almostList.replaceChildren(...misses.map(nearMissItem));
}

function nearMissItem(m: NearMiss): HTMLElement {
  const share = `${Math.floor(100 * m.match_ratio)}%`;
  const failing = m.missed_count;
  const item = el(
    "li",
    { "data-column": m.column },
    el("div", { class: "formula" }, columnName(m.column), " = ", ...painted(m.formula)),
    el(
      "div",
      { class: "meta" },
      el("span", { class: "warn" }, `${m.matched_rows.toLocaleString()} of ${m.checked_rows.toLocaleString()} rows (${share})`),
      usesNode(m.inputs),
    ),
    el("p", { class: "why muted" }, `Not reported: ${m.reason_text}.`),
  );
  if (m.holds_when) {
    item.append(el("p", { class: "why" }, "Holds where ", el("code", {}, m.holds_when.rule), ` (${Math.round(100 * m.holds_when.accuracy)}% of rows agree).`));
  }
  if (m.regime) item.append(el("p", { class: "why" }, `Searched within ${m.regime}.`));
  if (failing > 0) {
    const out = el("div", { class: "rerun" });
    const button = el("button", { type: "button" }, `Search the ${failing.toLocaleString()} rows where it fails`);
    button.addEventListener("click", () => searchFailingRows(m, button, out));
    item.append(button, out);
  }
  return item;
}

/** Searches the column again on the rows where a near miss fails. */
async function searchFailingRows(m: NearMiss, button: HTMLButtonElement, out: HTMLElement) {
  if (!state) return;
  button.disabled = true;
  const options = { ...(state.options ?? scanOptions([...state.ignored])), failing: m.formula };
  const line = el("p", { class: "muted" }, "Searching…");
  out.replaceChildren(line);
  try {
    const r = await engine.explain(m.column, options, (e) => {
      if (e.kind !== "done") line.replaceChildren("Searching: ", ...describeEvent(e));
    });
    const parts: HTMLElement[] = [];
    if (r.found) parts.push(derivedCard(r.found));
    else parts.push(el("p", { class: "muted" }, `No formula holds on ${m.missed_count === 1 ? "that row" : `most of those ${m.missed_count.toLocaleString()} rows`}.`));
    if (r.near_misses.length) {
      parts.push(el("p", { class: "why muted" }, "Came close on those rows:"));
      parts.push(el("ul", { class: "almost" }, ...r.near_misses.map(nearMissItem)));
    }
    out.replaceChildren(...parts);
  } catch (e) {
    out.replaceChildren(el("p", { class: "error" }, `Something went wrong: ${(e as Error).message}`));
  } finally {
    button.disabled = false;
  }
}

/**
 * Shows each formula as soon as its column is checked, in column order. The
 * dependency diagram, the copies' review and the suspicious rows wait for the
 * end of the scan, when `renderResults` redraws everything.
 */
function liveResults(columns: string[]) {
  const position = new Map(columns.map((c, i) => [c, i]));
  ui.graph.hidden = true;
  ui.graphWrap.replaceChildren();
  ui.copies.hidden = true;
  ui.almost.hidden = true;
  ui.almostList.replaceChildren();
  ui.cards.replaceChildren();
  ui.independent.textContent = "";
  return {
    add(d: Derived, all: Derived[]) {
      ui.results.hidden = false;
      ui.independent.textContent = "Still searching: more formulas may appear below.";
      if (d.copy_of) return renderCopies(all.filter((x) => x.copy_of));
      const old = ui.cards.querySelector<HTMLElement>(`article[data-column="${CSS.escape(d.column)}"]`);
      const card = freshCard(d, old);
      if (old === card) return;
      if (old) {
        old.replaceWith(card);
        if (!d.provisional) card.classList.add("flash");
        return;
      }
      const after = [...ui.cards.querySelectorAll<HTMLElement>("article[data-column]")].find(
        (c) => (position.get(c.dataset.column ?? "") ?? Infinity) > (position.get(d.column) ?? Infinity),
      );
      ui.cards.insertBefore(card, after ?? null);
    },
    /** Takes away a provisional formula that did not hold on all rows. */
    remove(column: string) {
      ui.cards.querySelector(`article[data-column="${CSS.escape(column)}"]`)?.remove();
    },
  };
}

/** "about 3 min left", from the time per column so far; empty until there is enough to go on. */
function timeLeft(elapsedMs: number, done: number, total: number): string {
  if (done < 2 || done >= total || elapsedMs < 3000) return "";
  const seconds = ((elapsedMs / done) * (total - done)) / 1000;
  if (seconds < 60) return `about ${Math.max(5, Math.round(seconds / 5) * 5)} s left`;
  if (seconds < 3600) return `about ${Math.round(seconds / 60)} min left`;
  return `about ${(seconds / 3600).toFixed(1)} h left`;
}

/** Stops the running scan, if any. */
let scanStop: ((why?: "user" | "replaced") => void) | undefined;

/** Whether the rows that break a formula are few enough to be mistakes. */
function fewExceptions(d: Derived): boolean {
  const wrong = wrongRows(d).length;
  return wrong > 0 && wrong <= MISTAKE_SHARE * d.checked_rows && !offByLastDigit(d);
}

/**
 * Whether most rows that break the formula miss by one in the last digit
 * written: an input rounded in the file (a depth to one decimal), not
 * thousands of typing mistakes.
 */
function offByLastDigit(d: Derived): boolean {
  const decimals = state?.info.columns.find((c) => c.name === d.column)?.decimals;
  if (decimals == null) return false;
  const step = 10 ** -decimals;
  const shown = d.exceptions.filter((x) => x.expected !== null && Number.isFinite(x.expected));
  const near = shown.filter((x) => Math.abs(x.actual - (x.expected as number)) <= 1.5 * step + 1e-9).length;
  return shown.length >= 10 && near >= 0.8 * shown.length;
}

/** The column's formulas after the main one. */
function otherFormulas(d: Derived): OtherFormula[] {
  return [...(d.other ? [d.other] : []), ...(d.more_formulas ?? [])];
}

/** Rows that follow neither the formula nor the column's other formulas. */
function wrongRows(d: Derived): number[] {
  const other = new Set(otherFormulas(d).flatMap((o) => o.rows));
  return d.exception_rows.filter((r) => !other.has(r));
}

/**
 * A value an exact formula gives, rounded like the column is written in the file:
 * vat with 2 decimals gives 62.94, not 62.937.
 */
function toDecimals(x: number | null, d: Derived): number | null {
  // An approximate formula misses by less than its error: keep every digit.
  if (d.within != null) return x;
  const decimals = state?.info.columns.find((c) => c.name === d.column)?.decimals;
  return decimals == null || x === null || !Number.isFinite(x) ? x : Number(x.toFixed(decimals));
}

/** Rows that break a formula followed by almost every other row, with their cells. */
async function findSuspects(derived: Derived[]): Promise<Suspect[]> {
  const reasons = new Map<number, Suspect["reasons"]>();
  // The rows where the form shown of a relation holds are no mistakes, even
  // when another form misses them by rounding (depth = 200 * z / (x + y)
  // next to z = 0.005 * depth * (x + y), within 0.015).
  const shownHolds = new Map<Derived, (row: number) => boolean>();
  for (const shown of derived) {
    const wrong = new Set(wrongRows(shown));
    for (const e of shown.equivalent ?? []) {
      const form = derived.find((d) => d !== shown && d.column === e.column && d.formula === e.formula);
      if (form) shownHolds.set(form, (row) => !wrong.has(row));
    }
  }
  for (const d of derived.filter(fewExceptions)) {
    const details = new Map(d.exceptions.map((x) => [x.row, x]));
    for (const row of wrongRows(d)) {
      if (shownHolds.get(d)?.(row)) continue;
      const x = details.get(row);
      // Where the formula has no value, such as 0 / 0 for a country with no
      // cases, the row tells nothing: it is no mistake.
      if (x && !Number.isFinite(x.expected)) continue;
      const why = x
        ? x.diagnosis?.kind === "other_cell"
          ? `${d.column}: ${x.diagnosis.description}`
          : `${d.column} is ${fmtIn(x.actual, d.column)}, the formula gives ${fmtIn(toDecimals(x.expected, d), d.column)}${diagnosisOf(x, d.column) ? `: ${diagnosisOf(x, d.column)}` : ""}`
        : `${d.column} breaks ${d.column} = ${d.formula}`;
      const blamed = x?.diagnosis?.kind !== "other_cell";
      reasons.set(row, [...(reasons.get(row) ?? []), { column: d.column, text: why, blamed }]);
    }
  }
  // A wrong cell breaks its own formula and the formulas that use it. Its
  // own line comes first; the others say that fixing it mends them.
  for (const [row, list] of reasons) {
    if (!list.some((r) => r.blamed)) continue;
    const formulas = new Map(derived.map((d) => [d.column, d.formula]));
    const wrong = list.find((r) => r.blamed)!.column;
    reasons.set(row, [
      ...list.filter((r) => r.blamed),
      ...list
        .filter((r) => !r.blamed)
        .map((r) => ({ ...r, text: `Fixing ${wrong} also mends ${r.column} = ${formulas.get(r.column)}, which uses it.` })),
    ]);
  }
  const rows = [...reasons.keys()].sort((a, b) => a - b);
  const cells = await engine.rows(rows);
  return rows.map((row, i) => ({ row, cells: cells[i] ?? [], reasons: reasons.get(row)! }));
}

function renderSuspects() {
  if (!state) return;
  const { suspects, info } = state;
  const n = suspects.length;
  const segments = state.derived.filter((d) => !d.other && wrongRows(d).length > 0 && !fewExceptions(d));
  const found = state.derived.filter((d) => !d.copy_of).length;
  const copies = state.derived.length - found;
  const parts: (Node | string)[] = [
    el("span", {}, found === 1 ? "1 formula found" : `${found} formulas found`),
  ];
  if (copies) parts.push(el("span", { class: "muted" }, copies === 1 ? "1 copy of another column" : `${copies} copies of other columns`));
  const textRelations = info.text_relations.length + info.rules.length;
  if (textRelations) {
    const link = el("a", { href: "#text-relations" }, textRelations === 1 ? "1 relation" : `${textRelations} relations`);
    parts.push(el("span", { class: "muted" }, link, " between text columns, flags and categories"));
  }
  if (found === 0 && copies === 0) {
    parts[0] = el("span", {}, "No formula found");
  } else if (n === 0) {
    parts.push(el("span", { class: "ok" }, "✓ No suspicious rows"));
  } else {
    const link = el("a", { href: "#suspicious" }, "See them");
    parts.push(el("span", { class: "warn" }, `⚠ ${n === 1 ? "1 suspicious row" : `${n} suspicious rows`}`), link);
  }
  if (segments.length) {
    const names = segments.map((d) => d.column).join(", ");
    parts.push(el("span", { class: "muted" }, `Some rows of ${names} follow another rule; see below.`));
  }
  ui.summary.replaceChildren(...parts);
  ui.summary.classList.toggle("has-warn", n > 0);

  ui.suspicious.hidden = n === 0;
  if (n === 0) return;
  const columnIndex = new Map(info.header.map((h, i) => [headerName(h), i]));
  // "Why" comes right after the row number: on a phone or a wide file the
  // last column is off screen, and it is what the row is listed for.
  const head = el("tr", {}, el("th", { class: "text" }, "Row"), el("th", { class: "text" }, "Why"), ...info.header.map((h) => el("th", {}, h)));
  // A long list is shown a page at a time; the CSV export has every row.
  const shown = suspects.slice(0, suspectsShown);
  const body = shown.map((s) => {
    const bad = new Set(s.reasons.filter((r) => r.blamed).map((r) => columnIndex.get(r.column)));
    return el(
      "tr",
      { "data-row": String(s.row) },
      el("td", { class: "rownum" }, String(s.row)),
      el("td", { class: "text why" }, ...s.reasons.flatMap((r, i) => (i ? [el("br"), r.text] : [r.text]))),
      ...info.header.map((_, c) => el("td", { class: bad.has(c) ? "bad-cell" : "" }, s.cells[c] ?? "")),
    );
  });
  ui.suspiciousTable.replaceChildren(el("thead", {}, head), el("tbody", {}, ...body));
  const rest = n - shown.length;
  ui.suspiciousMore.hidden = rest === 0;
  ui.suspiciousMore.textContent = `Show ${Math.min(rest, SUSPECTS_PAGE).toLocaleString()} more of ${rest.toLocaleString()} (all are in the CSV export)`;
}

/** Suspicious rows shown at first, and added by each "Show more". */
const SUSPECTS_PAGE = 100;
let suspectsShown = SUSPECTS_PAGE;

/** The column name Regrex uses for a header: `speed (m/s)` is `speed`. */
function headerName(header: string): string {
  return header.replace(/\s*[([].*[)\]]\s*$/, "").trim();
}

/** A CSV cell, quoted when needed and safe to open in a spreadsheet. */
function csvCell(text: string): string {
  // A cell starting with = + - @ could run as a formula in a spreadsheet;
  // numbers such as -5 are kept as they are.
  const risky = /^[=@\t\r]/.test(text) || (/^[+-]/.test(text) && !/^[+-]?[\d.,]+%?$/.test(text));
  const safe = risky ? `'${text}` : text;
  return /[",\n\r]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}

function exportSuspects() {
  if (!state || state.suspects.length === 0) return;
  const lines = [["row", ...state.info.header, "why"]];
  for (const s of state.suspects) {
    lines.push([String(s.row), ...state.info.header.map((_, c) => s.cells[c] ?? ""), s.reasons.map((r) => r.text.replace(/[.\s]*$/, ".")).join(" ")]);
  }
  const csv = lines.map((l) => l.map(csvCell).join(",")).join("\r\n") + "\r\n";
  const blob = new Blob([csv], { type: "text/csv" });
  const a = el("a", { href: URL.createObjectURL(blob), download: `${state.name.replace(/\.[^.]+$/, "")}.suspicious.csv` });
  a.click();
  URL.revokeObjectURL(a.href);
}

/** Every column name of the file, to colour them in formulas. */
function allNames(): string[] {
  if (!state) return [];
  return [...state.info.header.map(headerName), ...state.info.columns.map((c) => c.name)];
}

/** Formula text with its column names in their colours. */
function painted(text: string): (Node | string)[] {
  return colorize(text, allNames());
}

/** "uses a, b": the inputs of a formula, each in its colour. */
function usesNode(inputs: string[]): HTMLElement {
  const names = inputs.flatMap((n, i) => (i ? [", ", columnName(n, "span")] : [columnName(n, "span")]));
  // A formula of constants only (price = 7 * 7) uses no column.
  return el("span", { class: "muted" }, inputs.length ? "uses " : "uses no column", ...names);
}

function formulaNode(d: Derived): HTMLElement {
  if (d.regime) {
    return el("div", { class: "formula" }, columnName(d.column), el("span", { class: "muted" }, ` depends on `), columnName(d.regime.column));
  }
  return el("div", { class: "formula" }, columnName(d.column), " = ", ...painted(d.formula));
}

/** Why a formula is partial, in words: how many rows break it and what that may mean. */
function partialNote(d: Derived, exceptions: number): HTMLElement {
  const share = (100 * exceptions) / Math.max(1, d.checked_rows);
  const pct = share < 0.1 ? "less than 0.1%" : `${share < 10 ? share.toFixed(1) : Math.round(share)}%`;
  const rows = exceptions === 1 ? "1 row does" : `${exceptions.toLocaleString()} rows (${pct}) do`;
  const why = offByLastDigit(d)
    ? "Most miss by one in the last digit, so the formula probably holds before rounding: an input is rounded " +
      "in the file. They are not listed as suspicious rows."
    : fewExceptions(d)
    ? "So few that they are probably typing or copy mistakes: each one is listed below" +
      // A formula of your own is not in the search's Suspicious rows.
      (state?.derived.some((f) => f.column === d.column && f.formula === d.formula)
        ? ", and under Suspicious rows with the cell to check."
        : ".")
    : d.regime
      ? "They are usually where the type changes, or stretches where the value was set by hand."
      : "They may be a separate group (another rate, product or period) rather than mistakes.";
  return el("p", { class: "partial-note" }, el("b", {}, "Partial: "), `${rows} not follow this formula. ${why}`);
}

/** Badges that say what kind of formula it is. */
function kindBadges(d: Derived): HTMLElement[] {
  const out: HTMLElement[] = [];
  if (d.regime) out.push(el("span", { class: "badge kind-badge", title: "A formula for each value of a text column" }, `per ${d.regime.column}`));
  const steps = d.between_rows || d.regime?.pieces.some((p) => p.formula.includes("slope of"));
  if (steps) out.push(el("span", { class: "badge kind-badge", title: "Links each row to the previous one, in the order of the table" }, "between rows"));
  if (d.within !== undefined && d.within !== null)
    out.push(el("span", { class: "badge approx-badge", title: "Holds only to within this error" }, `≈ approximate, within ${Number(d.within.toPrecision(2))}`));
  if (d.confidence) out.push(confidenceBadge(d.confidence, d.confidence_reasons ?? []));
  return out;
}

/**
 * How sure the formula is. The reasons are shown under the card's badges on
 * a click or a tap, not only in a tooltip that touch screens never show.
 */
function confidenceBadge(level: string, reasons: string[]): HTMLElement {
  const cls = `badge confidence-badge confidence-${level}`;
  if (!reasons.length) return el("span", { class: cls }, level);
  const badge = el("button", { type: "button", class: cls, title: reasons.join("; "), "aria-expanded": "false" }, level);
  badge.addEventListener("click", () => {
    const meta = badge.closest(".meta");
    const open = meta?.nextElementSibling?.classList.contains("confidence-why");
    if (open) meta!.nextElementSibling!.remove();
    else meta?.after(el("p", { class: "note confidence-why" }, `Why ${level}: ${reasons.join("; ")}.`));
    badge.setAttribute("aria-expanded", String(!open));
  });
  return badge;
}

/** One row per value of the regime column: its formula and how many rows follow it. */
function regimeTable(d: Derived): HTMLElement {
  const regime = d.regime as NonNullable<Derived["regime"]>;
  const rows = regime.pieces.map((p) => {
    const ok = p.matched_rows === p.rows;
    const formula = p.formula.replace(/^about /, "≈ ");
    const runs = p.per_run && p.runs ? el("span", { class: "muted" }, ` · ${p.runs} runs`) : "";
    return el(
      "tr",
      {},
      el("th", { scope: "row" }, p.value),
      el("td", { class: "piece" }, el("code", {}, ...painted(formula)), runs),
      el("td", { class: ok ? "ok num" : "warn num" }, ok ? `✓ ${p.rows}` : `${p.matched_rows} of ${p.rows}`),
    );
  });
  return el(
    "table",
    { class: "pieces" },
    el("thead", {}, el("tr", {}, el("th", {}, columnName(regime.column, "span")), el("th", {}, "formula"), el("th", { class: "num" }, "rows"))),
    el("tbody", {}, ...rows),
  );
}

/** A "Known formula" badge that opens a card about the library formula. */
function knownNode(k: Known): HTMLElement {
  const bindings = k.variables.map((v) => {
    const where = v.column !== null ? el("b", {}, v.column) : el("b", {}, fmt(v.value ?? 0));
    const unit = v.unit && v.unit !== "1" ? ` (${v.unit})` : "";
    return el("li", {}, el("code", {}, v.symbol), ` ${v.name}${unit}: `, where);
  });
  const output = k.output.column ?? "";
  const body = el(
    "div",
    { class: "known-card" },
    el("p", {}, el("strong", {}, k.name), el("span", { class: "muted" }, ` · ${k.domain}`)),
    k.description ? el("p", {}, k.description) : "",
    el("p", {}, el("code", {}, `${k.output.symbol} = ${k.expression}`)),
    el("ul", {}, el("li", {}, el("code", {}, k.output.symbol), ` ${k.output.name}: `, el("b", {}, output)), ...bindings),
  );
  if (k.changed_constant) {
    const c = k.changed_constant;
    body.append(
      el(
        "p",
        { class: "warn" },
        `The data uses ${c.id} = ${fmt(c.value)} instead of the usual ${fmt(c.library_value)}.`,
      ),
    );
  }
  const source = k.source_url
    ? el("a", { href: k.source_url, rel: "noopener", target: "_blank" }, k.source_title)
    : el("span", {}, k.source_title);
  body.append(
    el(
      "p",
      { class: "muted" },
      "Source: ",
      source,
      " · ",
      // A new tab: leaving the page would lose the results.
      el("a", { href: `library.html#${encodeURIComponent(k.id)}`, target: "_blank", rel: "noopener" }, "See it in the library"),
    ),
  );
  return el("details", { class: "known" }, el("summary", {}, el("span", { class: "badge" }, "Known formula"), ` ${k.name}`), body);
}

/** Rows in the open file. */
function fileRows(): number {
  return state?.info.rows ?? 0;
}

/** The card for one formula: status, inputs, known formula and the rows that break it. */
/** What each card was drawn from, to keep a card whose formula did not change. */
const cardSource = new WeakMap<HTMLElement, string>();

/**
 * The card of `d`, reusing `old` when it shows the same thing, so a chart or a
 * section the visitor opened during the search stays as it is. A new card
 * opens the sections that were open in the old one.
 */
function freshCard(d: Derived, old: HTMLElement | null | undefined): HTMLElement {
  const source = JSON.stringify(d);
  if (old && cardSource.get(old) === source) return old;
  const card = derivedCard(d);
  cardSource.set(card, source);
  if (old) {
    const opened = new Set(
      [...old.querySelectorAll<HTMLDetailsElement>("details[open] > summary")].map((s) => s.textContent),
    );
    for (const s of card.querySelectorAll<HTMLElement>("details > summary")) {
      if (opened.has(s.textContent)) (s.parentElement as HTMLDetailsElement).open = true;
    }
  }
  return card;
}

function derivedCard(d: Derived): HTMLElement {
  const exceptions = d.exception_rows.length;
  const wrong = wrongRows(d).length;
  const checked = d.checked_rows.toLocaleString();
  const matched = d.matched_rows.toLocaleString();
  const status =
    exceptions === 0
      ? el("span", { class: "ok" }, `✓ all ${checked} rows`)
      : d.other
        ? el(
            "span",
            { class: wrong ? "warn" : "ok" },
            `${matched} of ${checked} rows${
              wrong ? `, ${wrong} with no formula` : d.more_formulas?.length ? ", the rest with other formulas" : ", the rest with a second formula"
            }`,
          )
        : el("span", { class: "warn", title: "Partial: the formula holds on most rows, not all" }, `Partial · ${matched} of ${checked} rows`);
  // "all 197,977 rows" in a file of 200,000 needs a word on the others.
  const unchecked = fileRows() - d.checked_rows;
  if (unchecked > 0 && !d.provisional && !d.between_rows)
    status.append(
      el("span", { class: "muted unchecked" }, ` · ${unchecked.toLocaleString()} ${unchecked === 1 ? "row" : "rows"} not checked: a cell is empty, or the formula cannot be worked out there`),
    );
  const state = d.provisional ? "provisional" : exceptions === 0 ? "exact" : d.other && !wrong ? "exact" : "partial";
  if (d.provisional) {
    // A quick first look: shown at once, checked on all rows next.
    return el(
      "article",
      { class: "card provisional", "data-column": d.column },
      formulaNode(d),
      el(
        "div",
        { class: "meta" },
        el("span", { class: "badge preview-badge" }, "Preview"),
        el("span", {}, `${d.matched_rows.toLocaleString()} of ${d.checked_rows.toLocaleString()} sample rows`),
        ...kindBadges(d),
        usesNode(d.inputs),
      ),
      ...(d.regime ? [regimeTable(d)] : []),
      el("p", { class: "note" }, el("span", { class: "spinner", "aria-hidden": "true" }), " Found on a sample of the rows. Now checking it on every row…"),
    );
  }
  const card = el(
    "article",
    { class: `card ${state}${d.within != null ? " approx" : ""}`, "data-column": d.column },
    formulaNode(d),
    el("div", { class: "meta" }, status, ...kindBadges(d), usesNode(d.inputs)),
  );
  if (d.regime) card.append(regimeTable(d));
  if (exceptions > 0 && !d.other) card.append(partialNote(d, exceptions));
  if (d.known) card.append(knownNode(d.known));
  if (d.when)
    card.append(
      el(
        "p",
        { class: "note when" },
        "That is ",
        el("span", { class: "formula-inline" }, ...painted(d.when.formula)),
        " when ",
        columnName(d.when.column),
        " = 1, and ",
        ...(d.when.otherwise ? [el("span", { class: "formula-inline" }, ...painted(d.when.otherwise))] : ["0"]),
        " otherwise.",
      ),
    );
  if (d.equivalent?.length) {
    const n = d.equivalent.length;
    card.append(
      el(
        "details",
        { class: "equivalent" },
        el("summary", {}, `Also ${n === 1 ? "1 other form" : `${n} other forms`} of the same relation`),
        el(
          "ul",
          {},
          ...d.equivalent.map((e) => el("li", {}, el("span", { class: "formula-inline" }, columnName(e.column), " = ", ...painted(e.formula)))),
        ),
      ),
    );
  }
  const others = otherFormulas(d);
  others.forEach((o, i) => {
    const n = o.rows.length === 1 ? "1 row" : `${o.rows.length} rows`;
    card.append(
      el(
        "div",
        { class: "other" },
        el("span", { class: "badge other-badge" }, `${ORDINALS[i] ?? "Another"} formula`),
        " ",
        el("span", { class: "formula-inline" }, columnName(d.column), " = ", ...painted(o.formula)),
        el("span", { class: "muted" }, o.split ? ` for ${n}, where ${o.split.rule}` : ` for ${n}`),
      ),
    );
  });
  if (others.some((o) => !o.split)) {
    card.append(el("p", { class: "note" }, "No column tells these rows apart; a text column such as a product or region may."));
  }
  if (exceptions > 0) {
    const rows = d.exceptions.map((x) =>
      el(
        "tr",
        {},
        el("td", {}, String(x.row)),
        el("td", {}, fmtIn(x.actual, d.column)),
        el("td", {}, fmtIn(toDecimals(x.expected, d), d.column)),
        el("td", { class: "muted" }, diagnosisOf(x, d.column) ?? ""),
      ),
    );
    if (d.exceptions.length === 0) {
      // A formula per type or between rows has no single expected value per row.
      const list = d.exception_rows.slice(0, 50).join(", ") + (exceptions > 50 ? ", …" : "");
      card.append(
        el(
          "details",
          {},
          el("summary", {}, `${exceptions === 1 ? "1 row breaks" : `${exceptions} rows break`} the rule`),
          el("p", { class: "muted" }, `Rows ${list}.`),
        ),
      );
      const copy = copyMenu(d);
      if (copy) card.append(copy);
      card.append(chartToggle(d));
      return card;
    }
    const more = exceptions > d.exceptions.length ? ` (first ${d.exceptions.length} shown)` : "";
    card.append(
      el(
        "details",
        {},
        el(
          "summary",
          {},
          d.other
            ? `${exceptions} rows follow another formula${wrong ? `, ${wrong} of them neither` : ""}${more}`
            : `${exceptions === 1 ? "1 row breaks" : `${exceptions} rows break`} the rule${more}`,
        ),
        // On a phone the table scrolls by itself, not the whole page.
        el(
          "div",
          { class: "table-scroll" },
          el(
            "table",
            {},
            el("thead", {}, el("tr", {}, el("th", {}, "Row"), el("th", {}, "In the file"), el("th", {}, "Formula gives"), el("th", {}, "Likely mistake"))),
            el("tbody", {}, ...rows),
          ),
        ),
      ),
    );
  }
  const copy = copyMenu(d);
  if (copy) card.append(copy);
  card.append(chartToggle(d));
  return card;
}

const ORDINALS = ["Second", "Third", "Fourth", "Fifth"];

/** The languages of the "Copy as" menus, with their button labels. */
const EXPORT_TARGETS: [ExportTarget, string][] = [
  ["sql", "SQL"],
  ["python", "Python (pandas)"],
  ["excel", "Excel"],
];

/** Copies `text`, saying in `status` whether it worked. */
async function copyText(text: string, status: HTMLElement, what: string) {
  try {
    await navigator.clipboard.writeText(text);
    status.textContent = `Copied ${what}.`;
  } catch {
    status.textContent = "Could not copy: the browser refused access to the clipboard.";
  }
}

/** A "Copy as" menu: the formula as SQL, Python or an Excel formula for row 2. */
function copyMenu(d: Derived): HTMLElement | null {
  const ex = d.export;
  if (!ex) return null;
  const status = el("span", { class: "muted copy-status", role: "status" });
  const buttons = EXPORT_TARGETS.map(([target, label]) => {
    const item = ex[target];
    const button = el("button", { type: "button", class: "small" }, label);
    if (!item?.code) {
      button.disabled = true;
      button.title = item?.note ?? "Not exportable";
    } else {
      button.title = item.note ? `${item.code}\n(${item.note})` : item.code;
      button.addEventListener("click", () => copyText(item.code as string, status, `the ${label} formula`));
    }
    return button;
  });
  // Why some languages can't be copied, naming them when others can.
  const off = EXPORT_TARGETS.filter(([t]) => ex[t] && !ex[t]!.code);
  // Languages left out for the same reason are named together.
  const why = new Map<string, string[]>();
  for (const [t, label] of off) {
    const n = ex[t]!.note?.replace(/^not exportable: /, "");
    if (n) why.set(n, [...(why.get(n) ?? []), label]);
  }
  const reason =
    why.size === 0
      ? undefined
      : why.size === 1 && off.length === EXPORT_TARGETS.length
        ? ex[off[0][0]]!.note
        : [...why].map(([n, labels]) => `${labels.join(" and ")}: ${n}`).join("; ");
  return el(
    "div",
    { class: "copy-as" },
    el("span", { class: "muted" }, "Copy as "),
    ...buttons,
    " ",
    status,
    ...(reason ? [el("span", { class: "muted" }, ` (${reason})`)] : []),
  );
}

/** "Copy all as": every formula found as one SQL query, Python function or list of Excel formulas. */
function renderCopyAll() {
  const any = state?.derived.some((d) => d.export) ?? false;
  ui.copyAll.hidden = !any;
  if (!any) return;
  const status = el("span", { class: "muted copy-status", role: "status" });
  const buttons = EXPORT_TARGETS.map(([target, label]) => {
    const button = el("button", { type: "button", class: "small" }, label);
    button.addEventListener("click", async () => {
      if (!state) return;
      const exported = state.derived.flatMap((d) => (d.export?.[target] ? [d.export[target] as Exported] : []));
      const table = state.name.replace(/\.[^.]+$/, "").replace(/[^A-Za-z0-9_]/g, "_") || "data";
      try {
        await copyText(await engine.renderExport(target, exported, table), status, `${exported.length} formulas as ${label}`);
      } catch (e) {
        status.textContent = `Could not write the code: ${(e as Error).message}`;
      }
    });
    return button;
  });
  ui.copyAll.replaceChildren(el("span", { class: "muted" }, "Copy all formulas as "), ...buttons, " ", status);
}

/** A "Chart" section that plots the file against the formula when opened. */
function chartToggle(d: Derived): HTMLElement {
  const body = el("div", { class: "chart-body" });
  const details = el("details", { class: "chart-toggle" }, el("summary", {}, "Chart: file against formula"), body);
  details.addEventListener("toggle", async () => {
    if (!details.open || body.childElementCount > 0) return;
    body.append(el("p", { class: "muted" }, "Drawing…"));
    try {
      const readAs = (column: string) => state?.info.columns.find((c) => c.name === column)?.read_as ?? null;
      body.replaceChildren(await formulaChart(d, (item, view, window) => engine.chart(item, view, window), readAs));
    } catch (e) {
      body.replaceChildren(el("p", { class: "muted" }, `No chart for this formula: ${(e as Error).message}`));
    }
  });
  return details;
}

/** Formulas up to which the dependency graph starts open. */
const GRAPH_OPEN_MAX = 8;

/** The dependency graph of the columns found, with each computed column linked to its card. */
function renderGraph(derived: Derived[]) {
  const graph = dependencyGraph(derived);
  ui.graph.hidden = graph === null;
  // With many formulas the graph is a tangle taller than the screen: it
  // starts closed, under the cards that say the same thing.
  ui.graph.open = derived.length <= GRAPH_OPEN_MAX;
  if (!graph) return ui.graphWrap.replaceChildren();
  for (const node of graph.querySelectorAll<SVGGElement>(".node.derived")) {
    node.setAttribute("tabindex", "0");
    node.setAttribute("role", "link");
    const go = () => {
      const card = ui.cards.querySelector<HTMLElement>(`article[data-column="${CSS.escape(node.dataset.column ?? "")}"]`);
      card?.scrollIntoView({ behavior: "smooth", block: "center" });
      // As a link would, it takes the keyboard focus there too.
      if (card) {
        card.tabIndex = -1;
        card.focus({ preventScroll: true });
      }
      card?.classList.remove("flash");
      void card?.offsetWidth; // restart the animation
      card?.classList.add("flash");
    };
    node.addEventListener("click", go);
    node.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        go();
      }
    });
  }
  ui.graphWrap.replaceChildren(graph);
}

function renderResults(columns: string[], stopped?: { why: "user" | "time"; skipped: string[] }) {
  if (!state) return;
  ui.results.hidden = false;
  const main = state.derived.filter((d) => !d.copy_of);
  const copies = state.derived.filter((d) => d.copy_of);
  // A card the search already showed is kept when its formula is the same,
  // so a chart opened while searching stays open.
  const shown = new Map(
    [...ui.cards.querySelectorAll<HTMLElement>("article[data-column]")].map((c) => [c.dataset.column, c]),
  );
  const cards = main.map((d) => freshCard(d, shown.get(d.column)));
  for (const d of state.derived) highlight(d.exception_rows);
  const none = cards.length === 0 && copies.length === 0;
  const trends = state.trends ?? [];
  const next = [
    state.info.text_relations.length + state.info.rules.length ? "the relations between text columns" : "",
    state.nearMisses.length ? "the formulas that hold on part of the rows" : "",
    trends.length ? "the trends between columns" : "",
  ].filter(Boolean);
  ui.cards.replaceChildren(
    ...(none
      ? [
          el(
            "p",
            { class: "nothing" },
            "No column could be computed from the others" +
              (next.length ? `. See below ${next.join(" and ")}.` : "."),
          ),
          ...(state.info.columns.length < 2
            ? [
                el(
                  "p",
                  { class: "note one-column" },
                  `The file has only one numeric column, ${columnLabel(state.info.columns[0].name)}. A formula computes ` +
                    "a column from others, so Regrex needs at least two numeric columns.",
                ),
              ]
            : state.info.rows < FEW_ROWS
            ? [
                el(
                  "p",
                  { class: "note few-rows" },
                  `The file has only ${state.info.rows === 1 ? "1 row" : `${state.info.rows} rows`}. A formula is ` +
                    "only shown when it holds on more rows than it has parts, otherwise it could fit by chance: " +
                    "even c = a + b needs 4 rows. Try again with more rows.",
                ),
              ]
            : nothingTips()),
        ]
      : cards),
  );
  // With no formula there is nothing to read in the guide.
  ui.readingGuide.hidden = none;
  renderCopies(copies);
  renderTextRelations();
  renderNearMisses(state.nearMisses);
  renderTrends(trends);
  // The trends are then the answer: open them.
  if (none && trends.length) (ui.trends as HTMLDetailsElement).open = true;
  renderGraph(main);
  renderCopyAll();
  const found = new Set(state.derived.flatMap((d) => [d.column, ...(d.equivalent ?? []).map((e) => e.column)]));
  // A column set by a rule, such as survived = 1 when alive = yes, has its answer there.
  for (const r of [...state.info.text_relations, ...state.info.rules]) found.add(r.column);
  const rest = columns.filter((c) => !found.has(c));
  const notes: string[] = [];
  // A stopped search says so first: on a wide file the list of columns with
  // no formula would bury it.
  if (stopped) {
    const why = stopped.why === "time" ? "The time limit was reached" : "The search was stopped";
    notes.push(`${why} before checking ${stopped.skipped.length} of the columns: ${someNames(stopped.skipped)}.`);
  }
  // A number read out of a text column, such as the 1234 of SIG1234, is not
  // a column the visitor expects a formula for.
  const missed = rest.filter((c) => !HIDDEN.test(c));
  if (missed.length) notes.push(`No formula found for: ${someNames(missed)}.`);
  ui.independent.textContent = notes.join(" ");
}

/** Up to 20 column names, and how many more: a wide file has hundreds. */
/** A number read out of a text column: `code#num` from `SIG1234`, see regrex-io's hidden.rs. */
const HIDDEN = /^(.+)#(num|ratio|x|y|z|count)$/;

/** A column's name as a visitor knows it: `product#num` is "the number in product". */
function columnLabel(name: string): string {
  const m = HIDDEN.exec(name);
  if (!m) return name;
  const [, column, what] = m;
  if (what === "num") return `the number in ${column}`;
  if (what === "ratio") return `the fraction in ${column}`;
  if (what === "count") return `the count of items in ${column}`;
  return `${column} (${what})`;
}

/** A column's name with, for a number read out of a text column, what it is: `product#num (the number in product)`. */
function shownName(name: string): string {
  return HIDDEN.test(name) ? `${name} (${columnLabel(name)})` : name;
}

function someNames(names: string[]): string {
  const shown = 20;
  if (names.length <= shown + 2) return names.join(", ");
  return `${names.slice(0, shown).join(", ")} and ${names.length - shown} more`;
}

/** Relations between text columns, as found when the file was read. */
function renderTextRelations() {
  const rels = state?.info.text_relations ?? [];
  const rules = state?.info.rules ?? [];
  ui.textRelations.hidden = rels.length + rules.length === 0;
  ui.textCount.textContent = `(${rels.length + rules.length})`;
  const text = (r: TextRelation) => {
    if (r.formula.startsWith("set by ")) return `each ${r.inputs[0]} has one ${r.column}`;
    if (r.formula.startsWith("one to one with ")) return `${r.column} and ${r.inputs.join(", ")} go one to one`;
    return `${r.column} = ${r.formula}`;
  };
  ui.textList.replaceChildren(
    ...rels.map((r) =>
      el(
        "li",
        {},
        el("code", {}, ...painted(text(r))),
        r.matched_rows < r.checked_rows ? el("span", { class: "muted" }, ` (${r.matched_rows} of ${r.checked_rows} rows)`) : "",
      ),
    ),
    ...rules.map((r) =>
      el(
        "li",
        {},
        el("code", {}, ...painted(`${r.column} = ${r.rule}`)),
        r.wrong_count > 0
          ? el("span", { class: "muted" }, ` (${r.matched_rows} of ${r.checked_rows} rows; breaks on row ${(r.wrong_rows ?? []).join(", ")}${r.wrong_count > (r.wrong_rows ?? []).length ? ", …" : ""})`)
          : "",
      ),
    ),
  );
}

/** One line per copied column: `a = b = c`, then `d = a + 1, e = a + 2`. */
function renderCopies(copies: Derived[]) {
  ui.copies.hidden = copies.length === 0;
  ui.copiesCount.textContent = `(${copies.length})`;
  const originals = [...new Set(copies.map((d) => d.copy_of as string))];
  const differ = (d: Derived) => (d.exception_rows.length ? ` (${d.matched_rows}/${d.checked_rows} rows)` : "");
  ui.copiesList.replaceChildren(
    ...originals.map((original) => {
      const group = copies.filter((d) => d.copy_of === original);
      const same = group.filter((d) => d.formula === original);
      const parts = same.length ? [[original, ...same.map((d) => d.column + differ(d))].join(" = ")] : [];
      for (const d of group.filter((d) => d.formula !== original)) parts.push(`${d.column} = ${d.formula}${differ(d)}`);
      return el("li", {}, el("code", {}, parts.join(", ")));
    }),
  );
}

function highlight(rows: number[]) {
  for (const r of rows) ui.preview.querySelector(`tr[data-row="${r}"]`)?.classList.add("bad");
}

/** A number for display. The engine sends a value it could not compute (a division by zero) as null. */
function fmt(x: number | null): string {
  if (x === null || !Number.isFinite(x)) return "no value";
  return Number.isInteger(x) ? String(x) : String(Number(x.toPrecision(8)));
}

/** [`fmt`] for a value of `column`: dates and times as the file writes them (14:15, 2024-03-01). */
/** Whether a column was read from dates, times or minutes and seconds. */
const CLOCK = /^(times as|dates|minutes and seconds)/;

function fmtIn(x: number | null, column: string): string {
  const readAs = state?.info.columns.find((c) => c.name === column)?.read_as;
  if (x === null || !Number.isFinite(x) || !CLOCK.test(readAs ?? "")) return fmt(x);
  return asRead(x, readAs);
}

/**
 * Why a row breaks the formula of `column`, if Regrex can tell. A wrong
 * digit or a rounding says nothing of a time, which is not written in
 * decimals: `5:42` for `5:24` is no typo of `5.7` for `5.4`.
 */
function diagnosisOf(x: ExceptionDetail, column: string): string | null {
  const d = x.diagnosis;
  if (!d) return null;
  const readAs = state?.info.columns.find((c) => c.name === column)?.read_as;
  if (CLOCK.test(readAs ?? "") && (d.kind === "typo" || d.kind === "rounding")) return null;
  return d.description;
}

const STATUS_TEXT: Record<Recheck["status"], string> = {
  holds: "Still holds",
  worse: "Holds on fewer rows",
  broken: "Broken",
  missing_columns: "Columns missing",
  not_checkable: "Not checked",
};

/** The formulas of a saved report, checked on the open file. */
/** The singular or the plural form of a verb, for a count. */
function verb(n: number, one: string, many: string): string {
  return n === 1 ? one : many;
}

function renderRechecked(r: RecheckReport) {
  const pct = (x: number | null) => (x === null ? "–" : `${Math.round(100 * x)} %`);
  const count = (s: Recheck["status"]) => r.checks.filter((c) => c.status === s).length;
  ui.recheckedTitle.textContent = `Formulas of ${r.report}`;
  const from = r.report_file ? `, found in ${r.report_file},` : "";
  ui.recheckedSummary.textContent =
    `${r.checks.length === 1 ? "The formula" : `The ${r.checks.length} formulas`} of the saved report${from} checked on this file as they were written, without searching: ` +
    `${count("holds")} still ${verb(count("holds"), "holds", "hold")}, ` +
    `${count("worse")} ${verb(count("worse"), "holds", "hold")} on fewer rows, ` +
    `${count("broken")} ${verb(count("broken"), "is", "are")} broken` +
    (count("missing_columns")
      ? `, ${count("missing_columns")} ${verb(count("missing_columns"), "uses", "use")} columns this file does not have`
      : "") +
    (count("not_checkable") ? `, ${count("not_checkable")} cannot be checked from ${verb(count("not_checkable"), "its", "their")} text` : "") +
    "." +
    (r.tolerance ? ` Rows match within ${100 * r.tolerance} % of their value, as in the report.` : "");
  // What needs a look first: broken, then fewer rows, then the rest.
  const order: Recheck["status"][] = ["broken", "worse", "holds", "missing_columns", "not_checkable"];
  const checks = [...r.checks].sort((a, b) => order.indexOf(a.status) - order.indexOf(b.status));
  ui.recheckedList.replaceChildren(
    ...checks.map((c) => {
      const item = el(
        "li",
        {},
        el("span", { class: `badge status-${c.status}` }, STATUS_TEXT[c.status]),
        " ",
        el("span", { class: "formula" }, `${c.column} = ${c.formula}`),
      );
      if (c.reason) {
        item.append(el("span", { class: "share" }, c.reason));
      } else if (c.match_ratio !== null) {
        item.append(el("span", { class: "share" }, `${pct(c.match_ratio)} of rows, was ${pct(c.match_ratio_before)}`));
      }
      const wrong = c.result?.exceptions ?? [];
      if (wrong.length) {
        const more = (c.result?.exception_rows.length ?? 0) - Math.min(wrong.length, 5);
        item.append(
          el(
            "ul",
            {},
            ...wrong.slice(0, 5).map((x) =>
              el(
                "li",
                {},
                `Row ${x.row}: ${fmt(x.actual)} instead of ${fmt(c.result ? toDecimals(x.expected, c.result) : x.expected)}` +
                  (x.diagnosis ? ` (${x.diagnosis.description})` : ""),
              ),
            ),
            ...(more > 0 ? [el("li", { class: "muted" }, `and ${more.toLocaleString()} more rows`)] : []),
          ),
        );
      }
      return item;
    }),
  );
  ui.rechecked.hidden = false;
  ui.rechecked.scrollIntoView({ behavior: "smooth", block: "start" });
}

function download() {
  if (!state) return;
  const report = {
    schema_version: 1,
    file: state.name,
    rows: state.info.rows,
    columns: state.info.columns.map((c) => c.name),
    skipped_columns: state.info.skipped,
    // The code of the "Copy as" menus is not part of the report.
    derived: state.derived.map(({ export: _code, ...d }) => d),
    near_misses: state.nearMisses,
    trends: state.trends ?? [],
    // Checking the report later uses the same tolerance.
    ...(settings.advanced.rel_tolerance > ADVANCED_DEFAULTS.rel_tolerance ? { tolerance: settings.advanced.rel_tolerance } : {}),
  };
  const blob = new Blob([JSON.stringify(report, null, 2)], { type: "application/json" });
  const a = el("a", { href: URL.createObjectURL(blob), download: `${state.name.replace(/\.[^.]+$/, "")}.regrex.json` });
  a.click();
  URL.revokeObjectURL(a.href);
}

/** The keys that paste, which on a Mac are ⌘V. */
const PASTE_KEY = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘V" : "Ctrl+V";

/** How to turn a file the page cannot read into one it can. */
const EXPORT_HINTS: Record<string, string> = {
  ".numbers": "In Numbers, choose File › Export To › CSV or Excel.",
  ".gsheet": "In Google Sheets, choose File › Download › CSV or Microsoft Excel.",
  ".xml": "Open it in your spreadsheet program and save it as CSV or Excel.",
  ".dbf": "Open it in your spreadsheet program and save it as CSV or Excel.",
  ".sav": "In SPSS, or with pandas (pd.read_spss), save it as CSV.",
  ".dta": "In Stata, or with pandas (pd.read_stata), save it as CSV.",
  ".rds": "In R, write.csv() saves it as CSV.",
  ".pdf": `Copy the table out of the PDF into a spreadsheet, or paste it here with ${PASTE_KEY}.`,
  ".docx": `Copy the table out of the document and paste it here with ${PASTE_KEY}.`,
  ".html": `Copy the table out of the page and paste it here with ${PASTE_KEY}.`,
};

/** Whether a file name has an extension the page cannot read (the list is the file input's `accept`). */
function unsupportedExtension(name: string): string | null {
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return null; // No extension: read it as CSV.
  const ext = name.slice(dot).toLowerCase();
  return ui.file.accept.split(",").includes(ext) ? null : ext;
}

async function readFile(file: File, second?: File) {
  for (const f of second ? [file, second] : [file]) {
    const ext = unsupportedExtension(f.name);
    if (ext) {
      const formats = [...document.querySelectorAll("#formats b")].map((b) => b.textContent).join(", ");
      const how = EXPORT_HINTS[ext] ? ` ${EXPORT_HINTS[ext]}` : "";
      showError(`Regrex cannot read ${ext} files. Supported formats: ${formats}.${how}`);
      return;
    }
  }
  applyExampleAdvanced(undefined);
  try {
    const first = await unpacked(file.name, await file.arrayBuffer());
    const other = second && (await unpacked(second.name, await second.arrayBuffer()));
    if (isReport(first.name, first.bytes)) {
      showError(
        `${first.name} is a report saved by Regrex, not a table. To check its formulas on a file, open the file, ` +
          "then under Two files or a saved report choose Check the formulas of a saved report.",
      );
      return;
    }
    await openFile(first.name, first.bytes, undefined, other);
  } catch (e) {
    showError(`Could not open ${file.name}: ${(e as Error).message}.`);
  }
}

/** Whether a JSON file is a report written by Download JSON or `regrex scan --json`. */
function isReport(name: string, bytes: ArrayBuffer): boolean {
  if (!name.toLowerCase().endsWith(".json") || bytes.byteLength > 50_000_000) return false;
  const start = new TextDecoder().decode(bytes.slice(0, 200)).trimStart();
  if (!start.startsWith("{") || !start.includes('"schema_version"')) return false;
  try {
    const json = JSON.parse(new TextDecoder().decode(bytes));
    return Array.isArray(json.derived) && "schema_version" in json;
  } catch {
    return false;
  }
}

/**
 * A file as it is, or for a ZIP archive the data file inside it (the
 * largest, when there are several).
 */
async function unpacked(name: string, bytes: ArrayBuffer): Promise<{ name: string; bytes: ArrayBuffer }> {
  if (!name.toLowerCase().endsWith(".zip")) return { name, bytes };
  const entries = zipEntries(bytes);
  const data = entries.filter((e) => !unsupportedExtension(e.name) && !e.name.toLowerCase().endsWith(".zip"));
  if (!data.length) {
    const has = entries.slice(0, 5).map((e) => e.name.split("/").pop()).join(", ");
    throw new Error(entries.length ? `it holds no data file, only ${has}${entries.length > 5 ? "…" : ""}` : "it is empty");
  }
  const chosen = data.reduce((a, b) => (b.size > a.size ? b : a));
  return { name: chosen.name.split("/").pop()!, bytes: await chosen.read() };
}

/** Files dropped on the page: one is opened, two are opened together, their rows matched. */
function dropped(files: FileList | undefined) {
  if (!files?.length) return;
  if (files.length > 2) {
    showError(`${files.length} files were dropped: drop one file, or two to match their rows.`);
    return;
  }
  void readFile(files[0], files[1]);
}

// Two files chosen together are opened together, as when dropped.
ui.file.addEventListener("change", () => dropped(ui.file.files ?? undefined));
ui.drop.addEventListener("keydown", (e) => {
  if (e.key === "Enter" || e.key === " ") ui.file.click();
});
for (const type of ["dragenter", "dragover"]) {
  ui.drop.addEventListener(type, (e) => {
    e.preventDefault();
    ui.drop.classList.add("over");
  });
}
for (const type of ["dragleave", "drop"]) {
  ui.drop.addEventListener(type, () => ui.drop.classList.remove("over"));
}
ui.drop.addEventListener("drop", (e) => {
  e.preventDefault();
  dropped((e as DragEvent).dataTransfer?.files);
});
// A file dropped anywhere else, such as on the table of the file already
// open, is opened too: the browser would otherwise leave the page to show it.
document.addEventListener("dragover", (e) => {
  if (e.dataTransfer?.types.includes("Files")) e.preventDefault();
});
document.addEventListener("drop", (e) => {
  if (e.defaultPrevented || !e.dataTransfer?.types.includes("Files")) return;
  e.preventDefault();
  dropped(e.dataTransfer.files);
});
async function fetchExample(file: string): Promise<ArrayBuffer> {
  const res = await fetch(`${import.meta.env.BASE_URL}examples/${file}`);
  if (!res.ok) throw new Error(`${file}: ${res.status} ${res.statusText}`);
  return res.arrayBuffer();
}
async function openExample(ex: Example) {
  // Measured data needs a tolerance: the example sets it, visibly, in the
  // advanced settings, for this example only.
  applyExampleAdvanced(ex.advanced);
  try {
    const [bytes, other] = await Promise.all([fetchExample(ex.file), ex.with ? fetchExample(ex.with) : undefined]);
    await openFile(ex.file, bytes, undefined, ex.with && other ? { name: ex.with, bytes: other } : undefined);
  } catch (e) {
    showError(`Could not open the example: ${(e as Error).message}`);
  }
}
const INVOICES = EXAMPLES.flatMap((g) => g.examples).find((e) => e.file === "invoices.csv")!;
ui.example.addEventListener("click", () => void openExample(INVOICES));
document.getElementById("examples")?.replaceChildren(
  ...EXAMPLES.map((g) =>
    el(
      "div",
      { class: "example-group" },
      el("h3", {}, g.title),
      el(
        "ul",
        {},
        ...g.examples.map((ex) => {
          const b = el(
            "button",
            { type: "button", class: "example" },
            el("b", {}, ex.title),
            el("span", { class: "finds" }, ex.finds),
            el("span", { class: "source" }, ex.slow ? `${ex.source} · about 10 s` : ex.source),
          );
          b.addEventListener("click", () => void openExample(ex));
          return el("li", {}, b);
        }),
      ),
    ),
  ),
);
// On a Mac, pasting is ⌘V.
if (PASTE_KEY === "⌘V") {
  for (const key of document.querySelectorAll(".paste-key")) key.textContent = PASTE_KEY;
}
// Cells copied from a spreadsheet arrive as tab-separated text.
document.addEventListener("paste", (e) => {
  if (e.target instanceof Element && e.target.closest("input, textarea, select, [contenteditable]")) return;
  const text = e.clipboardData?.getData("text/plain") ?? "";
  if (!text.trim()) return;
  e.preventDefault();
  applyExampleAdvanced(undefined);
  if (/^\s*https?:\/\/\S+\s*$/.test(text)) void openUrl(text.trim());
  else void openFile("pasted cells", new TextEncoder().encode(withHeader(text)).buffer as ArrayBuffer);
});

/**
 * The address of a file on GitHub's page for it, turned into the file
 * itself: `github.com/o/r/blob/main/a.csv` is `raw.githubusercontent.com/o/r/main/a.csv`.
 */
function rawUrl(url: string): string {
  const m = url.match(/^https:\/\/github\.com\/([^/]+\/[^/]+)\/blob\/(.+)$/);
  return m ? `https://raw.githubusercontent.com/${m[1]}/${m[2]}` : url;
}

/** Downloads a data file from a pasted link, or from `?url=` in the page's address, and opens it. */
async function openUrl(link: string) {
  const url = rawUrl(link);
  let name = "download.csv";
  try {
    name = decodeURIComponent(new URL(url).pathname.split("/").pop() || "") || name;
  } catch {
    showError(`This is not a link to a file: ${link}`);
    return;
  }
  const ext = unsupportedExtension(name);
  if (ext && ![".html", ".htm", ".php", ".aspx"].includes(ext)) {
    const formats = [...document.querySelectorAll("#formats b")].map((b) => b.textContent).join(", ");
    showError(`Regrex cannot read ${ext} files. Supported formats: ${formats}.`);
    return;
  }
  ui.reading.textContent = `Downloading ${name}…`;
  ui.reading.hidden = false;
  let bytes: ArrayBuffer;
  try {
    const res = await fetch(url);
    if (!res.ok) throw new Error(`the server answered ${res.status} ${res.statusText}`.trim());
    bytes = await res.arrayBuffer();
  } catch (e) {
    ui.reading.hidden = true;
    const why = e instanceof TypeError ? "the site does not let other pages download it" : (e as Error).message;
    showError(`Could not download ${name}: ${why}. Download the file and drop it here instead.`);
    return;
  }
  ui.reading.hidden = true;
  const start = new TextDecoder().decode(bytes.slice(0, 512)).trimStart().toLowerCase();
  if (start.startsWith("<!doctype html") || start.startsWith("<html")) {
    showError("This link is a web page, not a data file. Link to the file itself, such as the Raw button on GitHub.");
    return;
  }
  // A link without an extension, such as an export URL, is read as CSV.
  if (ext) name = name.replace(/\.[^.]+$/, ".csv");
  try {
    const file = await unpacked(name, bytes);
    await openFile(file.name, file.bytes);
  } catch (e) {
    showError(`Could not open ${name}: ${(e as Error).message}.`);
  }
}

/**
 * Pasted cells with numbers only, copied without their header row: the
 * columns are named as in the spreadsheet (A, B, C…), so the first row is
 * data and not names.
 */
function withHeader(text: string): string {
  const lines = text.replace(/\r\n?/g, "\n").replace(/\n+$/, "").split("\n");
  const first = lines[0].split("\t");
  const number = /^\s*[-+]?(\d+([.,]\d*)?|[.,]\d+)([eE][-+]?\d+)?\s*%?\s*$/;
  if (lines.length < 2 || !first.every((cell) => number.test(cell))) return text;
  const letters = (i: number): string => (i < 26 ? "" : letters(Math.floor(i / 26) - 1)) + String.fromCharCode(65 + (i % 26));
  return `${first.map((_, i) => letters(i)).join("\t")}\n${lines.join("\n")}\n`;
}
ui.sheet.addEventListener("change", async () => {
  if (!state) return;
  const chosen = ui.sheet.value;
  const shown = state.sheet ?? state.info.sheets[0];
  await openFile(state.name, state.bytes, chosen, state.other);
  // A sheet that cannot be read leaves the one shown, and the list says so:
  // a search would otherwise run on the sheet named in the list.
  if (state.sheet !== chosen && shown !== undefined) {
    ui.sheet.value = shown;
    const why = ui.error.textContent?.replace(/^Could not read [^:]*: /, "").replace("in this file", `in the sheet "${chosen}"`) ?? "";
    showError(`${why} The sheet "${shown}" is still shown.`);
  }
});
ui.scan.addEventListener("click", () => void scanAll());
ui.columnFilter.addEventListener("input", filterColumnPanel);
// With a filter, only the columns that match it.
ui.tickAll.addEventListener("click", () => setIgnored(filteredColumns(), false));
ui.untickAll.addEventListener("click", () => setIgnored(filteredColumns(), true));
ui.download.addEventListener("click", download);
ui.export.addEventListener("click", exportSuspects);

ui.operators.replaceChildren(
  ...OPERATORS.map((o) => el("label", {}, el("input", { type: "checkbox", value: o.id }), ` ${o.label}`)),
);
for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="profile"]')) {
  radio.addEventListener("change", () => updateSettings({ profile: radio.value as Profile }));
}
ui.operators.addEventListener("change", () => {
  const checked = [...ui.operators.querySelectorAll<HTMLInputElement>("input:checked")].map((b) => b.value);
  updateSettings({ operators: checked });
});
ui.reset.addEventListener("click", () => updateSettings(structuredClone(DEFAULTS)));
ui.stop.addEventListener("click", () => scanStop?.());

/** The parts of the page that Back hid, to show again on Forward. */
let hiddenByBack: HTMLElement[] = [];

/** Back to the start page, to open another file; a running search stops. */
function showStart() {
  abandonScan();
  hiddenByBack = [ui.data, ui.results, ui.suspicious, ui.rechecked].filter((part) => !part.hidden);
  for (const part of [ui.data, ui.progress, ui.results, ui.suspicious, ui.rechecked]) part.hidden = true;
  ui.start.hidden = false;
  ui.how.hidden = false;
  document.title = START_TITLE;
  showError(null);
  ui.file.value = "";
  window.scrollTo(0, 0);
  ui.drop.focus();
}
ui.another.addEventListener("click", () => {
  if (history.state?.view === "data") history.back();
  else showStart();
});
// "See them" and other links within the results scroll there without a new
// history entry, which Back would read as leaving the file (and the popstate
// of a #fragment would show the start page). Focus goes with them.
document.addEventListener("click", (e) => {
  const link = (e.target as Element | null)?.closest?.('a[href^="#"]');
  const target = link && document.getElementById(link.getAttribute("href")!.slice(1));
  if (!target) return;
  e.preventDefault();
  if (target instanceof HTMLDetailsElement) target.open = true;
  if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
  target.scrollIntoView({ block: "start" });
  target.focus({ preventScroll: true });
});
window.addEventListener("popstate", () => {
  if (history.state?.view === "data" && state) {
    ui.start.hidden = true;
    ui.how.hidden = true;
    ui.data.hidden = false;
    // Forward after Back brings the results back too.
    for (const part of hiddenByBack) part.hidden = false;
    setTitle(ui.results.hidden ? undefined : foundTitle());
  } else if (ui.start.hidden) showStart();
});
for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="source"]')) {
  radio.addEventListener("change", () => updateSettings({ source: radio.value as Source }));
}
ui.domain.addEventListener("change", () => updateSettings({ domain: ui.domain.value }));
ui.only.addEventListener("change", renderWideNote);
void engine.domains().then((domains) => {
  ui.domain.append(...domains.map((d) => el("option", { value: d.id, title: d.description }, d.name)));
  // A saved domain that no longer exists falls back to every domain.
  if (!domains.some((d) => d.id === settings.domain)) settings.domain = "";
  renderSettings();
});

ui.advancedFields.replaceChildren(
  ...ADVANCED.map((a) => {
    const id = `opt-${a.key}`;
    const select = el("select", { id, name: a.key, "aria-describedby": `${id}-help` });
    select.append(...a.choices.map((c) => el("option", { value: String(c.value) }, c.label)));
    select.addEventListener("change", () =>
      updateSettings({ advanced: { ...settings.advanced, [a.key]: Number(select.value) } }),
    );
    return el(
      "div",
      { class: "field" },
      el("label", { for: id }, a.label, select),
      el("p", { id: `${id}-help`, class: "hint muted" }, `${a.help} `, el("span", { class: "default" }, `Default: ${defaultLabel(a.key)}.`)),
    );
  }),
);
ui.ownForm.addEventListener("submit", (e) => {
  e.preventDefault();
  void checkOwnFormula();
});
renderSettings();

ui.addOther.addEventListener("click", () => ui.otherFile.click());
ui.otherFile.addEventListener("change", async () => {
  const file = ui.otherFile.files?.[0];
  ui.otherFile.value = "";
  if (!file || !state) return;
  await openFile(state.name, state.bytes, state.sheet, { name: file.name, bytes: await file.arrayBuffer() });
});
ui.checkSaved.addEventListener("click", () => ui.savedReport.click());
ui.savedReport.addEventListener("change", async () => {
  const file = ui.savedReport.files?.[0];
  ui.savedReport.value = "";
  if (!file || !state) return;
  showError(null);
  try {
    renderRechecked(await engine.checkReport(await file.text(), file.name));
  } catch (e) {
    showError(`Could not check ${file.name}: ${(e as Error).message}`);
  }
});
ui.removeOther.addEventListener("click", () => {
  if (state) void openFile(state.name, state.bytes, state.sheet);
});

ui.suspiciousMore.addEventListener("click", () => {
  suspectsShown += SUSPECTS_PAGE;
  renderSuspects();
});

// A link such as …/regrex/?url=https://…/data.csv opens that file.
const linkedFile = new URLSearchParams(location.search).get("url");
if (linkedFile) void openUrl(linkedFile);

// Without WebAssembly the engine cannot start: say so before a file is chosen.
if (typeof WebAssembly === "undefined") showError(NO_WASM);

/** `row 5`, `rows 2 and 5`, `rows 2, 5 and 9` or `rows 2, 5, 9…`. */
function rowList(rows: number[]): string {
  if (rows.length === 1) return `row ${rows[0]}`;
  if (rows.length > 3) return `rows ${rows.slice(0, 3).join(", ")}…`;
  return `rows ${rows.slice(0, -1).join(", ")} and ${rows[rows.length - 1]}`;
}

/** `a`, `a and b`, `a, b and c`. */
function andList(items: string[]): string {
  return items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}
