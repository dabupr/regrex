import { expect, test } from "@playwright/test";

test("the library finds a formula typed as a formula", async ({ page }) => {
  await page.goto("./library.html");
  await page.locator("#q").fill("E=mc2");
  await expect(page.locator("#count")).toHaveText(/^1 of /);
  await expect(page.locator("#list article:not([hidden]) h2")).toHaveText(["Mass–energy equivalence"]);
  await page.locator("#q").fill("F = m * a");
  await expect(page.locator("#list article:not([hidden]) h2").first()).toHaveText("Newton's second law");
});

test("a shared link has a title, a description and a picture", async ({ page, request }) => {
  for (const path of ["./", "./library.html"]) {
    await page.goto(path);
    await expect(page.locator('meta[property="og:title"]')).toHaveAttribute("content", /Regrex/);
    await expect(page.locator('meta[property="og:description"]')).toHaveAttribute("content", /.{40,}/);
    await expect(page.locator('meta[name="twitter:card"]')).toHaveAttribute("content", "summary_large_image");
  }
  expect((await request.get("./social.png")).status()).toBe(200);
});
