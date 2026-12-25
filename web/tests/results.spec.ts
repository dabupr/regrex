import { expect, test } from "@playwright/test";

test("a formula per category that restates two formulas is another form, not a card", async ({ page }) => {
  await page.goto("./");
  // vat = 0.21 * net, and 0.1 * net from 2023 on, also reads as net per year
  // (4.761 * vat … 10 * vat): one relation, one card.
  await page.getByRole("button", { name: /A VAT rate that changes/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#summary")).toContainText("1 formula found", { timeout: 45_000 });
  const vat = page.locator('#cards article[data-column="vat"]');
  await expect(vat).toContainText("where year >= 2023");
  await expect(page.locator('#cards article[data-column="net"]')).toHaveCount(0);
  await vat.getByText("Also 1 other form of the same relation").click();
  await expect(vat.locator(".equivalent")).toContainText("10 * vat for year = 2024");
});
