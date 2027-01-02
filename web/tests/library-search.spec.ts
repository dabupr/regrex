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

test("the library shows 50 formulas at a time, and a link opens on its formula", async ({ page }) => {
  await page.goto("./library.html");
  await expect(page.locator("#list article")).toHaveCount(50);
  const more = page.locator(".more-formulas");
  await expect(more).toHaveText(/^Show 50 more \(\d+ left\)$/);
  await more.click();
  await expect(page.locator("#list article")).toHaveCount(100);
  await expect(page.locator("#list article").nth(50)).toBeFocused();
  await page.locator("#q").fill("kinetic energy");
  await expect(more).toBeHidden();
  // A formula far down the list, linked from a result card, is shown and scrolled to.
  await page.locator("#q").fill("");
  await expect(page.locator("#list article")).toHaveCount(50);
  const domains = await page.locator("#domain option").evaluateAll((o) => o.map((x) => (x as HTMLOptionElement).value));
  await page.locator("#domain").selectOption(domains[domains.length - 1]);
  const far = await page.locator("#list article").last().getAttribute("id");
  await page.goto("about:blank");
  await page.goto(`./library.html#${far}`);
  await expect(page.locator(`[id="${far}"]`)).toBeInViewport();
});

test("a unit such as km/h is searched as words, not as a formula", async ({ page }) => {
  await page.goto("./library.html");
  await page.locator("#q").fill("km/h");
  await expect(page.locator("#list article").first()).toContainText("km/h");
  await page.locator("#q").fill("E=mc2");
  await expect(page.locator("#list article")).toHaveCount(1);
});

test("the library finds everyday words, and shows near matches rather than nothing", async ({ page }) => {
  await page.goto("./library.html");
  const titles = page.locator("#list article h2");
  await page.locator("#q").fill("monthly mortgage payment");
  await expect(titles.first()).toHaveText(/^Loan payment/);
  await page.locator("#q").fill("L/100km");
  await expect(titles).toContainText(["Fuel consumption per 100 km"]);
  // Spanish and Catalan words find the formula's English name.
  await page.locator("#q").fill("interès compost");
  await expect(titles.first()).toHaveText("Compound interest");
  await page.locator("#q").fill("IVA");
  await expect(titles.first()).toHaveText(/VAT/);
  await page.locator("#q").fill("body mass index children");
  await expect(page.locator("#count")).toHaveText(/^No formula has every word you typed\. \d+ have some of them:$/);
  await expect(titles.first()).toHaveText("Body mass index");
});
