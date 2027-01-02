import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";

const open = (page: import("@playwright/test").Page, name: string, text: string | Buffer) =>
  page.locator("#file").setInputFiles({ name, mimeType: "text/csv", buffer: Buffer.isBuffer(text) ? text : Buffer.from(text) });

test("a number read out of a text column is not counted or listed as a column of its own", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 30 }, (_, i) => {
    const [kg, per] = [((i * 37) % 23) + 1, ((i * 11) % 7) + 2];
    return `P${i},${kg} kg,${per} €/kg,${kg * per}`;
  }).join("\n");
  await open(page, "units.csv", `product,weight,price_per_kg,price\n${rows}\n`);
  await expect(page.locator("#file-summary")).toHaveText("30 rows, 3 numeric columns, 1 text");
  await expect(page.locator("#structure")).toContainText("In order of the number in product");
  await expect(page.locator("#preview thead")).toContainText("numbers in €/kg");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await expect(page.locator("#results")).not.toContainText("product#num");
});

test("a file with only a header, or that is not a table, says so", async ({ page }) => {
  await page.goto("./");
  await open(page, "empty.csv", "a,b,c\n");
  await expect(page.getByRole("alert")).toContainText("The file has a header but no rows of data.");
  await open(page, "photo.csv", Buffer.from(Array.from({ length: 2000 }, (_, i) => i % 256)));
  await expect(page.getByRole("alert")).toContainText("This is not a table");
});

test("the file summary counts in the singular and with thousands separators", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 1200 }, (_, i) => `${i}`).join("\n");
  await open(page, "one.csv", `x\n${rows}\n`);
  await expect(page.locator("#file-summary")).toHaveText("1,200 rows, 1 numeric column");
});

test("Back then Forward brings the results back", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await page.goBack();
  await expect(page.locator("#start")).toBeVisible();
  await page.goForward();
  await expect(page.locator("#results")).toBeVisible();
  await expect(page.locator('article[data-column="vat"]')).toBeVisible();
});

test("your own formula reads a column written in another case, and says when a name is a text column", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 30 }, (_, i) => {
    const [kg, per] = [((i * 37) % 23) + 1, ((i * 11) % 7) + 2];
    return `P${i},${kg},${per},${kg * per}`;
  }).join("\n");
  await open(page, "units.csv", `product,weight,price_per_kg,price\n${rows}\n`);
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("price");
  await page.locator("#own-formula").fill("Weight * Price_per_kg");
  await page.locator("#own-formula").press("Enter");
  await expect(page.locator("#own-result")).toContainText("Weight was read as the column weight.");
  await expect(page.locator("#own-result")).toContainText("all 30 rows");
  await page.locator("#own-formula").fill("product * 2");
  await page.locator("#own-formula").press("Enter");
  await expect(page.locator("#own-result")).toContainText("product is a text column");
  await page.locator("#own-formula").fill("product * wieght");
  await page.locator("#own-formula").press("Enter");
  await expect(page.locator("#own-result")).toContainText("product is a text column");
  await expect(page.locator("#own-result")).toContainText("wieght (did you mean weight?)");
  await expect(page.locator("#own-result")).toContainText("uses no column");
});

test("cells pasted without their header row keep the first row as data", async ({ page }) => {
  await page.goto("./");
  await page.evaluate(() => {
    const dt = new DataTransfer();
    dt.setData("text/plain", "1\t2\t3\n4\t5\t9\n2\t2\t4\n7\t1\t8\n3\t3\t6\n");
    document.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true }));
  });
  await expect(page.locator("#file-summary")).toHaveText("5 rows, 3 numeric columns");
  await expect(page.locator("#preview thead")).toContainText("A");
  await expect(page.locator("#preview tbody tr").first()).toContainText("1");
});

test("the suspicious rows CSV writes the reasons as sentences", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  const [file] = await Promise.all([page.waitForEvent("download"), page.getByRole("button", { name: "Export as CSV" }).click()]);
  const csv = await (await import("node:fs/promises")).readFile(await file.path(), "utf8");
  expect(csv).toContain("the formula gives 89.3. Fixing total also mends net");
  expect(csv).not.toContain("; Fixing");
});

test("your own formula does not point to the search's suspicious rows", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("vat");
  await page.locator("#own-formula").fill("net * 0.21");
  await page.locator("#own-formula").press("Enter");
  await expect(page.locator("#own-result .partial-note")).toContainText("each one is listed below.");
  await expect(page.locator("#own-result")).not.toContainText("under Suspicious rows");
});

test("starting the search from the keyboard puts the focus on Stop", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#stop")).toBeFocused();
  await expect(page.locator("#results-title")).toBeFocused({ timeout: 45_000 });
});

test("a file opened during a search replaces it, without the old results", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#progress")).toBeVisible();
  await open(page, "other.csv", `a,b,c\n${Array.from({ length: 20 }, (_, i) => `${i},${i % 7},${i + (i % 7)}`).join("\n")}\n`);
  await expect(page.locator("#file-name")).toHaveText("other.csv");
  await page.waitForTimeout(3000);
  await expect(page.locator("#results")).toBeHidden();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="c"]')).toContainText("c = a + b", { timeout: 45_000 });
  await expect(page.locator('article[data-column="vat"]')).toHaveCount(0);
});

test("with many formulas the dependency graph starts closed", async ({ page }) => {
  await page.goto("./");
  // Products of pairs of six columns: none is a sum of the others.
  const pairs = [[0, 1], [0, 2], [0, 3], [1, 2], [1, 3], [2, 3], [0, 4], [1, 4], [2, 4], [3, 5], [4, 5], [0, 5]];
  const header = [...Array.from({ length: 6 }, (_, i) => `x${i}`), ...pairs.map(([a, b]) => `x${a}_x${b}`)];
  const rows = Array.from({ length: 40 }, (_, r) => {
    const x = [7, 11, 13, 17, 19, 23].map((m, i) => ((r * m) % (29 + i)) + 2);
    return [...x, ...pairs.map(([a, b]) => x[a] * x[b])].join(",");
  });
  await open(page, "many.csv", `${header.join(",")}\n${rows.join("\n")}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await expect(page.locator("#graph")).toBeVisible();
  await expect(page.locator("#graph")).not.toHaveAttribute("open", "");
});

test("two files dropped together are opened with their rows matched", async ({ page }) => {
  await page.goto("./");
  const data = await page.evaluateHandle(() => {
    const dt = new DataTransfer();
    const orders = ["order,sku,qty", ...Array.from({ length: 20 }, (_, i) => `${i},S${(i % 4) + 1},${(i % 5) + 1}`)].join("\n");
    dt.items.add(new File([orders + "\n"], "orders.csv", { type: "text/csv" }));
    dt.items.add(new File(["sku,price\nS1,2.5\nS2,5\nS3,7.5\nS4,10\n"], "products.csv", { type: "text/csv" }));
    return dt;
  });
  await page.dispatchEvent("#drop", "drop", { dataTransfer: data });
  await expect(page.locator("#file-name")).toHaveText("orders.csv");
  await expect(page.locator("#joined")).toContainText("Matched 20 of 20 rows with products.csv on sku");
});

test("a file the page cannot read says how to turn it into one it can", async ({ page }) => {
  await page.goto("./");
  await open(page, "budget.numbers", "x");
  await expect(page.getByRole("alert")).toContainText("In Numbers, choose File › Export To › CSV or Excel.");
  await open(page, "old.xls", Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, ...Array(600).fill(7)]));
  await expect(page.getByRole("alert")).toContainText("save it again as .xlsx or CSV");
});

test("why a formula is only likely says first what keeps it from sure", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 40 }, (_, i) => `${(i % 9) + 1},${(i * 13) % 50 + 3},${((i % 9) + 1) * ((i * 13) % 50 + 3)}`).join("\n");
  await open(page, "lines.csv", `qty,price,total\n${rows}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await page.locator(".confidence-badge", { hasText: "likely" }).first().click({ timeout: 45_000 });
  await expect(page.locator(".confidence-why").first()).toHaveText(/^Why likely: only 40 rows \(sure takes 50\); holds on all 40 rows/);
});

test("with no formula found, the page says which settings could still find one", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 60 }, (_, i) => `${(i * 37) % 101},${(i * 53) % 97},${(i * 71) % 89}`).join("\n");
  await open(page, "random.csv", `a,b,c\n${rows}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator(".nothing-tips")).toContainText("How hard to search › Deep", { timeout: 45_000 });
  await page.getByRole("button", { name: "Open the search settings" }).click();
  await expect(page.locator("#settings")).toHaveAttribute("open", "");
});

test("the tab's title names the file and what the search found", async ({ page }) => {
  await page.goto("./");
  const start = await page.title();
  const rows = Array.from({ length: 30 }, (_, i) => `${(i % 9) + 1},${(i * 13) % 50 + 3},${((i % 9) + 1) * ((i * 13) % 50 + 3)}`).join("\n");
  await open(page, "lines.csv", `qty,price,total\n${rows}\n`);
  await expect(page).toHaveTitle("lines.csv – Regrex");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page).toHaveTitle("1 formula · lines.csv – Regrex", { timeout: 45_000 });
  await page.goBack();
  await expect(page).toHaveTitle(start);
  await page.goForward();
  await expect(page).toHaveTitle("1 formula · lines.csv – Regrex");
});

test("a blank file, a single numeric column and a single row each say what is missing", async ({ page }) => {
  await page.goto("./");
  await open(page, "blank.csv", "\n\n  \n");
  await expect(page.getByRole("alert")).toContainText("The file is empty.");
  await open(page, "one.csv", "price,name\n" + Array.from({ length: 30 }, (_, i) => `${i * 3},${["ann", "bob", "cy"][i % 3]}`).join("\n") + "\n");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator(".one-column")).toContainText("only one numeric column, price", { timeout: 45_000 });
  await page.goBack();
  await open(page, "row.csv", "a,b\n1,2\n");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator(".few-rows")).toContainText("The file has only 1 row.", { timeout: 45_000 });
});

test("a database opens on its first table with two numeric columns, not on a list of customers", async ({ page }) => {
  await page.goto("./");
  // customers has only an ID for numbers; orders has qty, price and total.
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("fixtures/tables.sqlite", import.meta.url)));
  await expect(page.locator("#sheet")).toHaveValue("orders");
  await expect(page.locator("#file-summary")).toHaveText("40 rows, 3 numeric columns");
});

test("a pasted link, or ?url= in the address, downloads the file and opens it", async ({ page }) => {
  const csv = "qty,price,total\n" + Array.from({ length: 30 }, (_, i) => `${(i % 9) + 1},${i + 2},${((i % 9) + 1) * (i + 2)}`).join("\n") + "\n";
  await page.route("https://data.example.org/**", (route) =>
    route.request().url().endsWith("page")
      ? route.fulfill({ status: 200, contentType: "text/html", body: "<!DOCTYPE html><html><body>hi</body></html>" })
      : route.request().url().endsWith("missing.csv")
        ? route.fulfill({ status: 404, body: "" })
        : route.fulfill({ status: 200, contentType: "text/csv", headers: { "access-control-allow-origin": "*" }, body: csv }),
  );
  const paste = (text: string) =>
    page.evaluate((text) => {
      const dt = new DataTransfer();
      dt.setData("text/plain", text);
      document.dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true }));
    }, text);
  await page.goto("./");
  await paste("https://data.example.org/shop/orders.csv");
  await expect(page.locator("#file-name")).toHaveText("orders.csv");
  await expect(page.locator("#file-summary")).toHaveText("30 rows, 3 numeric columns");
  await page.goBack();
  await paste("https://data.example.org/missing.csv");
  await expect(page.getByRole("alert")).toContainText("Could not download missing.csv: the server answered 404");
  await paste("https://data.example.org/a/page");
  await expect(page.getByRole("alert")).toContainText("This link is a web page, not a data file.");
  await page.goto("./?url=" + encodeURIComponent("https://data.example.org/sales.csv"));
  await expect(page.locator("#file-name")).toHaveText("sales.csv");
});

test("a file with hundreds of columns says how to make the search quicker", async ({ page }) => {
  await page.goto("./");
  const header = Array.from({ length: 200 }, (_, i) => `c${i}`).join(",");
  const rows = Array.from({ length: 12 }, (_, r) => Array.from({ length: 200 }, (_, i) => (r * 31 + i * 17) % 97).join(",")).join("\n");
  await open(page, "wide.csv", `${header}\n${rows}\n`);
  await expect(page.locator("#wide-note")).toContainText("With 200 columns, the search can take several minutes");
  await page.locator("#settings > summary").click();
  await page.locator("#only").selectOption("c5");
  await expect(page.locator("#wide-note")).toBeHidden();
});

test("a formula that only some languages can copy names those that can't", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 40 }, (_, i) => {
    const [net, rate] = [100 + ((i * 37) % 900), [4, 10, 21][i % 3]];
    return `${net},${rate} %,${Math.round(net * (100 + rate)) / 100}`;
  }).join("\n");
  await open(page, "pct.csv", `net,rate,total\n${rows}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const card = page.locator('article[data-column="total"]');
  await expect(card.locator(".copy-as")).toContainText('(SQL and Excel: rate is written as text, such as "', { timeout: 45_000 });
  await expect(card.locator(".copy-as").getByRole("button", { name: "Python (pandas)" })).toBeEnabled();
});

test("a browser without WebAssembly is told why Regrex can't run", async ({ page }) => {
  await page.addInitScript(() => {
    // @ts-expect-error: as in Lockdown Mode on an iPhone.
    delete window.WebAssembly;
  });
  await page.goto("./");
  await expect(page.getByRole("alert")).toContainText("This browser has WebAssembly turned off");
  await page.goto("./library.html");
  await expect(page.locator("#count")).toContainText("This browser has WebAssembly turned off");
});

test("a browser without JavaScript is told that Regrex needs it", async ({ browser }) => {
  const context = await browser.newContext({ javaScriptEnabled: false });
  const page = await context.newPage();
  for (const path of ["./", "./library.html"]) {
    await page.goto(path);
    await expect(page.locator(".noscript")).toContainText("it needs JavaScript");
  }
  await context.close();
});

test("a ZIP or gzip file opens the data file inside it", async ({ page }) => {
  const fixture = (name: string) => fileURLToPath(new URL(`fixtures/${name}`, import.meta.url));
  await page.goto("./");
  await page.locator("#file").setInputFiles(fixture("orders.zip"));
  await expect(page.locator("#file-name")).toHaveText("orders.csv");
  await expect(page.locator("#file-summary")).toHaveText("30 rows, 3 numeric columns");
  await page.goto("./");
  await page.locator("#file").setInputFiles(fixture("orders.csv.gz"));
  await expect(page.locator("#file-summary")).toHaveText("30 rows, 3 numeric columns");
  await page.goto("./");
  await page.locator("#file").setInputFiles(fixture("docs.zip"));
  await expect(page.getByRole("alert")).toContainText("Could not open docs.zip: it holds no data file, only a.pdf, b.docx.");
});

test("a formula of your own written with Python's ** is read as a power", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 20 }, (_, i) => `${i + 1},${(i + 1) ** 2}`).join("\n");
  await open(page, "sq.csv", `side,area\n${rows}\n`);
  await page.locator("#own > summary").click();
  await page.locator("#own-column").selectOption("area");
  await page.locator("#own-formula").fill("side ** 2");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("Read as side ^ 2.");
  await expect(page.locator("#own-result")).toContainText("all 20 rows");
});

test("a saved report opened as a table says what it is and where it goes", async ({ page }) => {
  await page.goto("./");
  const report = JSON.stringify({ schema_version: 1, file: "invoices.csv", rows: 60, columns: ["a"], derived: [] }, null, 2);
  await page.locator("#file").setInputFiles({ name: "invoices.regrex.json", mimeType: "application/json", buffer: Buffer.from(report) });
  await expect(page.getByRole("alert")).toContainText("invoices.regrex.json is a report saved by Regrex, not a table.");
  await expect(page.getByRole("alert")).toContainText("Check the formulas of a saved report");
});

test("column names with spaces and brackets keep one card per relation", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 40 }, (_, i) => {
    const p = (i * 7) % 23 + 1;
    const q = (i * 5) % 11 + 1;
    return `${p},${q},${i === 20 ? p * q + 7 : p * q}`;
  }).join("\n");
  await open(page, "lines.csv", `unit price,qty (pcs),line total\n${rows}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#summary")).toContainText("1 formula found", { timeout: 60000 });
  const card = page.locator("#cards article");
  await expect(card).toHaveCount(1);
  await expect(card).toContainText("line total = unit price * qty (pcs)");
  await expect(card).toContainText("Also 2 other forms of the same relation");
});

test("a saved report with spaces and brackets in column names is checked again", async ({ page }) => {
  const { readFile } = await import("node:fs/promises");
  await page.goto("./");
  const csv = (wrong: number[]) =>
    "unit price,qty (pcs),line total\n" +
    Array.from({ length: 40 }, (_, i) => {
      const p = (i * 7) % 23 + 1;
      const q = (i * 5) % 11 + 1;
      return `${p},${q},${wrong.includes(i) ? p * q + 7 : p * q}`;
    }).join("\n");
  await open(page, "lines.csv", csv([]));
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 60_000 });
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download JSON" }).click();
  const saved = await readFile(await (await download).path());
  await open(page, "lines-may.csv", csv([20, 30]));
  await page.locator("#saved-report").setInputFiles({ name: "lines.regrex.json", mimeType: "application/json", buffer: saved });
  await expect(page.locator("#rechecked-summary")).toContainText("The formula of the saved report");
  await expect(page.locator(".rechecked > li").first()).toContainText("line total = unit price * qty (pcs)");
  await expect(page.locator(".rechecked > li").first()).not.toContainText("cannot read");
});

test("a column with its unit in the header is shown as a number to tick, not as skipped text", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 20 }, (_, i) => `${i + 1},${(i * 7) % 9 + 1},${(i + 1) * ((i * 7) % 9 + 1)}`).join("\n");
  await open(page, "lines.csv", `Order no,Qty,Line total (€)\n${rows}\n`);
  const head = page.locator("#preview thead th").filter({ hasText: "Line total (€)" });
  await expect(head).not.toContainText("skipped");
  await expect(head.getByRole("checkbox")).toBeChecked();
  // Qty holds 1 to 9: few values, not a "code".
  await expect(page.locator("#preview thead th").filter({ hasText: "Qty" })).toContainText("number, few values");
});

test("See them goes to the suspicious rows and keeps the results", async ({ page }) => {
  await page.goto("./");
  await page.getByRole("button", { name: /Try an example/ }).click();
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.getByRole("button", { name: "Download JSON" })).toBeEnabled({ timeout: 45_000 });
  await page.getByRole("link", { name: "See them" }).click();
  await expect(page.locator("#results")).toBeVisible();
  await expect(page.locator("#suspicious")).toBeInViewport();
  await expect(page.locator("#suspicious")).toBeFocused();
  // Back still leaves the file, in one step.
  await page.goBack();
  await expect(page.locator("#drop")).toBeVisible();
});

test("a formula between two dates is copied as Python and Excel", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("./");
  const rows = Array.from({ length: 30 }, (_, i) => {
    const start = new Date(Date.UTC(2024, 2, 1, 6 + (i % 12), (i * 7) % 60));
    const minutes = 5 + ((i * 13) % 90);
    const end = new Date(start.getTime() + minutes * 60_000);
    const text = (d: Date) => d.toISOString().slice(0, 16).replace("T", " ");
    return `${i + 1},${text(start)},${text(end)},${minutes}`;
  }).join("\n");
  await open(page, "trips.csv", `trip,start,end,minutes\n${rows}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const card = page.locator('article[data-column="minutes"]');
  await expect(card).toContainText("minutes = end - start", { timeout: 60_000 });
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
  await card.locator(".copy-as").getByRole("button", { name: "Python (pandas)" }).click();
  expect(await clipboard()).toContain('pd.to_datetime(df["end"])');
  await card.locator(".copy-as").getByRole("button", { name: "Excel" }).click();
  expect(await clipboard()).toContain("(C2 - DATE(1970, 1, 1)) * 1440");
});

test("the file summary says which rows and lines were left out, and which formulas have no values", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 12 }, (_, i) => `${i + 1},${(i + 1) * 3}`).join("\n");
  await open(page, "report.csv", `Monthly report\n\nqty,price\n${rows}\nTotal,234\n\nSource: shop database\n`);
  const summary = page.locator("#file-summary");
  await expect(summary).toContainText("12 rows");
  await expect(summary).toContainText("2 lines above the header were left out");
  await expect(summary).toContainText("The last row, a total of the rows above, was left out");
  await expect(summary).toContainText("1 note below the data was left out");
  await page.goto("./");
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("fixtures/unsaved.xlsx", import.meta.url)));
  await expect(page.locator("#file-summary")).toContainText("Total = Qty * Price: a formula with no saved values");
});

test("a Feather file compressed as pandas writes it (LZ4 or zstd) opens", async ({ page }) => {
  for (const name of ["lines.feather", "lines-zstd.feather"]) {
    await page.goto("./");
    await page.locator("#file").setInputFiles(fileURLToPath(new URL(`fixtures/${name}`, import.meta.url)));
    await expect(page.locator("#file-summary")).toHaveText("20 rows, 3 numeric columns, 1 text");
    await expect(page.locator("#preview tbody tr").first()).toContainText(/north|south|east/);
  }
});

test("a GeoJSON file opens with its properties and coordinates as columns", async ({ page }) => {
  await page.goto("./");
  await expect(page.locator("#file")).toHaveAttribute("accept", /\.geojson/);
  await page.locator("#file").setInputFiles(fileURLToPath(new URL("fixtures/towns.geojson", import.meta.url)));
  await expect(page.locator("#file-summary")).toContainText("30 rows");
  await expect(page.locator("#preview thead")).toContainText("density");
});

test("a Markdown table pasted in is read without its rule line", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 10 }, (_, i) => `| ${i + 2} | ${(i % 4) + 1} | ${(i + 2) * ((i % 4) + 1)} |`);
  const markdown = ["| price | quantity | total |", "|------:|---------:|------:|", ...rows].join("\n");
  await page.evaluate((text) => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    document.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true }));
  }, markdown);
  await expect(page.locator("#file-summary")).toHaveText("10 rows, 3 numeric columns");
});

test("the file summary warns about rows with more cells than column names", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 12 }, (_, i) => (i === 4 ? `${i + 1},$1,234.50,3` : `${i + 1},${(i + 1) * 3},2`)).join("\n");
  await open(page, "amounts.csv", `id,amount,qty\n${rows}\n`);
  await expect(page.locator("#file-summary")).toContainText("1 row has more cells than there are column names (row 5)");
});

test("rows with extra cells are listed as rows 2 and 5", async ({ page }) => {
  await page.goto("./");
  await open(page, "extra.csv", "id,amount,qty\n1,3,2\n2,$1,234.50,3\n3,9,2\n4,12,2\n5,$2,000.00,1\n6,18,2\n7,21,2\n8,24,2\n");
  await expect(page.locator("#file-summary")).toContainText("2 rows have more cells than there are column names (rows 2 and 5)");
});

test("charts of time and date columns show times and dates, not minutes or days", async ({ page }) => {
  await page.goto("./");
  const rows = ["07:00,4,11:00", "08:15,6,14:15", "09:30,5.5,15:00", "06:45,8,14:45", "10:00,7.25,17:15", "11:30,4,15:30", "12:00,6,18:00", "06:00,5.5,11:30"];
  await open(page, "shifts.csv", `Start,Hours,End\n${rows.join("\n")}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const end = page.locator('article[data-column="End"]');
  await expect(page.locator("#progress")).toBeHidden({ timeout: 45_000 });
  await end.getByText("Chart: file against formula").click();
  await end.locator(".fchart-canvas").focus();
  await page.keyboard.press("ArrowRight");
  await expect(end.locator(".fchart-tip")).toContainText(/In the file: \d\d:\d\d/);
  await expect(end.locator(".fchart-tip")).toContainText(/Formula gives: \d\d:\d\d/);
});

test("rows that break a formula on a time column show times", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 20 }, (_, i) => {
    const start = 360 + i * 17, hours = [4, 5.5, 6, 7.25, 8][i % 5];
    const end = i === 6 ? 1439 : start + hours * 60;
    const t = (m: number) => `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}`;
    return `${t(start)},${hours},${t(end)}`;
  });
  await open(page, "shifts.csv", `Start,Hours,End\n${rows.join("\n")}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  const end = page.locator('article[data-column="End"]');
  await expect(page.locator("#progress")).toBeHidden({ timeout: 45_000 });
  await end.getByText("1 row breaks the rule").click();
  await expect(end.locator("tbody tr").first()).toContainText("23:59");
  await expect(page.locator("#suspicious-table")).toContainText("End is 23:59, the formula gives");
});

test("the own formula panel says that times count in minutes", async ({ page }) => {
  await page.goto("./");
  await open(page, "shifts.csv", "Start,Hours,End\n07:00,4,11:00\n08:15,6,14:15\n09:30,5.5,15:00\n06:45,8,14:45\n");
  await page.getByText("Test your own formula").click();
  await expect(page.locator("#own-units")).toHaveText("In formulas, Start and End count in minutes (8 hours is 480).");
});

test("own formula: names with brackets and %, and cells of a spreadsheet formula", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 12 }, (_, i) => {
    const gross = 300 + i * 37.5, tax = Math.round(gross * 15) / 100;
    return `e${i},${gross.toFixed(2)},${tax.toFixed(2)},${(gross - tax).toFixed(2)}`;
  });
  await open(page, "pay.csv", `Employee,Gross pay,Tax (15%),Net pay\n${rows.join("\n")}\n`);
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("Net pay");
  await page.locator("#own-formula").fill("Gross pay - Tax (15%)");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("all 12 rows");
  // B is Gross pay and C is Tax (15%), as in the sheet the file came from.
  await page.locator("#own-formula").fill("=B2-C2");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("Read as Gross pay-Tax (15%)");
  await expect(page.locator("#own-result")).toContainText("all 12 rows");
});

test("own formula: LOG10, LN and PI() as a spreadsheet writes them", async ({ page }) => {
  await page.goto("./");
  const rows = [2, 5, 10, 30, 75, 120, 400, 950].map((x) => `${x},${Math.log10(x).toFixed(4)},${(Math.PI * x * x).toFixed(2)}`);
  await open(page, "lg.csv", `x,lg,area\n${rows.join("\n")}\n`);
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("lg");
  await page.locator("#own-formula").fill("LOG10(x)");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("all 8 rows");
  await page.locator("#own-column").selectOption("area");
  await page.locator("#own-formula").fill("=PI()*A2^2");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("all 8 rows");
});

test("own formula: SUM over a range of cells and an en dash for minus", async ({ page }) => {
  await page.goto("./");
  const rows = Array.from({ length: 10 }, (_, i) => {
    const m = [i * 3 + 1, i * 7 + 2, i * 5 + 4, (i * 11) % 9];
    return `r${i},${m.join(",")},${m.reduce((a, b) => a + b, 0)}`;
  });
  await open(page, "q.csv", `region,q1,q2,q3,q4,year\n${rows.join("\n")}\n`);
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("year");
  await page.locator("#own-formula").fill("=SUM(B2:E2)");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("Read as (q1 + q2 + q3 + q4)");
  await expect(page.locator("#own-result")).toContainText("all 10 rows");
  await page.locator("#own-column").selectOption("q4");
  await page.locator("#own-formula").fill("year – q1 – q2 – q3");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("all 10 rows");
});

test("own formula: a spreadsheet formula with times counts them in days, as the sheet does", async ({ page }) => {
  await page.goto("./");
  const rows = [
    ["08:00", "16:30", 30],
    ["09:15", "17:45", 45],
    ["07:30", "15:00", 30],
    ["08:45", "18:15", 60],
    ["09:00", "17:00", 30],
    ["08:30", "16:00", 45],
  ].map(([s, e, b]) => {
    const min = (t: string) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3));
    return `${s},${e},${b},${(min(e as string) - min(s as string) - (b as number)) / 60}`;
  });
  await open(page, "shift.csv", `Start,End,Break,Hours\n${rows.join("\n")}\n`);
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("Hours");
  await page.locator("#own-formula").fill("=(B2-A2)*24-C2/60");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-result")).toContainText("counts dates and times in days");
  await expect(page.locator("#own-result")).toContainText("all 6 rows");
});

test("a pace of 5:28 under min/km is minutes and seconds, and found as time over distance", async ({ page }) => {
  await page.goto("./");
  const runs = [
    [6.62, "0:36:13", "5:28"],
    [14.08, "1:15:27", "5:22"],
    [10.66, "1:04:32", "6:03"],
    [6.85, "0:34:05", "4:59"],
    [9.95, "0:54:31", "5:29"],
    [11.03, "0:53:24", "4:50"],
    [13.55, "1:13:40", "5:26"],
    [11.39, "0:53:34", "4:42"],
    [7.31, "0:33:59", "4:39"],
    [9.2, "0:52:54", "5:45"],
    [11.86, "1:12:02", "6:04"],
    [12.01, "1:06:20", "5:31"],
  ];
  await open(page, "runs.csv", `Distance (km),Time,Pace (min/km)\n${runs.map((r) => r.join(",")).join("\n")}\n`);
  await expect(page.locator("#data")).toContainText("minutes and seconds as minutes");
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator('article[data-column="Pace"]')).toContainText("Pace = Time / Distance", { timeout: 45_000 });
});

test("a bill with decimal commas reads 12.000 kWh as twelve thousand", async ({ page }) => {
  await page.goto("./");
  const rows = [
    ["12.000", "12.295", 295],
    ["12.295", "12.674", 379],
    ["12.674", "13.072", 398],
    ["13.072", "13.300", 228],
    ["13.300", "13.612", 312],
    ["13.612", "13.850", 238],
  ].map(([a, b, c], i) => `m${i};${a} kWh;${b} kWh;${c} kWh;0,15${i} €`);
  await open(page, "llum.csv", `Mes;Lectura anterior;Lectura actual;Consum;Preu\n${rows.join("\n")}\n`);
  await page.getByRole("button", { name: "Find derived columns" }).click();
  await expect(page.locator("#cards")).toContainText("Consum = Lectura actual - Lectura anterior", { timeout: 45_000 });
});

test("a CSV that starts with Excel's sep=; line", async ({ page }) => {
  await page.goto("./");
  await open(page, "sep.csv", "sep=;\r\nqty;price;total\r\n2;3,5;7\r\n4;1,25;5\r\n3;2;6\r\n5;4,1;20,5\r\n6;1,5;9\r\n7;2,5;17,5\r\n");
  await expect(page.locator("#file-summary")).toContainText("6 rows, 3 numeric columns");
  await expect(page.locator("#file-summary")).not.toContainText("above the header");
});

test("own formula: a condition (IF, >) gets a message on what to do instead", async ({ page }) => {
  await page.goto("./");
  await open(page, "pay.csv", "gross,net\n400,340\n600,480\n450,382.5\n800,640\n300,255\n");
  await page.getByText("Test your own formula").click();
  await page.locator("#own-column").selectOption("net");
  await page.locator("#own-formula").fill("=IF(A2>500, A2*0.8, A2*0.85)");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.locator("#own-error")).toContainText("Conditions (IF, < and >) can't be checked here");
});

test("text tables saved as .dat, .tab or .psv are read", async ({ page }) => {
  await page.goto("./");
  for (const [name, text] of [
    ["run.dat", "t   x    y\n1   2.5  3\n2   3.5  4\n3   4.5  5\n"],
    ["run.tab", "t\tx\ty\n1\t2.5\t3\n2\t3.5\t4\n3\t4.5\t5\n"],
    ["run.psv", "t|x|y\n1|2.5|3\n2|3.5|4\n3|4.5|5\n"],
  ]) {
    await open(page, name, text);
    await expect(page.locator("#file-summary")).toContainText("3 rows, 3 numeric columns");
    await page.getByRole("button", { name: "Open another file" }).click();
  }
});

test("month names in Catalan put a stock sheet in order", async ({ page }) => {
  await page.goto("./");
  const months = ["gener", "febrer", "març", "abril", "maig", "juny", "juliol", "agost", "setembre", "octubre", "novembre", "desembre"];
  let stock = 120;
  const rows = months.map((m, i) => {
    const [inn, out] = [[35, 61, 22, 48, 77, 30, 52, 41, 69, 26, 58, 44][i], [74, 18, 55, 39, 81, 27, 63, 12, 46, 70, 33, 59][i]];
    const row = `${m} 2026;${stock};${inn};${out};${stock + inn - out}`;
    stock += inn - out;
    return row;
  });
  await open(page, "estoc.csv", `Mes;Estoc inicial;Entrades;Sortides;Estoc final\n${rows.join("\n")}\n`);
  await expect(page.locator("#data")).toContainText("In order of Mes");
});
