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

test("on a narrow phone the results do not make the page scroll sideways", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await page.locator('article[data-column="vat"]').getByText("1 row breaks the rule").click();
  await page.getByText("Search settings").click();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
});

test("long column names wrap on a phone, in every panel opened", async ({ page }) => {
  await page.goto("./");
  const [q, p, t] = [
    "Cantidad_de_unidades_vendidas_en_el_periodo_contable_anual",
    "Precio_unitario_sin_impuestos_en_euros_y_centimos_de_euro",
    "Importe_total_de_la_factura_con_IVA_incluido_y_descuentos_aplicados",
  ];
  const rows = Array.from({ length: 40 }, (_, i) => `${(i % 9) + 1},${((i * 13) % 50) + 3},${Math.round(((i % 9) + 1) * (((i * 13) % 50) + 3) * 121) / 100}`).join("\n");
  await page.locator("#file").setInputFiles({ name: "long.csv", mimeType: "text/csv", buffer: Buffer.from(`${q},${p},${t}\n${rows}\n`) });
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await page.evaluate(() => document.querySelectorAll("details").forEach((d) => (d.open = true)));
  // On a phone the page grows to fit what is too wide, so compare with the screen.
  const screen = page.viewportSize()!.width;
  const wider = await page.evaluate(
    (screen) =>
      [...document.querySelectorAll("body *")]
        .filter((e) => e.checkVisibility() && !e.closest("table, svg, .table-scroll"))
        .filter((e) => e.getBoundingClientRect().right > screen + 1)
        .map((e) => `${e.tagName}.${e.className}`),
    screen,
  );
  expect(wider).toEqual([]);
});

test("keyboard focus is clearly shown on the drop zone and on the dependency graph", async ({ page }) => {
  await page.goto("./");
  await page.locator("#drop").focus();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Tab");
  await expect(page.locator("#drop")).toHaveCSS("outline-style", "solid");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const node = page.locator(".chart.graph .node.derived").first();
  await expect(node).toBeVisible({ timeout: 45_000 });
  await node.focus();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Shift+Tab");
  await expect(node.locator("rect")).toHaveCSS("stroke-width", "3.5px");
});
