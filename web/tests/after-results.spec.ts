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
