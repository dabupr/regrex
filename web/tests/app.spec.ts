import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";

test("finds derived columns in the example invoices", async ({ page }) => {
  await page.goto("./");
  await expect(page.getByRole("heading", { name: "Find the formulas behind your data" })).toBeVisible();

  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#file-summary")).toHaveText("60 rows, 8 numeric columns, 1 text");
  // The invoice number is recognised as an ID and left out.
  await expect(page.locator('#preview input[data-column="invoice"]')).not.toBeChecked();

  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  await expect(vat).toContainText("59 of 60 rows");
  await vat.getByText("1 row breaks the rule").click();
  await expect(vat.locator("tbody tr")).toHaveText(["4229.9762.94used 0.1 instead of 0.21"]);

  await expect(page.locator('article[data-column="subtotal"]')).toContainText("✓ all 60 rows");
  // One card per relation: net = total - vat goes with total = net + vat.
  const total = page.locator('article[data-column="total"]');
  await total.getByText("Also 1 other form of the same relation").click();
  await expect(total.locator(".equivalent")).toContainText("net = total - vat");
  await expect(page.locator('article[data-column="net"]')).toHaveCount(0);

  // VAT is a known formula, with the tax rate read from the data.
  await vat.getByText("Known formula").click();
  await expect(vat.locator(".known-card")).toContainText("Tax amount");
  await expect(vat.locator(".known-card")).toContainText("0.21");
  await expect(page.locator("#preview tr.bad")).toHaveCount(1); // row 17 is in the preview, row 42 is not

  // The summary counts the suspicious rows, which are listed in full and can be exported.
  await expect(page.locator("#summary")).toContainText(/⚠ \d+ suspicious rows?/);
  const suspects = page.locator("#suspicious-table tbody tr");
  await expect(suspects.first()).toBeVisible();
  const row42 = page.locator('#suspicious-table tr[data-row="42"]');
  await expect(row42).toContainText("used 0.1 instead of 0.21");
  await expect(row42.locator("td.bad-cell")).toHaveText("29.97");
  // Row 17 has a wrong total, which also breaks net = total - vat: only the total is blamed.
  const row17 = page.locator('#suspicious-table tr[data-row="17"]');
  await expect(row17.locator("td.bad-cell")).toHaveText("94.3");
  await expect(row17.locator("td.why")).toHaveText(/^total is 94\.3, the formula gives 89\.3Fixing total also mends net = .*, which uses it\.$/);
  const [file] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Export as CSV" }).click()]);
  expect(file.suggestedFilename()).toBe("invoices.suspicious.csv");
  const csv = await (await import("node:fs/promises")).readFile(await file.path(), "utf8");
  expect(csv.split("\r\n")[0]).toBe("row,invoice,product,price,quantity,discount_pct,subtotal,net,vat,total,why");
  expect(csv).toContain("used 0.1 instead of 0.21");
});

test("uploads a file and reports unreadable ones", async ({ page }) => {
  await page.goto("./");
  await page.locator("#file").setInputFiles({
    name: "broken.csv",
    mimeType: "text/csv",
    buffer: Buffer.from("name,city\nAnna,Girona\n"),
  });
  await expect(page.getByRole("alert")).toContainText("No numeric columns");
});

test("a file that cannot be read leaves the previous one usable", async ({ page }) => {
  const lines = ["net,vat"];
  for (let i = 1; i <= 20; i++) {
    const net = 10 + i * 7;
    lines.push(`${net},${(net * 0.21).toFixed(2)}`);
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "rates.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await expect(page.locator("#file-summary")).toHaveText("20 rows, 2 numeric columns");

  // Not a spreadsheet at all: the load fails inside the worker.
  await page.locator("#file").setInputFiles({
    name: "broken.xlsx",
    mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    buffer: Buffer.from("this is not a zip file"),
  });
  await expect(page.getByRole("alert")).toContainText("Could not read broken.xlsx");
  await expect(page.locator("#file-name")).toHaveText("rates.csv");
  await expect(page.locator("#file-summary")).toHaveText("20 rows, 2 numeric columns");

  // The dataset from before the failed load still answers.
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="vat"]')).toContainText("vat = 0.21 * net", { timeout: 45_000 });
});

test("searches the formula library", async ({ page }) => {
  await page.goto("./library.html");
  await expect(page.getByRole("heading", { name: "Library of known formulas" })).toBeVisible();
  await expect(page.locator("#count")).toContainText(/of \d+ formulas/);
  await page.getByLabel("Search").fill("kinetic");
  await expect(page.locator("article:not([hidden]) h2").first()).toContainText(/kinetic/i);
  // Words match from their start ("vat" is not in "activation"), initials
  // find a name, and formulas named after the search come first.
  await page.getByLabel("Search").fill("vat");
  await expect(page.locator("#arrhenius")).toBeHidden();
  await expect(page.locator("article:not([hidden]) h2").first()).toContainText("VAT");
  await page.getByLabel("Search").fill("bmi");
  await expect(page.locator("article:not([hidden]) h2").first()).toHaveText("Body mass index");
  await page.getByLabel("Search").fill("speed");
  await expect(page.locator("article:not([hidden]) h2").first()).toContainText(/speed/i);
  await page.getByLabel("Search").fill("");
  await page.getByLabel("Domain").selectOption("finance");
  await expect(page.locator("#line_total")).toBeVisible();
  await expect(page.locator("#kinetic_energy")).toBeHidden();
});

test("opens the library on a linked formula", async ({ page }) => {
  await page.goto("./library.html#kinetic_energy");
  await expect(page.locator("#kinetic_energy")).toHaveClass(/target/);
});

test("a group of rows with another rule is not called a mistake", async ({ page }) => {
  // 37 rows with 21% VAT and 3 with 10%: too many to be typing mistakes.
  const lines = ["net,vat"];
  for (let i = 1; i <= 40; i++) {
    const net = 10 + i * 7;
    const rate = i % 13 === 0 ? 0.1 : 0.21;
    lines.push(`${net},${(net * rate).toFixed(2)}`);
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "rates.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("37 of 40 rows", { timeout: 45_000 });
  await expect(vat.locator(".partial-note")).toContainText("3 rows (7.5%) do not follow this formula. They may be a separate group");
  await expect(page.locator("#summary")).toContainText("No suspicious rows");
  await expect(page.locator("#suspicious")).toBeHidden();
});

test("copies of other columns are listed apart", async ({ page }) => {
  const lines = ["train,serial0,serial1,serial2,km,m,price,qty,total"];
  for (let i = 1; i <= 30; i++) {
    const serial = 7000 + 4 * ((i * 7) % 23);
    const km = 1.5 + 0.25 * ((i * 11) % 31);
    const price = 2 + ((i * 5) % 9);
    const qty = 1 + ((i * 3) % 7);
    lines.push([serial, serial, serial + 1, serial + 2, km, 1000 * km, price, qty, price * qty].join(","));
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "train.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="total"]')).toContainText("total = price * qty", { timeout: 45_000 });
  await expect(page.locator('article[data-column="serial1"]')).toHaveCount(0);
  const copies = page.locator("#copies");
  await expect(copies).toBeVisible();
  await expect(copies.locator("summary")).toContainText("(4)");
  await copies.locator("summary").click();
  await expect(copies.locator("li")).toHaveText([
    "train = serial0, serial1 = train + 1, serial2 = train + 2",
    "m = 1000 * km",
  ]);
  await expect(page.locator("#summary")).toContainText("4 copies of other columns");
});

test("tests a formula written by the user, fitting its constants", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Test your own formula").click();
  await page.getByLabel("Column to test").selectOption("vat");
  await page.getByLabel("Formula", { exact: true }).fill("vat = rate * net");
  await page.getByRole("button", { name: "Check", exact: true }).click();
  const card = page.locator("#own-result article");
  await expect(card).toContainText("vat = 0.21 * net");
  await expect(card).toContainText("59 of 60 rows");
  await expect(page.locator("#own-result .own-note")).toHaveText("rate is not a column of the file, so Regrex fitted it as a constant.");

  // A mistyped column name is fitted as a constant too, and the page says so.
  await page.getByLabel("Formula", { exact: true }).fill("0.21 * nett");
  await page.getByRole("button", { name: "Check", exact: true }).click();
  await expect(page.locator("#own-result .own-note")).toHaveText(
    "nett (did you mean net?) is not a column of the file, so Regrex fitted it as a constant.",
  );

  await page.getByLabel("Formula", { exact: true }).fill("price * (");
  await page.getByRole("button", { name: "Check", exact: true }).click();
  await expect(page.locator("#own-error")).toBeVisible();
});

test("search settings are applied and remembered", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await page.getByLabel(/Fast/).check();
  await page.locator("#only").selectOption("vat");
  await expect(page.locator("#settings-summary")).toHaveText("(Fast)");
  await page.getByLabel("÷ divide").uncheck();
  await expect(page.locator("#settings-summary")).toHaveText("(Fast, 11 of 12 operations)");

  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="vat"]')).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  await expect(page.locator("#cards article")).toHaveCount(1);

  await page.reload();
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await expect(page.getByLabel(/Fast/)).toBeChecked();
  await expect(page.getByLabel("÷ divide")).not.toBeChecked();
  await page.getByRole("button", { name: "Reset to the defaults" }).click();
  await expect(page.locator("#settings-summary")).toHaveText("(Normal)");
});

test("advanced limits are explained, applied and remembered", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await page.getByText("Advanced", { exact: true }).click();
  const minMatch = page.getByLabel("Rows that must follow the formula");
  await expect(minMatch).toHaveValue("90");
  await expect(page.locator("#opt-min_match-help")).toContainText("Default: 90 %.");
  await expect(page.locator("#opt-time_limit-help")).toContainText("Default: none.");

  // Row 42 breaks vat = 0.21 * net, so asking for every row finds nothing.
  await page.getByLabel(/Fast/).check();
  await page.locator("#only").selectOption("vat");
  await minMatch.selectOption("100");
  await expect(page.locator("#settings-summary")).toHaveText("(Fast, 1 advanced change)");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#independent")).toHaveText("No formula found for: vat.", { timeout: 45_000 });

  await page.reload();
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await page.getByText("Advanced", { exact: true }).click();
  await expect(page.getByLabel("Rows that must follow the formula")).toHaveValue("100");
  await page.getByRole("button", { name: "Reset to the defaults" }).click();
  await expect(page.getByLabel("Rows that must follow the formula")).toHaveValue("90");
  await expect(page.locator("#settings-summary")).toHaveText("(Normal)");
});

test("a long search can be stopped and run again", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await page.getByLabel(/Deep/).check();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await page.getByRole("button", { name: "Stop" }).click();
  await expect(page.locator("#independent")).toContainText(/The search was stopped before checking \d+ of the columns: /);
  await expect(page.locator("#progress")).toBeHidden();

  // The engine works again after stopping.
  await page.getByLabel(/Fast/).check();
  await page.locator("#only").selectOption("subtotal");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="subtotal"]')).toContainText("subtotal = price * quantity", { timeout: 45_000 });
  await expect(page.locator("#independent")).toHaveText("");
});

test("formulas appear while the search is still running", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await page.getByLabel(/Deep/).check();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("article[data-column]").first()).toBeVisible({ timeout: 45_000 });
  // A fast look at every column comes first, then the deep search.
  await expect(page.locator("#progress")).toContainText("Fast look");
  await expect(page.locator("#progress")).toBeVisible();
  await expect(page.locator("#independent")).toContainText("Still searching");
  // Stopping keeps what was found.
  const found = await page.locator("article[data-column]").count();
  await page.getByRole("button", { name: "Stop" }).click();
  await expect(page.locator("#progress")).toBeHidden();
  expect(await page.locator("article[data-column]").count()).toBeGreaterThanOrEqual(found);
});

test("searches only the formulas of the library, by domain", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await expect(page.locator("#domain")).toBeDisabled();
  await page.getByLabel(/Only known formulas/).check();
  await expect(page.getByText("How hard to search")).toBeHidden();
  await page.locator("#domain").selectOption("finance");
  await expect(page.locator("#settings-summary")).toHaveText("(Library: Finance and business)");

  await page.locator("#only").selectOption("subtotal");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const subtotal = page.locator('article[data-column="subtotal"]');
  await expect(subtotal).toContainText("subtotal = price * quantity", { timeout: 45_000 });
  await expect(subtotal).toContainText("Known formula");

  // Kept after a reload, and the defaults go back to the open search.
  await page.reload();
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Search settings").click();
  await expect(page.locator("#domain")).toHaveValue("finance");
  await page.getByRole("button", { name: "Reset to the defaults" }).click();
  await expect(page.getByLabel(/Any formula/)).toBeChecked();
  await expect(page.getByText("How hard to search")).toBeVisible();
});

test("finds a second formula and the column that tells the rows apart", async ({ page }) => {
  const { readFile } = await import("node:fs/promises");
  const csv = await readFile(new URL("../../examples/data/tax_change.csv", import.meta.url));
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "tax_change.csv", mimeType: "text/csv", buffer: csv });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('#cards article[data-column="vat"]');
  await expect(vat).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  await expect(vat).toContainText("36 of 60 rows, the rest with a second formula");
  await expect(vat.locator(".other")).toContainText("vat = 0.1 * net for 24 rows, where year >= 2023");
  await expect(page.locator("#summary")).toContainText("No suspicious rows");
});

test("reads JSON files and pasted cells", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 12 }, (_, i) => ({ net: 10 + i * 3, vat: Number(((10 + i * 3) * 0.21).toFixed(2)) }));
  await page.locator("#file").setInputFiles({ name: "rows.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(rows)) });
  await expect(page.locator("#file-summary")).toHaveText("12 rows, 2 numeric columns");

  await page.goto("./");
  const tsv = ["price\tquantity\ttotal", ...Array.from({ length: 10 }, (_, i) => `${i + 2}\t${(i % 4) + 1}\t${(i + 2) * ((i % 4) + 1)}`)].join("\n");
  await page.evaluate((text) => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    document.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true }));
  }, tsv);
  await expect(page.locator("#file-name")).toHaveText("pasted cells");
  await expect(page.locator("#file-summary")).toHaveText("10 rows, 3 numeric columns");
});

test("wide files: a short preview, a column picker and suggestions", async ({ page }) => {
  // 3 cars × 20 sensors, plus an id, Kibana metadata and a constant column.
  const header = ["_id", "_score", "serial", "fixed"];
  for (let car = 0; car < 3; car++) for (let s = 0; s < 20; s++) header.push(`car${car}_sensor${s}`);
  header.push("total");
  const rows = Array.from({ length: 15 }, (_, r) =>
    header.map((h, c) => (h === "_id" ? `x${r}` : h === "serial" ? 9000 + r : h === "fixed" ? 7 : h === "_score" ? 1 : (r * 7 + c * 3) % 23)),
  );
  const csv = [header.join(","), ...rows.map((r) => r.join(","))].join("\n");
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "wide.csv", mimeType: "text/csv", buffer: Buffer.from(csv) });
  await expect(page.locator("#preview thead th")).toHaveCount(31);
  await page.getByRole("button", { name: `Show all ${header.length} columns` }).click();
  await expect(page.locator("#preview thead th")).toHaveCount(header.length + 1);

  const panel = page.locator("#columns-panel");
  await expect(panel).toHaveAttribute("open", "");
  // Metadata and the constant column start unticked; the serial is only suggested.
  // The number in `_id` (x0, x1, ...) is read as a column of its own.
  await expect(page.locator("#columns-summary")).toHaveText(`(${header.length - 2} of ${header.length})`);
  await expect(page.locator("#suggested")).toContainText("serial");
  await page.getByRole("button", { name: "Untick the suggested" }).click();
  await expect(page.locator('#preview input[data-column="serial"]')).not.toBeChecked();

  // A group by prefix, and the filter.
  await panel.getByLabel("car1_… (20)").uncheck();
  await expect(page.locator('#preview input[data-column="car1_sensor4"]')).not.toBeChecked();
  await page.getByLabel("Filter columns by name").fill("sensor1");
  await page.getByRole("button", { name: "Untick all" }).click();
  await expect(panel.getByLabel("car0_sensor15")).not.toBeChecked();
  await expect(panel.getByLabel("car0_sensor2", { exact: true })).toBeChecked();

  // The choice is remembered for the file.
  await page.reload();
  await page.locator("#file").setInputFiles({ name: "wide.csv", mimeType: "text/csv", buffer: Buffer.from(csv) });
  await expect(page.locator('#preview input[data-column="car1_sensor4"]')).not.toBeChecked();
  await expect(page.locator('#preview input[data-column="car0_sensor2"]')).toBeChecked();
});

test("reads Parquet, Arrow and SQLite files in the browser", async ({ page }) => {
  const { readFile } = await import("node:fs/promises");
  const fixture = (name: string) => readFile(new URL(`./fixtures/${name}`, import.meta.url));
  await page.goto("./");
  for (const format of ["CSV", "Excel", "JSON", "Parquet", "Arrow", "SQLite"]) await expect(page.locator("#formats")).toContainText(format);

  // Parquet compressed with zstd, and Arrow IPC: the same 60 invoices.
  for (const name of ["invoices.parquet", "invoices.arrow"]) {
    await page.goto("./");
    await page.locator("#file").setInputFiles({ name, mimeType: "application/octet-stream", buffer: await fixture(name) });
    await expect(page.locator("#file-summary")).toHaveText("60 rows, 8 numeric columns, 1 text");
  }
  await page.getByText("Search settings").click();
  await page.locator("#only").selectOption("vat");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('#cards article[data-column="vat"]')).toContainText("vat = 0.21 * net", { timeout: 45_000 });

  // SQLite: each table is chosen like a sheet.
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "shop.sqlite", mimeType: "application/octet-stream", buffer: await fixture("shop.sqlite") });
  await expect(page.locator("#sheet-label")).toHaveText("Table");
  // The first table has one numeric column, too few for a formula: the next one opens.
  await expect(page.locator("#sheet")).toHaveValue("invoices");
  await page.locator("#sheet").selectOption("customers");
  await expect(page.locator("#file-summary")).toHaveText("1 row, 1 numeric column, 1 text");
  await page.locator("#sheet").selectOption("invoices");
  await expect(page.locator("#file-summary")).toHaveText("60 rows, 8 numeric columns, 1 text");
  await expect(page.locator("#sheet")).toHaveValue("invoices");
});

test("lists the supported formats and refuses other files clearly", async ({ page }) => {
  await page.goto("./");
  const accept = (await page.locator("#file").getAttribute("accept"))!.split(",");
  const listed = (await page.locator("#formats code").allTextContents()).join(" ").split(" ");
  expect(listed.sort()).toEqual([...accept].sort());
  await page.locator("#file").setInputFiles({ name: "report.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4") });
  await expect(page.locator("#error")).toHaveText(/cannot read \.pdf files\. Supported formats: CSV \/ TSV, Excel, .*Parquet.*SQLite\./);
});

test("draws how the columns depend on each other and each formula against the file", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const graph = page.locator("#graph svg");
  await expect(graph).toBeVisible({ timeout: 45_000 });
  await expect(graph.locator('.node.derived[data-column="vat"]')).toBeVisible();
  // net = total - vat is the same relation as total = net + vat: one card, no arrow back.
  await expect(graph.locator('.node.derived[data-column="total"]')).toBeVisible();
  await expect(graph.locator('.node.derived[data-column="net"]')).toHaveCount(0);
  await graph.locator('.node.derived[data-column="vat"]').click();
  await expect(page.locator('#cards article[data-column="vat"]')).toHaveClass(/flash/);

  const vat = page.locator('#cards article[data-column="vat"]');
  await vat.getByText("Chart: file against formula").click();
  const chart = vat.locator("canvas.fchart-canvas");
  await expect(chart).toHaveAttribute("data-points", "60");
  await expect(chart).toHaveAttribute("data-broken", "1");
  await expect(chart).toHaveAttribute("data-broken-rows", "42");
  await expect(vat.locator(".legend")).toContainText("breaks the formula");
  // The arrow keys show the rows that break the formula.
  await chart.focus();
  await page.keyboard.press("ArrowRight");
  await expect(vat.locator(".fchart-tip")).toContainText("Row 42");
  await expect(vat.locator(".fchart-tip")).toContainText("Breaks the formula");
  // Dragging zooms in; the engine sends the rows of that part only.
  const box = (await chart.boundingBox())!;
  await page.mouse.move(box.x + 70, box.y + 20);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.4, box.y + box.height * 0.6, { steps: 4 });
  await page.mouse.up();
  await expect(vat.getByRole("button", { name: "Reset zoom" })).toBeVisible();
  await vat.getByRole("button", { name: "Reset zoom" }).click();
  await expect(chart).toHaveAttribute("data-points", "60");
});

test("draws a formula per category, fitted again on each run of rows", async ({ page }) => {
  test.setTimeout(120_000);
  await page.goto("./");
  const data = new URL("../../benchmarks/data/", import.meta.url);
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("track.csv", data)));
  await page.locator("#settings > summary").click();
  await page.locator("#advanced > summary").click();
  await page.locator("#only").selectOption("cant");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const cant = page.locator('article[data-column="cant"]');
  await expect(cant).toContainText("per curve_type", { timeout: 60_000 });
  // The fast look's card is replaced once the full search ends.
  await expect(page.locator("#progress")).toBeHidden({ timeout: 60_000 });
  await cant.getByText("Chart: file against formula").click();
  const chart = cant.locator("canvas.fchart-canvas");
  await expect(chart).toHaveAttribute("data-view", "formula");
  expect(Number(await chart.getAttribute("data-groups"))).toBeGreaterThan(1);
  expect(Number(await chart.getAttribute("data-points"))).toBeGreaterThan(100);
  await expect(cant).not.toContainText("No chart");
  // Each category is a key of the legend that hides its rows.
  const key = cant.locator(".fchart-key").first();
  await key.click();
  await expect(key).toHaveAttribute("aria-pressed", "false");
  await cant.getByRole("button", { name: "Along pk" }).click();
  await expect(chart).toHaveAttribute("data-view", "along");
});

test("shows what the search is doing and the formulas it came close to", async ({ page }) => {
  // 36 rows with 21% VAT and 24 with another rule, net * qty / 50, that no
  // column tells apart: neither formula is reported, both are kept.
  const lines = ["net,qty,vat"];
  for (let i = 1; i <= 60; i++) {
    const net = 10 + i * 7;
    const qty = 1 + ((i * 5) % 9);
    const vat = i % 5 === 0 || i % 5 === 3 ? (net * qty) / 50 : net * 0.21;
    lines.push(`${net},${qty},${vat.toFixed(2)}`);
  }
  await page.goto("./?workers=1");
  await page.locator("#file").setInputFiles({ name: "mixed.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  // While it runs, each column says what it is doing.
  await expect(page.locator("#progress-live li.running").first()).toContainText(/searching 60 rows with|best so far/);

  const almost = page.locator("#almost");
  await expect(almost).toBeVisible({ timeout: 45_000 });
  await expect(page.locator("#progress")).toBeHidden({ timeout: 45_000 });
  await almost.locator("summary").click();
  const vat = almost
    .locator('li[data-column="vat"]')
    .filter({ has: page.locator(".formula", { hasText: /^vat = 0\.21 \* net$/ }) });
  await expect(vat).toContainText("36 of 60 rows (60%)");
  await expect(vat).toContainText("holds on 60% of the rows, 90% needed");
  await vat.getByRole("button", { name: "Search the 24 rows where it fails" }).click();
  const card = vat.locator("article.card");
  await expect(card).toContainText("vat = 0.02 * net * qty", { timeout: 45_000 });
  await expect(card).toContainText("✓ all 24 rows");

  const [file] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Download JSON" }).click()]);
  const report = JSON.parse(await (await import("node:fs/promises")).readFile(await file.path(), "utf8"));
  expect(report.near_misses.map((m: { formula: string }) => m.formula)).toContain("0.21 * net");
});

test("a large file gets a quick look on a sample first, then every formula is checked", async ({ page }) => {
  const lines = ["a,b,sum,noise"];
  for (let i = 0; i < 6000; i++) {
    const a = (i * 7919) % 1000;
    const b = (i * 104729) % 997;
    lines.push(`${a},${b},${a + b},${(i * 31) % 101}`);
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "big.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.locator("#settings > summary").click();
  await page.locator("#advanced > summary").click();
  await page.locator("select[name=sample]").selectOption("2000");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const sum = page.locator('article[data-column="sum"]');
  await expect(sum).toContainText("all 6,000 rows", { timeout: 45_000 });
  await expect(sum).not.toHaveClass(/provisional/);
  await expect(page.locator("#progress")).toBeHidden({ timeout: 45_000 });
});

test("a column with three VAT rates and no column that tells them apart needs three formulas", async ({ page }) => {
  const rates = [0.21, 0.1, 0.04];
  const lines = ["net,vat"];
  for (let i = 0; i < 90; i++) {
    const net = 20 + ((i * 37) % 101) + ((i * 13) % 7) / 5;
    lines.push(`${net.toFixed(2)},${(Math.round(net * rates[(i * 7) % 3] * 100) / 100).toFixed(2)}`);
  }
  await page.goto("./?workers=1");
  await page.locator("#file").setInputFiles({ name: "rates.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.locator("#settings > summary").click();
  await page.locator("#advanced > summary").click();
  const formulas = page.getByLabel("Formulas per column");
  await expect(formulas).toHaveValue("2");
  await formulas.selectOption("3");
  await page.locator("#only").selectOption("vat");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("30 of 90 rows, the rest with other formulas", { timeout: 45_000 });
  await expect(page.locator("#progress")).toBeHidden({ timeout: 45_000 });
  await expect(vat.locator(".other")).toHaveCount(2);
  await expect(vat.locator(".other").nth(1)).toContainText("Third formula");
  await expect(vat).toContainText("No column tells these rows apart");
  // One colour per formula, every row against its own formula.
  await vat.getByText("Chart: file against formula").last().click();
  const chart = vat.locator("canvas.fchart-canvas");
  await expect(chart).toHaveAttribute("data-groups", "3");
  await expect(chart).toHaveAttribute("data-broken", "0");
  await expect(vat.locator(".fchart-key")).toHaveCount(3);
});

test("switches given as points are matched to the nearest point of the track", async ({ page }) => {
  await page.goto("./");
  const data = new URL("../../benchmarks/data/", import.meta.url);
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("track.csv", data)));
  await page.getByText("Two files or a saved report").click();
  await expect(page.locator("#add-other")).toBeVisible();
  await page.locator("#other-file").setInputFiles(fileURLToPath(new URL("switches.csv", data)));
  await expect(page.locator("#joined")).toContainText(
    "Matched 40 of 40 rows to the nearest point of the other file on (x, y) ~ (geom#x, geom#y), median distance 0.12",
  );
});

test("the start page lists examples that open in one click", async ({ page }) => {
  await page.goto("./");
  const examples = page.locator("#examples button.example");
  expect(await examples.count()).toBeGreaterThanOrEqual(12);

  await page.getByRole("button", { name: /Potential energy/ }).click();
  await expect(page.locator("#file-name")).toHaveText("potential_energy.csv");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="target"]')).toContainText("target = m * g * z", { timeout: 45_000 });

  await page.goto("./");
  await page.getByRole("button", { name: /Women in STEM/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="ShareWomen"]')).toContainText("ShareWomen = Women / Total", { timeout: 45_000 });
});

test("checks the formulas of a saved report on another file", async ({ page }) => {
  const { readFile } = await import("node:fs/promises");
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="vat"]')).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  await expect(page.locator("#summary")).toContainText(/suspicious rows?/, { timeout: 45_000 });
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download JSON" }).click();
  const saved = await readFile(await (await download).path());

  // Next file: the VAT rate changes from 2023 on.
  const csv = await readFile(new URL("../../examples/data/tax_change.csv", import.meta.url));
  await page.locator("#file").setInputFiles({ name: "tax_change.csv", mimeType: "text/csv", buffer: csv });
  await page.locator("#saved-report").setInputFiles({ name: "invoices.regrex.json", mimeType: "application/json", buffer: saved });
  const section = page.locator("#rechecked");
  await expect(section.locator("h2")).toHaveText("Formulas of invoices.regrex.json");
  const vat = section.locator(".rechecked > li", { hasText: "vat = 0.21 * net" });
  await expect(vat).toContainText("Holds on fewer rows");
  await expect(vat).toContainText("60 % of rows, was 98 %");
  await expect(vat).toContainText("Row 4: 3.09 instead of 6.49 (used 0.1 instead of 0.21)");
  await expect(section.locator(".rechecked > li", { hasText: "subtotal = price * quantity" })).toContainText("Columns missing");

  await page.locator("#saved-report").setInputFiles({ name: "notes.json", mimeType: "application/json", buffer: Buffer.from("{}") });
  await expect(page.locator("#error")).toContainText("Could not check notes.json");
});

test("finds Kepler's third law in the exoplanet example with a tolerance", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /2,519 exoplanets/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const period = page.locator('#cards article[data-column="period"]');
  await expect(period).toContainText("semimajoraxis^1.5 / sqrt(hoststar_mass)", { timeout: 60_000 });
});

test("an example's tolerance holds for that example only", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /2,519 exoplanets/ }).click();
  await expect(page.locator("#settings-summary")).toContainText("set by the example");
  await expect(page.locator("#opt-rel_tolerance")).toHaveValue("0.05");

  // After a reload, the next example gets the visitor's own settings back.
  await page.reload();
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#settings-summary")).toHaveText("(Normal)");
  await expect(page.locator("#opt-rel_tolerance")).not.toHaveValue("0.05");

  // A limit the visitor sets on an example is theirs and is kept.
  await page.goto("./");
  await page.getByRole("button", { name: /2,519 exoplanets/ }).click();
  await page.getByText("Search settings").click();
  await page.getByText("Advanced", { exact: true }).click();
  await page.locator("#opt-max_inputs").selectOption("3");
  await expect(page.locator("#settings-summary")).not.toContainText("set by the example");
  await page.reload();
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#opt-max_inputs")).toHaveValue("3");
  await expect(page.locator("#opt-rel_tolerance")).toHaveValue("0.05");
});

test("copies the formulas as SQL, Python and Excel", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());

  await vat.locator(".copy-as").getByRole("button", { name: "SQL" }).click();
  await expect(vat.locator(".copy-status")).toHaveText("Copied the SQL formula.");
  // Rounded to cents, as the file writes the VAT.
  expect(await clipboard()).toBe('ROUND(0.21 * "net", 2)');
  await vat.locator(".copy-as").getByRole("button", { name: "Excel" }).click();
  // net is column G of the file.
  expect(await clipboard()).toContain("0.21 * G2");

  // Every formula at once: one SELECT, one pandas function.
  const all = page.locator("#copy-all");
  await all.getByRole("button", { name: "SQL" }).click();
  await expect(all.locator(".copy-status")).toContainText("as SQL");
  const sql = await clipboard();
  expect(sql).toContain("SELECT");
  expect(sql).toContain("vat_regrex");
  expect(sql).toMatch(/FROM "?invoices"?;/);
  await all.getByRole("button", { name: "Python (pandas)" }).click();
  await expect(all.locator(".copy-status")).toContainText("as Python");
  expect(await clipboard()).toContain("def add_regrex_columns(df):");
});

test("shows the trends of a table with no formula", async ({ page }) => {
  await page.goto("./");
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("../public/examples/tips.csv", import.meta.url)));
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const trends = page.locator("#trends");
  await expect(trends).toBeVisible({ timeout: 45_000 });
  // With no formula, the summary says so plainly and the trends are open.
  await expect(page.locator("#summary")).toHaveText("No formula found");
  await expect(page.locator("#cards")).toContainText("No column could be computed from the others. See below");
  await expect(page.locator("#reading-guide")).toBeHidden();
  await expect(trends).toHaveAttribute("open", "");
  await expect(trends.locator("li").first()).toContainText("≈");
  await expect(trends).toContainText("total_bill");
  await expect(trends).toContainText(/explains \d+% of it/);
});

test("rows where the formula has no value are not suspicious", async ({ page }) => {
  await page.goto("./");
  // Two places with no cases have a rate of 0, where deaths / cases is 0 / 0.
  const lines = ["place,cases,deaths,rate"];
  for (let i = 1; i <= 60; i++) {
    const cases = i === 20 || i === 40 ? 0 : 100 * [1, 2, 4, 5, 8, 10, 16, 20, 25][i % 9];
    const deaths = cases === 0 ? 0 : 1 + ((i * 13) % 50);
    lines.push(`p${i},${cases},${deaths},${cases === 0 ? 0 : deaths / cases}`);
  }
  await page.locator("#file").setInputFiles({ name: "rates.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  // Shown as rate = deaths / cases or as deaths = cases * rate.
  await expect(page.locator("#summary")).toContainText("1 formula found", { timeout: 45_000 });
  await expect(page.locator("#cards article")).toContainText(/rate = deaths \/ cases|deaths = cases \* rate/);
  await expect(page.locator("#summary")).toContainText("No suspicious rows");
});

test("a column set by a rule on text columns is not listed as without formula", async ({ page }) => {
  await page.goto("./");
  // Age and fare are unrelated pseudo-random numbers.
  let seed = 7;
  const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  const lines = ["alive,survived,age,fare"];
  for (let i = 1; i <= 60; i++) {
    const alive = random() < 0.4 ? "yes" : "no";
    lines.push(`${alive},${alive === "yes" ? 1 : 0},${18 + Math.floor(60 * random())},${(5 + 90 * random()).toFixed(2)}`);
  }
  await page.locator("#file").setInputFiles({ name: "people.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n")) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#text-list")).toContainText("survived = 1 when alive = yes", { timeout: 45_000 });
  await expect(page.locator("#summary")).toContainText("1 relation between text columns, flags and categories");
  await expect(page.locator("#independent")).toContainText("No formula found for:");
  await expect(page.locator("#independent")).not.toContainText("survived");
});

test("forms of one approximate relation are shown once", async ({ page }) => {
  await page.goto("./");
  // z = depth * (x + y) / 200 holds within the rounding of the file, which
  // the form solved for depth misses on other rows than the form for z.
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("./fixtures/diamonds_150.csv", import.meta.url)));
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#summary")).toContainText("1 formula found", { timeout: 45_000 });
  const card = page.locator("#cards article");
  await expect(card).toHaveCount(1);
  await expect(card).toContainText("within");
  await expect(card).toContainText("Also 1 other form of the same relation");
});
