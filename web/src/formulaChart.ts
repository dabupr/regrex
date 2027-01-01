// The chart of a formula: what the file holds against what the formula
// gives, or along the order of the rows, coloured by formula or by category.
//
// The engine (in a worker) computes every row and thins them to a bounded
// number of points, so a file of 250,000 rows draws as fast as one of 100,
// and the page only paints a canvas. Dragging over the chart zooms in: the
// engine thins the rows of that window again, so detail comes back. Hovering
// (or the arrow keys) shows a row; the legend hides and shows groups.

import { asRead, axisLabels, ticksAs } from "./charts";
import type { ChartData, ChartItem, ChartMeta, Derived } from "./types";

type Window = [number, number, number, number];
/** Gets the points of a view, within a window when zoomed in. */
export type ChartSource = (item: ChartItem, view?: string, window?: Window) => Promise<ChartData>;

const STRIDE = 6;
const MARGIN = { left: 58, right: 14, top: 12, bottom: 42 };

/** The parts of a derived column the engine needs to draw it. */
export function chartItem(d: Derived): ChartItem {
  const extra = d as Derived & { rounding?: string | null };
  return {
    column: d.column,
    formula: d.formula,
    exception_rows: d.exception_rows,
    other: d.other ? { formula: d.other.formula, rows: d.other.rows } : null,
    more_formulas: (d.more_formulas ?? []).map((o) => ({ formula: o.formula, rows: o.rows })),
    rounding: extra.rounding ?? null,
    copy_of: d.copy_of ?? null,
    regime: d.regime
      ? {
          column: d.regime.column,
          pieces: d.regime.pieces.map((p) => ({ value: p.value, formula: p.formula, per_run: p.per_run })),
        }
      : null,
    between_rows: d.between_rows ?? false,
  };
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Record<string, string> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  node.append(...children);
  return node;
}

const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

/** Builds the chart of `d`; resolves once the first view is drawn. */
export async function formulaChart(
  d: Derived,
  source: ChartSource,
  readAs: (column: string) => string | null = () => null,
): Promise<HTMLElement> {
  // Dates and times are drawn as the file writes them (08:15, 2024-03-01),
  // not as the minutes or days they were read as.
  const yRead = readAs(d.column);
  const xRead = () => (data.meta.view === "formula" ? yRead : readAs(data.meta.along_label ?? ""));
  const expected = new Map((d.exceptions ?? []).map((x) => [x.row, x.expected]));
  const item = chartItem(d);
  let data = await source(item);
  let view = data.meta.view;
  /** Windows zoomed into, the last one shown. */
  const zooms: Window[] = [];
  const hidden = new Set<number>();
  let hideBroken = false;
  /** Index (in points) of the point shown in the tooltip. */
  let active = -1;

  const canvas = el("canvas", { class: "fchart-canvas", tabindex: "0", role: "img" });
  const tip = el("div", { class: "fchart-tip", role: "status" });
  tip.hidden = true;
  const brush = el("div", { class: "fchart-brush" });
  brush.hidden = true;
  const plot = el("div", { class: "fchart-plot" }, canvas, brush, tip);
  const status = el("span", { class: "fchart-status muted" });
  const reset = el("button", { type: "button", class: "fchart-reset" }, "Reset zoom");
  reset.hidden = true;
  const viewButtons = el("div", { class: "fchart-views", role: "group", "aria-label": "Chart" });
  const bar = el("div", { class: "fchart-bar" }, viewButtons, reset, status);
  const legend = el("ul", { class: "legend fchart-legend" });
  const notes = el("p", { class: "fchart-note muted" });
  const help = el(
    "p",
    { class: "fchart-help muted" },
    "Drag over the chart to zoom in. Hover a point, or focus the chart and use ← →, to see its row.",
  );
  const root = el("div", { class: "fchart" }, bar, plot, legend, notes, help);

  const css = (name: string) => getComputedStyle(root).getPropertyValue(name).trim() || "#888";
  /** The CSS variable of a group's colour: the canvas reads its value, the legend uses it as is. */
  const groupVar = (g: number, meta: ChartMeta) => {
    if (meta.groups[g]?.kind === "none") return "--muted";
    if (meta.groups.length === 1) return "--accent";
    return `--c${g % 10}`;
  };
  const groupColor = (g: number, meta: ChartMeta) => css(groupVar(g, meta));

  /** The part shown, padded a little; the same scale on both axes for the file against the formula. */
  const domain = (meta: ChartMeta): Window => {
    const w = meta.window ?? meta.bounds ?? [0, 1, 0, 1];
    if (zooms.length) return w;
    let [x0, x1, y0, y1] = w;
    if (meta.view === "formula") {
      const lo = Math.min(x0, y0), hi = Math.max(x1, y1);
      [x0, x1, y0, y1] = [lo, hi, lo, hi];
    }
    const pad = (a: number, b: number): [number, number] => {
      if (!(b > a)) return [a - 1, b + 1];
      const p = (b - a) * 0.04;
      return [a - p, b + p];
    };
    return [...pad(x0, x1), ...pad(y0, y1)] as Window;
  };

  let size = { w: 0, h: 0 };
  let scale = { sx: (v: number) => v, sy: (v: number) => v, ix: (p: number) => p, iy: (p: number) => p };

  const visible = (i: number) => {
    const p = data.points;
    const broken = p[i * STRIDE + 4] === 1;
    return broken ? !hideBroken && !hidden.has(p[i * STRIDE + 3]) : !hidden.has(p[i * STRIDE + 3]);
  };

  function draw() {
    const meta = data.meta;
    const width = Math.max(260, Math.min(720, plot.clientWidth || 420));
    const height = Math.round(Math.min(380, Math.max(220, width * 0.66)));
    const dpr = window.devicePixelRatio || 1;
    if (size.w !== width || size.h !== height || canvas.width !== Math.round(width * dpr)) {
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
      canvas.style.width = `${width}px`;
      canvas.style.height = `${height}px`;
      size = { w: width, h: height };
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);
    const [x0, x1, y0, y1] = domain(meta);
    const font = getComputedStyle(root).fontFamily || "sans-serif";
    ctx.font = `11px ${font}`;
    // The labels of the y axis, as wide as they need (00:02:45).
    const yTicks = ticksAs(y0, y1, 5, yRead);
    const yLabels = axisLabels(yTicks, yRead);
    const widest = Math.max(0, ...yLabels.map((l) => ctx.measureText(l).width));
    const M = { ...MARGIN, left: Math.max(MARGIN.left, Math.ceil(widest) + 28) };
    const pw = width - M.left - M.right, ph = height - M.top - M.bottom;
    const sx = (v: number) => M.left + ((v - x0) / (x1 - x0 || 1)) * pw;
    const sy = (v: number) => M.top + ph - ((v - y0) / (y1 - y0 || 1)) * ph;
    scale = {
      sx,
      sy,
      ix: (p: number) => x0 + ((p - M.left) / pw) * (x1 - x0),
      iy: (p: number) => y0 + ((M.top + ph - p) / ph) * (y1 - y0),
    };
    // Grid and ticks.
    ctx.strokeStyle = css("--border");
    ctx.lineWidth = 1;
    ctx.fillStyle = css("--muted");
    ctx.font = `11px ${font}`;
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    yTicks.forEach((t, i) => {
      const y = Math.round(sy(t)) + 0.5;
      ctx.beginPath();
      ctx.moveTo(M.left, y);
      ctx.lineTo(width - M.right, y);
      ctx.stroke();
      ctx.fillText(yLabels[i], M.left - 6, y);
    });
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    const xr = xRead();
    const xTicks = ticksAs(x0, x1, Math.max(3, Math.floor(pw / (xr ? 110 : 80))), xr);
    const xLabels = axisLabels(xTicks, xr);
    xTicks.forEach((t, i) => {
      const x = Math.round(sx(t)) + 0.5;
      ctx.beginPath();
      ctx.moveTo(x, M.top);
      ctx.lineTo(x, M.top + ph);
      ctx.stroke();
      ctx.fillText(xLabels[i], x, M.top + ph + 6);
    });
    ctx.font = `12px ${font}`;
    ctx.fillText(meta.x_label, M.left + pw / 2, height - 16);
    ctx.save();
    ctx.translate(12, M.top + ph / 2);
    ctx.rotate(-Math.PI / 2);
    ctx.textBaseline = "middle";
    ctx.fillText(meta.y_label, 0, 0);
    ctx.restore();

    ctx.save();
    ctx.beginPath();
    ctx.rect(M.left, M.top, pw, ph);
    ctx.clip();
    // Rows on the diagonal follow their formula.
    if (meta.view === "formula") {
      const lo = Math.max(x0, y0), hi = Math.min(x1, y1);
      if (hi > lo) {
        ctx.strokeStyle = css("--muted");
        ctx.lineWidth = 1.5;
        ctx.setLineDash([4, 4]);
        ctx.beginPath();
        ctx.moveTo(sx(lo), sy(lo));
        ctx.lineTo(sx(hi), sy(hi));
        ctx.stroke();
        ctx.setLineDash([]);
      }
    }
    // Points that follow, then the broken ones on top. Colours are read once per draw.
    const colors = meta.groups.map((_, g) => groupColor(g, meta));
    const p = data.points;
    const n = p.length / STRIDE;
    ctx.globalAlpha = 0.7;
    for (let i = 0; i < n; i++) {
      if (p[i * STRIDE + 4] === 1 || !visible(i)) continue;
      const c = p[i * STRIDE + 5];
      const r = c > 1 ? Math.min(3.6, 2 + 0.7 * Math.log10(c)) : 2.2;
      ctx.fillStyle = colors[p[i * STRIDE + 3]];
      ctx.beginPath();
      ctx.arc(sx(p[i * STRIDE]), sy(p[i * STRIDE + 1]), r, 0, 2 * Math.PI);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
    const warn = css("--warn"), surface = css("--surface");
    ctx.lineWidth = 1.5;
    for (let i = 0; i < n; i++) {
      if (p[i * STRIDE + 4] !== 1 || !visible(i)) continue;
      const x = sx(p[i * STRIDE]), y = sy(p[i * STRIDE + 1]);
      ctx.fillStyle = warn;
      ctx.strokeStyle = surface;
      ctx.beginPath();
      ctx.arc(x, y, 4.2, 0, 2 * Math.PI);
      ctx.fill();
      ctx.stroke();
      // A ring in the colour of its group.
      if (meta.groups.length > 1) {
        ctx.strokeStyle = colors[p[i * STRIDE + 3]];
        ctx.beginPath();
        ctx.arc(x, y, 6, 0, 2 * Math.PI);
        ctx.stroke();
      }
    }
    if (active >= 0 && active < n) {
      ctx.strokeStyle = css("--text");
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(sx(p[active * STRIDE]), sy(p[active * STRIDE + 1]), 7.5, 0, 2 * Math.PI);
      ctx.stroke();
    }
    ctx.restore();
  }

  function describe() {
    const meta = data.meta;
    const p = data.points;
    const n = p.length / STRIDE;
    let broken = 0;
    const rows: number[] = [];
    for (let i = 0; i < n; i++) {
      if (p[i * STRIDE + 4] === 1) {
        broken++;
        if (rows.length < 50) rows.push(p[i * STRIDE + 2]);
      }
    }
    canvas.dataset.view = meta.view;
    canvas.dataset.points = String(n);
    canvas.dataset.broken = String(broken);
    canvas.dataset.brokenRows = rows.join(",");
    canvas.dataset.groups = String(meta.groups.length);
    const what = meta.view === "formula" ? `${meta.y_label} against what the formula gives` : `${meta.y_label} along ${meta.x_label}`;
    canvas.setAttribute(
      "aria-label",
      `Chart of ${what}: ${count(meta.rows, "row")}, ${count(broken, "row")} breaking the formula drawn.`,
    );
    status.textContent = meta.thinned
      ? `${count(meta.in_window, "row")} as ${count(meta.points, "point")}`
      : count(meta.in_window, "row");
    if (meta.thinned) status.title = "Nearby rows that follow the formula are drawn as one point (larger when it stands for more rows). Rows that break it are all drawn.";
    reset.hidden = zooms.length === 0;

    // The views: the file against the formula when it gives values, and
    // along the order of the rows.
    viewButtons.replaceChildren();
    const views: ["formula" | "along", string][] = [];
    if (meta.has_prediction) views.push(["formula", "File vs formula"]);
    views.push(["along", meta.along_label && meta.along_label !== "row" ? `Along ${meta.along_label}` : "Along the rows"]);
    if (views.length > 1) {
      for (const [v, label] of views) {
        const b = el("button", { type: "button", "aria-pressed": String(v === meta.view) }, label);
        b.addEventListener("click", () => {
          if (v === view) return;
          view = v;
          zooms.length = 0;
          void refresh();
        });
        viewButtons.append(b);
      }
    }

    legend.replaceChildren();
    const toggle = (label: string, color: string, on: boolean, flip: () => void, extra = "") => {
      const sw = el("span", { class: "swatch" });
      sw.style.background = color;
      const b = el("button", { type: "button", class: "fchart-key", "aria-pressed": String(on) }, sw, label);
      if (extra) b.append(el("span", { class: "muted" }, ` ${extra}`));
      b.addEventListener("click", () => {
        flip();
        active = -1;
        tip.hidden = true;
        describe();
        draw();
      });
      return el("li", {}, b);
    };
    meta.groups.forEach((g, i) => {
      if (g.rows === 0) return;
      const label = meta.groups.length === 1 ? "follows the formula" : g.label;
      legend.append(
        toggle(label, `var(${groupVar(i, meta)})`, !hidden.has(i), () => (hidden.has(i) ? hidden.delete(i) : hidden.add(i)), count(g.rows - g.broken, "row")),
      );
    });
    const totalBroken = meta.groups.reduce((a, g) => a + g.broken, 0);
    if (totalBroken > 0) {
      legend.append(toggle("breaks the formula", "var(--warn)", !hideBroken, () => (hideBroken = !hideBroken), count(totalBroken, "row")));
    }

    const lines: string[] = [];
    if (meta.view === "formula" && meta.not_plotted > 0) {
      lines.push(
        `${count(meta.not_plotted, "row")} not drawn here: the formula gives no value of their own (they follow from the previous row, or their category has no formula). "Along" shows every row.`,
      );
    }
    if (meta.view === "along") lines.push("The value of each row in the file, in the order of the rows.");
    notes.textContent = lines.join(" ");
    notes.hidden = lines.length === 0;
  }

  async function refresh() {
    status.textContent = "Drawing…";
    try {
      data = await source(item, view, zooms.at(-1));
      view = data.meta.view;
    } catch (e) {
      status.textContent = `Could not draw: ${(e as Error).message}`;
      return;
    }
    active = -1;
    tip.hidden = true;
    describe();
    draw();
  }

  /** The nearest visible point to (px, py) on the canvas, within `max` pixels. */
  function nearest(px: number, py: number, max = 12): number {
    const p = data.points;
    const n = p.length / STRIDE;
    let best = -1, bestD = max * max;
    for (let i = 0; i < n; i++) {
      if (!visible(i)) continue;
      const dx = scale.sx(p[i * STRIDE]) - px, dy = scale.sy(p[i * STRIDE + 1]) - py;
      const dd = dx * dx + dy * dy - (p[i * STRIDE + 4] === 1 ? 4 : 0);
      if (dd < bestD) {
        bestD = dd;
        best = i;
      }
    }
    return best;
  }

  function show(i: number) {
    active = i;
    draw();
    if (i < 0) {
      tip.hidden = true;
      return;
    }
    const meta = data.meta;
    const p = data.points;
    const [x, y, row, g, broken, c] = Array.from(p.subarray(i * STRIDE, i * STRIDE + STRIDE));
    const group = meta.groups[g];
    tip.replaceChildren(
      el("strong", {}, `Row ${row.toLocaleString()}`),
      el("br"),
      `In the file: ${asRead(y, yRead)}`,
      el("br"),
      meta.view === "formula" ? `Formula gives: ${asRead(x, yRead)}` : `${meta.x_label}: ${asRead(x, xRead())}`,
    );
    if (meta.groups.length > 1 && group) tip.append(el("br"), el("span", { class: "muted" }, group.label));
    // Along the rows, the formula's value is not on the chart: for a row that
    // breaks the formula, say what it gives.
    const gives = meta.view !== "formula" && broken === 1 ? expected.get(row) : undefined;
    if (gives !== undefined && gives !== null) tip.append(el("br"), `Formula gives: ${asRead(gives, yRead)}`);
    if (broken === 1) tip.append(el("br"), el("span", { class: "fchart-bad" }, "Breaks the formula"));
    if (c > 1) tip.append(el("br"), el("span", { class: "muted" }, `and ${count(c - 1, "nearby row")} like it`));
    tip.hidden = false;
    const left = scale.sx(x), top = scale.sy(y);
    const right = left > size.w * 0.6;
    tip.style.left = right ? "" : `${left + 12}px`;
    tip.style.right = right ? `${size.w - left + 12}px` : "";
    tip.style.top = `${Math.max(0, top - 12)}px`;
  }

  // Hover and drag to zoom.
  let drag: { x: number; y: number } | null = null;
  let frame = 0;
  const local = (e: PointerEvent) => {
    const r = canvas.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  };
  canvas.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    drag = local(e);
    canvas.setPointerCapture(e.pointerId);
  });
  canvas.addEventListener("pointermove", (e) => {
    const at = local(e);
    if (drag) {
      const [l, t] = [Math.min(drag.x, at.x), Math.min(drag.y, at.y)];
      if (Math.abs(at.x - drag.x) + Math.abs(at.y - drag.y) > 6) {
        brush.hidden = false;
        brush.style.left = `${l}px`;
        brush.style.top = `${t}px`;
        brush.style.width = `${Math.abs(at.x - drag.x)}px`;
        brush.style.height = `${Math.abs(at.y - drag.y)}px`;
      }
      return;
    }
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      const i = nearest(at.x, at.y);
      if (i !== active) show(i);
    });
  });
  canvas.addEventListener("pointerup", (e) => {
    const start = drag;
    drag = null;
    brush.hidden = true;
    if (!start) return;
    const end = local(e);
    if (Math.abs(end.x - start.x) < 8 || Math.abs(end.y - start.y) < 8) {
      show(nearest(end.x, end.y, 16));
      return;
    }
    const xs = [scale.ix(start.x), scale.ix(end.x)].sort((a, b) => a - b);
    const ys = [scale.iy(start.y), scale.iy(end.y)].sort((a, b) => a - b);
    zooms.push([xs[0], xs[1], ys[0], ys[1]]);
    void refresh();
  });
  canvas.addEventListener("pointerleave", () => {
    if (!drag && active >= 0) show(-1);
  });
  canvas.addEventListener("dblclick", () => {
    if (!zooms.length) return;
    zooms.pop();
    void refresh();
  });
  reset.addEventListener("click", () => {
    zooms.length = 0;
    void refresh();
  });
  // The arrow keys step through the rows that break the formula (or all points).
  canvas.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      show(-1);
      return;
    }
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    e.preventDefault();
    const p = data.points;
    const n = p.length / STRIDE;
    const all = Array.from({ length: n }, (_, i) => i).filter(visible);
    const broken = all.filter((i) => p[i * STRIDE + 4] === 1);
    const list = (broken.length ? broken : all).sort((a, b) => p[a * STRIDE + 2] - p[b * STRIDE + 2]);
    if (!list.length) return;
    const at = list.indexOf(active);
    const next = e.key === "ArrowRight" ? (at + 1) % list.length : (at - 1 + list.length) % list.length;
    show(list[at < 0 ? 0 : next]);
  });

  // Redraw on resize and when the theme changes.
  new ResizeObserver(() => draw()).observe(plot);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    describe();
    draw();
  });

  describe();
  requestAnimationFrame(() => draw());
  return root;
}
