import { columnColor } from "./colors";
// Small SVG charts for the results: how the columns depend on each other
// (the chart of each formula is in formulaChart.ts). Colours come from
// CSS classes, so it follows the light and dark themes.

import type { Derived } from "./types";

const SVG = "http://www.w3.org/2000/svg";

function svg<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs: Record<string, string | number> = {},
  ...children: (Node | string)[]
): SVGElementTagNameMap[K] {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
  node.append(...children);
  return node;
}

/** A tooltip shown on hover (and read by screen readers). */
const title = (text: string) => svg("title", {}, text);

/** Short number for axes and tooltips. */
export function short(x: number | null): string {
  if (x === null || !Number.isFinite(x)) return "–";
  if (x === 0) return "0";
  const a = Math.abs(x);
  if (a >= 1e6 || a < 1e-3) return x.toExponential(2).replace(/\.?0+e/, "e");
  return String(Number(x.toPrecision(a >= 1000 ? 6 : 4)));
}

/** How a column of dates or times was read as numbers (its `read_as`). */
const TIMES = "times as minutes";
const DATES = "dates as days since 1970-01-01";
const DATE_TIMES = "dates and times as minutes since 1970-01-01";
const MIN_SEC = "minutes and seconds as minutes";

const pad = (n: number) => String(n).padStart(2, "0");

/**
 * `x` written as the file writes the column: `08:15` for times read as
 * minutes, `2024-03-01` for dates read as days since 1970, and a date with
 * its time for both. Other columns as [`short`].
 */
export function asRead(x: number | null, readAs: string | null | undefined, seconds = false): string {
  if (x === null || !Number.isFinite(x)) return "–";
  if (readAs === TIMES) {
    const sign = x < 0 ? "-" : "";
    if (seconds || Math.abs(x - Math.round(x)) > 1e-9) {
      // Seconds, to the millisecond: 2.786 minutes is 00:02:47.12.
      const ms = Math.round(Math.abs(x) * 60_000);
      const minutes = Math.floor(ms / 60_000);
      const seconds = ((ms % 60_000) / 1000).toFixed(3).replace(/\.?0+$/, "").padStart(2, "0");
      return `${sign}${pad(Math.floor(minutes / 60))}:${pad(minutes % 60)}:${seconds}`;
    }
    const m = Math.round(Math.abs(x));
    return `${sign}${pad(Math.floor(m / 60))}:${pad(m % 60)}`;
  }
  if (readAs === MIN_SEC) {
    // A pace or a lap: 5.47 minutes is 5:28.
    const s = Math.round(Math.abs(x) * 60);
    return `${x < 0 ? "-" : ""}${Math.floor(s / 60)}:${pad(s % 60)}`;
  }
  if (readAs === DATES || readAs === DATE_TIMES) {
    const ms = readAs === DATES ? Math.round(x) * 86_400_000 : Math.round(x) * 60_000;
    const iso = new Date(ms).toISOString();
    if (readAs === DATES) return iso.slice(0, 10);
    return iso.slice(11, 16) === "00:00" ? iso.slice(0, 10) : `${iso.slice(0, 10)} ${iso.slice(11, 16)}`;
  }
  return short(x);
}

/** The labels of an axis: every time with its seconds when one has them, so they read alike. */
export function axisLabels(values: number[], readAs: string | null | undefined): string[] {
  const seconds = readAs === TIMES && values.some((v) => Math.abs(v - Math.round(v)) > 1e-9);
  return values.map((v) => asRead(v, readAs, seconds));
}

/**
 * [`ticks`] for a column read as `readAs`: whole quarters, hours or days for
 * times, and whole days, weeks, months (30 days) or years for dates, so the
 * labels read as round times and dates.
 */
export function ticksAs(lo: number, hi: number, count: number, readAs: string | null | undefined): number[] {
  const minutes = readAs === TIMES || readAs === DATE_TIMES;
  if (!minutes && readAs !== DATES) return ticks(lo, hi, count);
  if (!(hi > lo)) return [lo];
  const steps = minutes
    ? [0.001 / 60, 0.01 / 60, 0.1 / 60, 1 / 60, 5 / 60, 10 / 60, 15 / 60, 0.5, 1, 5, 10, 15, 30, 60, 120, 180, 360, 720, 1440, 2880, 10080, 43200, 525600]
    : [1, 2, 7, 14, 30, 91, 182, 365, 730, 1826, 3652];
  const raw = (hi - lo) / count;
  const step = steps.find((s) => s >= raw);
  if (step === undefined) return ticks(lo, hi, count);
  const out: number[] = [];
  for (let i = Math.ceil(lo / step - 1e-9); i * step <= hi + step * 1e-9; i++) out.push(i * step);
  return out;
}

/** About `count` round tick values covering [lo, hi]. */
export function ticks(lo: number, hi: number, count: number): number[] {
  if (!(hi > lo)) return [lo];
  const raw = (hi - lo) / count;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? raw;
  const out: number[] = [];
  for (let t = Math.ceil(lo / step) * step; t <= hi + step * 1e-9; t += step) out.push(Number(t.toPrecision(12)));
  return out;
}

/**
 * Columns as boxes and arrows from each input to each column computed from
 * it, left to right. Columns that depend on each other (net = total - vat and
 * total = net + vat) are placed once; the arrow that goes back is drawn as an
 * arc. Hovering a computed column shows its formula.
 */
export function dependencyGraph(derived: Derived[]): SVGSVGElement | null {
  if (derived.length === 0) return null;
  const byColumn = new Map(derived.map((d) => [d.column, d]));
  const names: string[] = [];
  for (const d of derived) for (const n of [...d.inputs, d.column]) if (!names.includes(n)) names.push(n);

  // Two columns computed from each other (net = total - vat, total = net + vat)
  // get one arrow with two heads, and do not push each other to the right.
  const uses = (a: string, b: string) => byColumn.get(a)?.inputs.includes(b) ?? false;
  const mutual = (a: string, b: string) => uses(a, b) && uses(b, a);
  // Longest path from the plain columns, ignoring arrows that close a loop.
  const level = new Map<string, number>();
  const visiting = new Set<string>();
  const levelOf = (n: string): number => {
    const known = level.get(n);
    if (known !== undefined) return known;
    const d = byColumn.get(n);
    if (!d) return level.set(n, 0), 0;
    visiting.add(n);
    let l = 0;
    for (const i of d.inputs) if (!visiting.has(i) && !mutual(n, i)) l = Math.max(l, levelOf(i) + 1);
    visiting.delete(n);
    level.set(n, l);
    return l;
  };
  names.forEach(levelOf);
  const columns: string[][] = [];
  for (const n of names) (columns[level.get(n)!] ??= []).push(n);
  // Fewer crossings: order each column by the mean position of the columns
  // it is connected to, sweeping right then left a few times.
  const neighbours = new Map<string, string[]>(names.map((n) => [n, []]));
  for (const d of derived) {
    for (const i of d.inputs) {
      neighbours.get(d.column)!.push(i);
      neighbours.get(i)!.push(d.column);
    }
  }
  const rank = new Map<string, number>();
  const reindex = () => columns.forEach((col) => col.forEach((n, i) => rank.set(n, i - (col.length - 1) / 2)));
  reindex();
  for (let sweep = 0; sweep < 4; sweep++) {
    const order = sweep % 2 === 0 ? columns : [...columns].reverse();
    for (const col of order) {
      const centre = (n: string) => {
        const ns = neighbours.get(n)!;
        return ns.length ? ns.reduce((a, m) => a + rank.get(m)!, 0) / ns.length : rank.get(n)!;
      };
      col.sort((a, b) => centre(a) - centre(b));
      reindex();
    }
  }

  const BW = 120, BH = 30, GX = 64, GY = 34, P = 16;
  const tallest = Math.max(...columns.map((c) => c.length));
  const W = P * 2 + columns.length * BW + (columns.length - 1) * GX;
  const boxesBottom = P + tallest * BH + (tallest - 1) * GY;
  const back = derived.flatMap((d) =>
    d.inputs.filter((i) => level.get(i)! >= level.get(d.column)! && !mutual(d.column, i)).map((i) => [i, d.column]),
  );
  // Arcs above the boxes (edges that skip a column) and below (edges that go back).
  const TOP = derived.some((d) => d.inputs.some((i) => level.get(d.column)! - level.get(i)! > 1)) ? 28 : 0;
  const H = boxesBottom + P + TOP + (back.length ? 18 + back.length * 12 : 0);
  const pos = new Map<string, { x: number; y: number }>();
  columns.forEach((col, ci) => {
    const offset = ((tallest - col.length) * (BH + GY)) / 2;
    col.forEach((n, ri) => pos.set(n, { x: P + ci * (BW + GX), y: P + TOP + offset + ri * (BH + GY) }));
  });

  const graph = svg("svg", {
    viewBox: `0 0 ${W} ${H}`,
    width: W,
    // On a phone it shrinks to fit, down to 60 % of its size (smaller text
    // would be hard to read); a wider graph then scrolls sideways.
    style: `min-width: ${Math.round(0.6 * W)}px`,
    class: "chart graph",
    role: "img",
    "aria-label": `How the columns depend on each other: ${derived.map((d) => `${d.column} = ${d.formula}`).join("; ")}`,
  });
  graph.append(
    svg(
      "defs",
      {},
      svg("marker", { id: "arrow", viewBox: "0 0 10 10", refX: 9, refY: 5, markerWidth: 7, markerHeight: 7, orient: "auto-start-reverse" },
        svg("path", { d: "M 0 0 L 10 5 L 0 10 z", class: "arrow-head" })),
    ),
  );
  let backIndex = 0;
  const top = P + TOP;
  for (const d of derived) {
    const to = pos.get(d.column)!;
    for (const input of d.inputs) {
      const from = pos.get(input)!;
      const span = level.get(d.column)! - level.get(input)!;
      const both = mutual(d.column, input);
      // A two-headed arrow is drawn once, from the left (or upper) column.
      if (both && (span < 0 || (span === 0 && from.y > to.y))) continue;
      let path: string;
      if (both && span === 0) {
        // Same column: straight down when next to each other, else an arc on the right.
        const x = from.x + BW / 2;
        if (Math.abs(to.y - from.y) <= BH + GY + 1) {
          path = `M ${x} ${from.y + BH + 2} L ${x} ${to.y - 2}`;
        } else {
          const right = from.x + BW + 18;
          path = `M ${from.x + BW + 2} ${from.y + BH / 2} C ${right} ${from.y + BH / 2}, ${right} ${to.y + BH / 2}, ${to.x + BW + 2} ${to.y + BH / 2}`;
        }
      } else if (span === 1) {
        const x1 = from.x + BW + (both ? 2 : 0), y1 = from.y + BH / 2, x2 = to.x - 2, y2 = to.y + BH / 2;
        const mx = (x1 + x2) / 2;
        path = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
      } else if (span > 1) {
        // Skips a column: an arc over the boxes, into the top of the target.
        // It leaves from the right side, so it rises in the gap between columns.
        const x1 = from.x + BW, y1 = from.y + BH / 2, x2 = to.x + BW / 2 - 6, y2 = to.y - 2;
        const lift = top - TOP + 4;
        path = `M ${x1} ${y1} C ${x1 + GX / 2} ${lift}, ${x2} ${lift}, ${x2} ${y2}`;
      } else {
        // Back to an earlier (or the same) column: an arc under the boxes.
        const x1 = from.x + BW / 2 + 6, y1 = from.y + BH, x2 = to.x + BW / 2 - 6, y2 = to.y + BH + 2;
        const dip = boxesBottom + TOP + 14 + backIndex++ * 12;
        path = `M ${x1} ${y1} C ${x1} ${dip}, ${x2} ${dip}, ${x2} ${y2}`;
      }
      const tip = both
        ? `${input} and ${d.column} can each be computed from the other: ${d.column} = ${d.formula}, ${input} = ${byColumn.get(input)!.formula}`
        : `${input} is used in ${d.column} = ${d.formula}`;
      const attrs: Record<string, string> = { d: path, class: both ? "edge both" : "edge", "marker-end": "url(#arrow)", "data-from": input, "data-to": d.column };
      if (both) attrs["marker-start"] = "url(#arrow)";
      graph.append(svg("path", attrs, title(tip)));
    }
  }
  for (const [n, p] of pos) {
    const d = byColumn.get(n);
    const label = n.length > 16 ? `${n.slice(0, 15)}…` : n;
    graph.append(
      svg(
        "g",
        { class: d ? "node derived" : "node", "data-column": n, style: `--col: ${columnColor(n)}` },
        svg("rect", { x: p.x, y: p.y, width: BW, height: BH, rx: 6 }),
        svg("text", { x: p.x + BW / 2, y: p.y + BH / 2 + 4, "text-anchor": "middle" }, label),
        title(d ? `${n} = ${d.formula}` : `${n}: used by other columns`),
      ),
    );
  }
  return graph;
}
