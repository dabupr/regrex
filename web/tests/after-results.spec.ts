import { expect, test } from "@playwright/test";
import { fileURLToPath } from "node:url";

test("the chart legend counts the rows that follow apart from those that break", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("59 of 60 rows", { timeout: 45_000 });
  // The card is drawn again when the search ends, which closes an open chart.
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await vat.getByText("Chart: file against formula").click();
  await expect(vat.locator(".fchart-key", { hasText: "follows the formula" })).toContainText("59 rows");
  await expect(vat.locator(".fchart-key", { hasText: "breaks the formula" })).toContainText("1 row");
});

test("keyboard focus follows the file that opens and the results that come", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#file-name")).toBeFocused();
  await page.getByRole("button", { name: "Find derived columns" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#results-title")).toBeFocused({ timeout: 45_000 });
});

test("on a phone the reason of a suspicious row is in view", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const why = page.locator('#suspicious-table tr[data-row="42"] td.why');
  await expect(why).toContainText("used 0.1 instead of 0.21", { timeout: 45_000 });
  await why.scrollIntoViewIfNeeded();
  await expect(why).toBeInViewport({ ratio: 0.9 });
  await expect(page.locator("#suspicious-table thead th").nth(1)).toHaveText("Why");
});

test("a formula says how many rows of the file it could not check", async ({ page }) => {
  const lines = ["a,b,c"];
  for (let i = 1; i <= 40; i++) lines.push(i % 10 === 0 ? `${i},,${i}` : `${i},${i * 3},${i * 4}`);
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "gaps.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n") + "\n") });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const c = page.locator('article[data-column="c"]');
  await expect(c).toContainText("all 36 rows", { timeout: 45_000 });
  await expect(c.locator(".unchecked")).toContainText("4 rows not checked");
});

test("your own formula can be written as in a spreadsheet", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Test your own formula").click();
  const own = page.locator("#own");
  const check = async (column: string, formula: string) => {
    await page.locator("#own-column").selectOption(column);
    await page.locator("#own-formula").fill(formula);
    await page.getByRole("button", { name: "Check" }).click();
  };
  await check("subtotal", "=price x quantity");
  await expect(own.locator("article")).toContainText("subtotal = price * quantity");
  await expect(own).toContainText("Read as price * quantity.");
  await check("vat", "ROUND(net * 21%, 2)");
  await expect(own.locator("article")).toContainText("vat = net * 0.21");
  await check("vat", "sum(net)");
  await expect(page.locator("#own-error")).toContainText('unknown function "sum"');
  await expect(page.locator("#own-error")).toContainText("sqrt, exp, log");
});

test("a saved report checked on another file lists what needs a look first", async ({ page }) => {
  const { readFile } = await import("node:fs/promises");
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="vat"]')).toContainText("vat = 0.21 * net", { timeout: 45_000 });
  // The report is complete only when the search has ended.
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download JSON" }).click();
  const saved = await readFile(await (await download).path());
  const csv = await readFile(new URL("../../examples/data/tax_change.csv", import.meta.url));
  await page.locator("#file").setInputFiles({ name: "tax_change.csv", mimeType: "text/csv", buffer: csv });
  await page.locator("#saved-report").setInputFiles({ name: "invoices.regrex.json", mimeType: "application/json", buffer: saved });
  await expect(page.locator("#rechecked-summary")).toContainText("1 holds on fewer rows");
  await expect(page.locator(".rechecked > li").first()).toContainText("Holds on fewer rows");
});

test("an Excel workbook shows numbers as Excel does and keeps a readable sheet", async ({ page }) => {
  await page.goto("./");
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("fixtures/sheets.xlsx", import.meta.url)));
  // The cover sheet has no numbers: the data sheet opens.
  await expect(page.locator("#sheet")).toHaveValue("Data");
  // 3 × 13.7 is stored as 41.099999999999994 and shown as 41.1.
  await expect(page.locator("#preview tbody tr").nth(2)).toContainText("41.1");
  await expect(page.locator("#preview tbody tr").nth(2)).not.toContainText("41.0999");
  await page.locator("#sheet").selectOption("Notes");
  await expect(page.locator("#error")).toContainText('No numeric columns found in the sheet "Notes". The sheet "Data" is still shown.');
  await expect(page.locator("#sheet")).toHaveValue("Data");
});

test("on a wide file the columns with no formula are listed in short", async ({ page }) => {
  const names = Array.from({ length: 40 }, (_, i) => `s${i}`);
  const lines = [[...names, "sum01"].join(",")];
  let seed = 3;
  const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  for (let r = 0; r < 30; r++) {
    const v = names.map(() => Math.round(random() * 10000) / 100);
    lines.push([...v, Math.round((v[0] + v[1]) * 100) / 100].join(","));
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "wide.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n") + "\n") });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#independent")).toContainText(/No formula found for: .* and \d+ more\./, { timeout: 90_000 });
});

test("a column chosen in the graph with the keyboard takes the focus to its formula", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const node = page.locator('#graph-wrap .node.derived[data-column="vat"]');
  await node.focus({ timeout: 45_000 });
  await page.keyboard.press("Enter");
  await expect(page.locator('article[data-column="vat"]')).toBeFocused();
});

test("empty and repeated column names are told apart", async ({ page }) => {
  const lines = ["price,price,,total"];
  for (let i = 1; i <= 30; i++) lines.push(`${i * 1.5},${(i % 7) + 1},${((i % 7) + 1) * 2},${i * 1.5 * ((i % 7) + 1)}`);
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "dup.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n") + "\n") });
  await expect(page.locator("#preview thead")).toContainText("price_2");
  await expect(page.locator("#preview thead")).toContainText("column3");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="total"]')).toContainText("price * price_2", { timeout: 45_000 });
});

test("negative amounts written in brackets are read as numbers", async ({ page }) => {
  const lines = ["amount,tax"];
  for (let i = 1; i <= 30; i++) {
    const a = i % 3 === 0 ? -i * 10.5 : i * 7.25;
    lines.push(`${a < 0 ? `(${(-a).toFixed(2)})` : a.toFixed(2)},${(Math.abs(a) * 0.21).toFixed(2)}`);
  }
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "acct.csv", mimeType: "text/csv", buffer: Buffer.from(lines.join("\n") + "\n") });
  await expect(page.locator("#preview thead")).toContainText("amountnumber");
});

test("the live list of a search is not read out at every step", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#progress-live")).not.toHaveAttribute("aria-live", /.*/);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#progress-status")).toHaveText("Searching for formulas…");
});

test("a file dropped on the page outside the drop zone is opened", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#file-name")).toHaveText("invoices.csv");
  const data = await page.evaluateHandle(() => {
    const dt = new DataTransfer();
    dt.items.add(new File(["a,b,c\n1,2,3\n4,5,9\n2,2,4\n7,1,8\n"], "dropped.csv", { type: "text/csv" }));
    return dt;
  });
  await page.dispatchEvent("#preview", "dragover", { dataTransfer: data });
  await page.dispatchEvent("#preview", "drop", { dataTransfer: data });
  await expect(page.locator("#file-name")).toHaveText("dropped.csv");
});

test("along the rows, a point that breaks the formula says what the formula gives", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const total = page.locator('article[data-column="total"]');
  await expect(total).toContainText("59 of 60 rows", { timeout: 45_000 });
  // The card is drawn again when the search ends, which closes an open chart.
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await total.getByText("Chart: file against formula").click();
  await total.getByRole("button", { name: /Along/ }).click();
  await total.locator(".fchart-canvas").focus();
  for (let i = 0; i < 17; i++) await page.keyboard.press("ArrowRight");
  await expect(total.locator(".fchart-tip")).toContainText("Row 17");
  await expect(total.locator(".fchart-tip")).toContainText("Formula gives: 89.3");
});

test("an error from the panel under the table is brought into view", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Two files or a saved report").click();
  await page.locator("#more-tools").scrollIntoViewIfNeeded();
  await page.locator("#other-file").setInputFiles({ name: "other.csv", mimeType: "text/csv", buffer: Buffer.from("x,y\n1,2\n3,4\n") });
  await expect(page.locator("#error")).toContainText("has no column with the same name as one of the first file");
  await expect(page.locator("#error")).toBeInViewport();
});

test("the library opens in a new tab from the results, so they are kept", async ({ page, context }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("Known formula", { timeout: 45_000 });
  // The card is drawn again when the search ends, which closes an open chart.
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await vat.getByText("Known formula").click();
  const [library] = await Promise.all([context.waitForEvent("page"), vat.getByRole("link", { name: "See it in the library" }).click()]);
  await expect(library).toHaveURL(/library\.html#tax_amount$/);
  await expect(page.locator("#results")).toBeVisible();
});
