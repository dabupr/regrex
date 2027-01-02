// The "Library" page: every formula Regrex recognises, with search and a
// domain filter. Runs the WebAssembly engine on the main thread, since
// listing the library is quick.

import init, { library } from "./wasm/regrex_wasm.js";
import type { Library, LibraryFormula, LibraryQuantity } from "./types";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const ui = {
  q: $<HTMLInputElement>("q"),
  domain: $<HTMLSelectElement>("domain"),
  count: $("count"),
  list: $("list"),
};

/** Creates an element. Text is always set with textContent. */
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

/** Lowercase and without accents, so "fisica" finds "física". */
function fold(s: string): string {
  return s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
}

/** A formula without spaces, `*`, `^` and brackets: "E = m * c^2" is "e=mc2". */
function compact(s: string): string {
  return fold(s).replace(/[\s*^·×()]/g, "");
}

function quantity(q: LibraryQuantity): HTMLElement {
  const unit = q.unit && q.unit !== "1" ? el("span", { class: "muted" }, ` (${q.unit})`) : "";
  return el("li", {}, el("code", {}, q.symbol), ` ${q.name}`, unit);
}

function card(f: LibraryFormula, domainName: string): HTMLElement {
  const source = f.source_url
    ? el("a", { href: f.source_url, rel: "noopener", target: "_blank" }, f.source_title)
    : el("span", {}, f.source_title);
  return el(
    "article",
    { class: "card lib-card", id: f.id, tabindex: "-1" },
    el("h2", {}, f.name),
    el("p", { class: "muted" }, domainName, f.tags.length ? ` · ${f.tags.join(", ")}` : ""),
    el("p", { class: "formula" }, `${f.output.symbol} = ${f.expression}`),
    f.description ? el("p", {}, f.description) : "",
    el("ul", { class: "vars" }, quantity(f.output), ...f.variables.map(quantity)),
    el("p", { class: "muted" }, "Source: ", source),
  );
}

/** Formulas shown at first, and added by each "Show more". */
const PAGE = 50;

async function main() {
  await init();
  const lib = JSON.parse(library()) as Library;
  const domains = new Map(lib.domains.map((d) => [d.id, d.name]));
  ui.domain.append(...lib.domains.map((d) => el("option", { value: d.id }, d.name)));
  const words = (s: string) => fold(s).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  // Words of a search: "100km" is "100 km", and everyday names find the
  // library's own word ("mortgage" finds the loan formulas).
  const SAME: Record<string, string> = {
    mortgage: "loan",
    petrol: "fuel",
    gasoline: "fuel",
    // Spanish and Catalan words for everyday formulas.
    iva: "vat",
    descuento: "discount",
    descompte: "discount",
    interes: "interest",
    compost: "compound",
    compuesto: "compound",
    prestamo: "loan",
    prestec: "loan",
    hipoteca: "loan",
    cuota: "payment",
    quota: "payment",
    precio: "price",
    preu: "price",
    impuesto: "tax",
    impost: "tax",
    beneficio: "profit",
    benefici: "profit",
    margen: "margin",
    marge: "margin",
    velocidad: "speed",
    velocitat: "speed",
    distancia: "distance",
    consumo: "consumption",
    consum: "consumption",
    combustible: "fuel",
    salario: "salary",
    sueldo: "salary",
    sou: "salary",
    propina: "tip",
    edad: "age",
    edat: "age",
    peso: "weight",
    pes: "weight",
    altura: "height",
    alcada: "height",
  };
  const searched = (s: string) =>
    words(s.replace(/(\p{L})(\p{N})|(\p{N})(\p{L})/gu, "$1$3 $2$4")).map((w) => SAME[w] ?? w);
  const cards = lib.formulas.map((f, order) => {
    const name = words(f.name);
    const all = new Set(
      words([f.id, f.name, f.description ?? "", f.expression, f.domain, f.source_title, ...f.tags, f.output.name, ...f.variables.map((v) => v.name)].join(" ")),
    );
    // "bmi" finds "Body mass index": the initials of the name, before any parenthesis.
    const initials = words(f.name.split("(")[0]).map((w) => w[0]).join("");
    const formula = compact(`${f.output.symbol}=${f.expression}`);
    // A card is only built once it is shown: a thousand at once take seconds on a phone.
    let node: HTMLElement | undefined;
    const shownCard = () => (node ??= card(f, domains.get(f.domain) ?? f.domain));
    return { f, order, name, all, initials, formula, shownCard };
  });
  let matching: typeof cards = [];
  let limit = PAGE;
  const more = el("button", { type: "button", class: "more-formulas" });
  more.addEventListener("click", () => {
    const next = matching[limit];
    limit += PAGE;
    render();
    // Keyboard focus goes on to the first new formula.
    next?.shownCard().focus();
  });
  const render = () => {
    ui.list.replaceChildren(...matching.slice(0, limit).map((c) => c.shownCard()));
    const left = matching.length - limit;
    more.hidden = left <= 0;
    more.textContent = `Show ${Math.min(PAGE, left)} more (${left} left)`;
    ui.list.after(more);
  };

  // A word of the search matches the start of a word of the formula, so
  // "vat" finds VAT and not "activation".
  const starts = (have: Iterable<string>, w: string) => {
    for (const h of have) if (h.startsWith(w)) return true;
    return false;
  };
  const search = (query: string[], typed: string) => {
    const domain = ui.domain.value;
    const shown: { c: (typeof cards)[number]; rank: number }[] = [];
    for (const c of cards) {
      const matches = (w: string) => starts(c.all, w) || (w.length >= 2 && c.initials === w);
      const visible = (!domain || c.f.domain === domain) && query.every(matches) && c.formula.includes(typed);
      if (!visible) continue;
      // Formulas whose name has every word come first.
      const inName = query.every((w) => starts(c.name, w) || c.initials === w);
      shown.push({ c, rank: inName ? 0 : 1 });
    }
    return shown;
  };
  const filter = () => {
    // A formula typed as such, "E=mc2" or "a^2 + b^2", is looked for in the formulas.
    const typed = /[=*/^+]/.test(ui.q.value) ? compact(ui.q.value) : "";
    const query = searched(ui.q.value);
    let shown = search(typed ? [] : query, typed);
    // "km/h" or "m/s" is a unit, not a formula: its words then.
    if (typed && !shown.length) shown = search(query, "");
    shown.sort((a, b) => a.rank - b.rank || a.c.order - b.c.order);
    // No formula has every word ("monthly mortgage payment"): those with the
    // most of them, rather than nothing.
    let some = false;
    if (!shown.length && query.length > 1) {
      for (let keep = query.length - 1; keep >= 1 && !shown.length; keep--) {
        const byCount = new Map<(typeof cards)[number], number>();
        for (const w of query)
          for (const { c } of search([w], "")) byCount.set(c, (byCount.get(c) ?? 0) + 1);
        shown = [...byCount]
          .filter(([, n]) => n >= keep)
          .sort((a, b) => b[1] - a[1] || a[0].order - b[0].order)
          .map(([c], i) => ({ c, rank: i }));
      }
      some = shown.length > 0;
    }
    matching = shown.map((s) => s.c);
    limit = PAGE;
    render();
    ui.count.textContent = some
      ? `No formula has every word you typed. ${shown.length} ${shown.length === 1 ? "has" : "have"} some of them:`
      : `${shown.length} of ${cards.length} formulas`;
  };
  ui.q.addEventListener("input", filter);
  ui.domain.addEventListener("change", filter);
  filter();

  // A link such as library.html#kinetic_energy opens on that formula.
  const id = decodeURIComponent(location.hash.slice(1));
  const at = id ? matching.findIndex((c) => c.f.id === id) : -1;
  if (at >= limit) {
    limit = at + 1;
    render();
  }
  const target = at >= 0 ? matching[at].shownCard() : null;
  if (target) {
    target.classList.add("target");
    target.scrollIntoView();
  }
}

main().catch((e: unknown) => {
  ui.count.textContent =
    typeof WebAssembly === "undefined"
      ? "This browser has WebAssembly turned off (as in Lockdown Mode on an iPhone or a Mac), and Regrex needs it to run. Allow it for this site, or use another browser."
      : `Could not load the library: ${e instanceof Error ? e.message : String(e)}`;
});
