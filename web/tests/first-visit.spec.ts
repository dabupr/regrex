import { expect, test } from "@playwright/test";

test("Open another file goes back to the start page, and so does Back", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#file-name")).toHaveText("invoices.csv");
  await expect(page.locator("#start")).toBeHidden();

  await page.getByRole("button", { name: "Open another file" }).click();
  await expect(page.locator("#start")).toBeVisible();
  await expect(page.locator("#data")).toBeHidden();

  await page.getByRole("button", { name: /Women in STEM/ }).click();
  await expect(page.locator("#file-name")).toHaveText("women_in_stem.csv");
  await page.goBack();
  await expect(page.locator("#start")).toBeVisible();
  await expect(page.locator("#data")).toBeHidden();
  await expect(page).toHaveURL(/\/regrex\/$/);
});

test("the two-file tools wait in a closed panel under the table", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#add-other")).toBeHidden();
  await page.getByText("Two files or a saved report").click();
  await expect(page.locator("#add-other")).toBeVisible();
  await expect(page.locator("#check-saved")).toBeVisible();
});

test("the confidence badge explains itself on a click, and the guide explains the badges", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const subtotal = page.locator('article[data-column="subtotal"]');
  await expect(subtotal).toContainText("subtotal = price * quantity", { timeout: 45_000 });
  const badge = subtotal.getByRole("button", { name: "sure" });
  await badge.click();
  await expect(badge).toHaveAttribute("aria-expanded", "true");
  await expect(subtotal.locator(".confidence-why")).toContainText("Why sure:");
  await badge.click();
  await expect(subtotal.locator(".confidence-why")).toHaveCount(0);

  await page.getByText("How to read the results").click();
  const guide = page.locator("#reading-guide");
  await expect(guide).toContainText("sure, likely, doubtful");
  await expect(guide).toContainText("Known formula");
  await expect(guide).toContainText("Suspicious rows");
  // What the cards show under a formula is explained too.
  await expect(guide).toContainText("Other forms");
  await expect(guide).toContainText("Second formula");
});

test("an example opened from low on the start page shows the file from the top", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await expect(page.locator("#file-name")).toBeInViewport();
});

test("pressing Find derived columns brings the progress and the results into view", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#results")).toBeInViewport({ timeout: 45_000 });
});

test("a file too short for any formula says so", async ({ page }) => {
  await page.goto("./");
  await page.locator("#file").setInputFiles({ name: "three.csv", mimeType: "text/csv", buffer: Buffer.from("a,b,c\n1,2,3\n4,5,9\n2,2,4\n") });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator(".few-rows")).toContainText("The file has only 3 rows", { timeout: 45_000 });
});
