import { expect, test } from "@playwright/test";

test("the file summary says how many title lines above the header were left out", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 20 }, (_, i) => `${i + 1},${(i + 1) * 3}`).join("\n");
  await page.locator("#file").setInputFiles({
    name: "report.csv",
    mimeType: "text/csv",
    buffer: Buffer.from(`Sales report\nExported 2026-12-01\n\na,b\n${rows}\n`),
  });
  await expect(page.locator("#file-summary")).toHaveText(
    "20 rows, 2 numeric columns. 3 lines above the header were left out (a title or a note)",
  );
});

test("the file summary says nothing about title lines when there are none", async ({ page }) => {
  await page.goto("./");
  await page.locator("#file").setInputFiles({
    name: "plain.csv",
    mimeType: "text/csv",
    buffer: Buffer.from("a,b\n1,2\n2,4\n3,6\n"),
  });
  await expect(page.locator("#file-summary")).toHaveText("3 rows, 2 numeric columns");
});

test("a chart opened while the search runs stays open when it ends", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const vat = page.locator('article[data-column="vat"]');
  await vat.getByText("Chart: file against formula").click({ timeout: 45_000 });
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await expect(vat.locator("details.chart-toggle")).toHaveAttribute("open", "");
  await expect(vat.locator(".fchart-canvas")).toBeVisible();
});
