// Run after build; every response, including the installation origin, is synthetic.
import { chromium, expect } from "@playwright/test";
import { readFile } from "node:fs/promises";

const origin = "https://relay-models.example";
const api = "/api/hosted/v1";
const workspace = "4dfdd000-0f29-4bb3-8a30-e20000000001";
const meta = { api_version: "1", request_id: workspace };
const types = { js: "text/javascript", css: "text/css", woff2: "font/woff2" };
const zero = "0.000000000000";
const first = {
  model: "fixture-long-model-name-for-the-active-provider",
  publisher: "openai", revision: "1", protocol: "responses",
  rates: { input: zero, output: "2.345678901234", cached: zero },
  scheduled_change: { action: "price", effective_at_s: 1850000000,
    rates: { input: "1.000000000000", output: "2.345678901234", cached: "0.100000000000" } },
};
const second = { model: "a-fixture", publisher: "openai", revision: "1", protocol: "responses",
  rates: { input: "0.000000000001", output: "40.000000000000", cached: zero } };
const other = { ...second, model: "fixture-other", publisher: null };
const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
try {
  const page = await browser.newPage({ viewport: { width: 320, height: 740 }, colorScheme: "dark" });
  const errors = [], publicCatalog = [];
  page.on("pageerror", error => errors.push(error.message));
  let items = null;
  let ready;
  const loading = new Promise(resolve => { ready = resolve; });
  await page.route("**/*", async route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    const json = data => route.fulfill({ json: { data, meta } });
    if (url.pathname === `${api}/public/config`) return json({
      display_name: "Fixture Relay", login_methods: [workspace], registration_open: false, studio_enabled: false,
    });
    if (url.pathname === `${api}/account`) return json({ workspace_id: workspace, csrf_token: "0".repeat(64),
      wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
        inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
    });
    if (url.pathname === `${api}/models`) {
      await loading;
      return items === null ? route.fulfill({ status: 503 }) : json({ items });
    }
    if (url.pathname === `${api}/public/models`) publicCatalog.push(url.pathname);
    if (url.pathname === `${api}/notifications`) return json({ items: [] });
    const asset = /^\/(?:assets|fonts)\/[\w./-]+\.(js|css|woff2)$/.exec(url.pathname);
    if (url.pathname === "/app/models" || asset) return route.fulfill({
      body: await readFile(new URL(`../dist${asset ? url.pathname : "/index.html"}`, import.meta.url)),
      contentType: asset ? types[asset[1]] : "text/html",
    });
    return route.fulfill({ status: 404 });
  });
  await page.goto(`${origin}/app/models`);
  const catalog = page.getByRole("region", { name: "Models", exact: true });
  const heading = catalog.getByRole("heading", { name: "Models", level: 1, exact: true });
  const pageHeader = catalog.locator(".page-heading");
  const tools = page.locator(".hosted-tools");
  await expect(heading).toBeInViewport();
  await expect(pageHeader).toHaveCSS("border-bottom-width", "0px");
  await expect(tools).toHaveCSS("border-bottom-width", "1px");
  await expect(catalog.getByRole("status")).toHaveText("Connecting…");
  ready();
  await expect(catalog.getByRole("alert")).toHaveText("Cannot connect to the server.");
  await expect(catalog.getByRole("table")).toHaveCount(0);
  items = [];
  await catalog.getByRole("button", { name: "Retry" }).click();
  await expect(catalog.getByRole("status")).toHaveText("No published models yet");
  items = [first, second, other];
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  const table = catalog.getByRole("table");
  await expect(table.getByRole("columnheader")).toHaveText(["Model", "Fixture Relay price"]);
  await expect(catalog.locator(".pricing-tabs, .price-saving")).toHaveCount(0);
  const ids = () => table.locator(".price-row").evaluateAll(rows => rows.map(row => row.getAttribute("data-model-id")));
  await expect.poll(ids).toEqual([first.model, second.model]);
  const row = table.locator(".price-row").first();
  await expect(row.locator(".price-retail .price-pair")).toHaveText("$0.00 / $2.345678901234");
  await page.evaluate(() => document.fonts.ready);
  const slashes = await table.locator(".price-retail .price-slash")
    .evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().x));
  expect(slashes).toHaveLength(2);
  expect(slashes[0]).toBeCloseTo(slashes[1], 1);
  await expect(row.locator(".price-next")).toHaveText("Next: $1.00 / $2.345678901234");
  await expect(row.locator("time")).toHaveText(/^Price changes /);
  await row.getByRole("button", { name: `Pricing details for ${first.model}` }).hover();
  const details = table.locator(".price-breakdown-panel:popover-open");
  await expect(details.getByText("Responses", { exact: true })).toBeVisible();
  await expect(details.locator(".price-breakdown-rates dt")).toHaveText(["Input", "Output", "Cache read"]);
  await expect(details.locator('[data-component="cacheRead"] strong')).toHaveText("$0");
  await expect(details.getByText("Next: $0.1", { exact: true })).toBeVisible();
  await expect(details.getByText("Context", { exact: true })).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await catalog.getByRole("combobox", { name: "Model company" }).click();
  await page.getByRole("option", { name: "Other", exact: true }).click();
  await expect.poll(ids).toEqual([other.model]);
  await page.setViewportSize({ width: 640, height: 760 });
  await expect(pageHeader).toHaveCSS("border-bottom-width", "1px");
  await expect(tools).toHaveCSS("border-bottom-width", "0px");
  await page.getByRole("button", { name: "Expand menu" }).click();
  await expect(tools).toHaveCSS("position", "sticky");
  await expect(pageHeader).toHaveCSS("border-bottom-width", "0px");
  await expect(tools).toHaveCSS("border-bottom-width", "1px");
  const toolbar = await tools.boundingBox();
  const box = await heading.boundingBox();
  expect(box.y).toBeGreaterThanOrEqual(toolbar.y + toolbar.height);
  expect(await page.locator(".relay-content").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  expect(publicCatalog).toEqual([]);
  expect(errors).toEqual([]);
  console.log("Verified the built customer catalog against synthetic API responses.");
} finally {
  await browser.close();
}
