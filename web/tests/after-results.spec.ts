import { expect, test } from "@playwright/test";

test("the chart legend counts the rows that follow apart from those that break", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await expect(vat).toContainText("59 of 60 rows", { timeout: 45_000 });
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
