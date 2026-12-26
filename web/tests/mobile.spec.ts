import { devices, expect, test } from "@playwright/test";

test.use({ viewport: devices["iPhone 13"].viewport, isMobile: true, hasTouch: true });

test("the dependency graph fits a phone screen", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const wrap = page.locator("#graph-wrap");
  await expect(wrap.locator("svg")).toBeVisible({ timeout: 45_000 });
  // The invoices graph is 520 px wide: shrunk to the screen, nothing to scroll.
  const { client, scroll } = await wrap.evaluate((w) => ({ client: w.clientWidth, scroll: w.scrollWidth }));
  expect(scroll).toBeLessThanOrEqual(client);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
});

test("on a touch screen the drop zone asks to choose a file, not to drop one", async ({ page }) => {
  await page.goto("./");
  await expect(page.locator("#drop")).toContainText("Choose a data file");
  await expect(page.getByText("Drop a data file here")).toBeHidden();
});
