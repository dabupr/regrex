import { expect, test } from "@playwright/test";

test("the library finds a formula typed as a formula", async ({ page }) => {
  await page.goto("./library.html");
  await page.locator("#q").fill("E=mc2");
  await expect(page.locator("#count")).toHaveText(/^1 of /);
  await expect(page.locator("#list article:not([hidden]) h2")).toHaveText(["Mass–energy equivalence"]);
  await page.locator("#q").fill("F = m * a");
  await expect(page.locator("#list article:not([hidden]) h2").first()).toHaveText("Newton's second law");
});
