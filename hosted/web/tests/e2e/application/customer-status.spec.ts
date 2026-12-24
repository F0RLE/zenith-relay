import { expect, test } from "@playwright/test";
import { statusSnapshot } from "../../fixtures/modelStatus";
import { pricedModels } from "../support/models";
import { envelope } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

test("visible status refreshes in place and drops withdrawn models without a page change", async ({ page }) => {
  await page.clock.install();
  const url = "**/api/hosted/v1/models/status?hours=24";
  let reads = 0;
  const pending = Promise.withResolvers<void>();
  await page.route(url, async route => {
    const initial = ++reads === 1;
    if (!initial) await pending.promise;
    await route.fulfill({ json: envelope(statusSnapshot(24, [initial ? "fixture-old" : "fixture-new"])) });
  });
  await page.goto("/app/status");
  const names = page.locator(".model-status-name");
  await expect(names).toHaveText("fixture-old");
  try {
    const next = page.waitForRequest(url);
    await page.clock.fastForward(60_000);
    await next;
    await expect(names).toHaveText("fixture-old");
    await expect(page.locator(".workspace-loading-rows")).toHaveCount(0);
  } finally { pending.resolve(); }
  await expect(names).toHaveText("fixture-new");
  expect(reads).toBe(2);
});

test("customer model name shows the current condition independently of measured history", async ({ page }) => {
  const data = statusSnapshot(24, ["fixture-paused"]);
  data.items[0]!.current.state = "paused";
  await page.route("**/api/hosted/v1/models/status?hours=24", route => route.fulfill({ json: envelope(data) }));
  await page.goto("/app/status");
  const name = page.getByRole("button", { name: "fixture-paused", exact: true });
  await name.click();
  await expect(page.getByRole("tooltip")).toHaveText("На паузе");
  await name.press("Escape");
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  await expect(page.locator('.model-status-history > [data-state="unknown"]')).toHaveCount(48);
  await expect(page.locator(".model-status-row [data-metric=requests]")).toHaveCount(1);
  await expect(page.locator(".model-status-condition")).toHaveCount(0);
});

test("the shared company menu scopes status and clears the previous search", async ({ page }) => {
  const models = pricedModels.slice(0, 3);
  const snapshot = statusSnapshot(24, models.map(item => item.model));
  const items = snapshot.items.map((item, i) => ({ ...item, publisher: models[i]!.publisher }));
  await page.route("**/api/hosted/v1/models/status?hours=24", route => route.fulfill({ json: envelope({ ...snapshot, items }) }));
  await page.goto("/app/status");
  const company = page.getByRole("combobox", { name: "Компания моделей" });
  const search = page.getByRole("searchbox", { name: "Поиск моделей", exact: true });
  const rows = page.locator(".model-status-name");
  await expect(company).toHaveText("OpenAI");
  await expect(rows).toHaveText(["fixture-1", "fixture-3"]);
  await search.fill("fixture-3");
  await expect(rows).toHaveText(["fixture-3"]);
  await company.click();
  await expect(page.getByRole("listbox", { name: "Компания моделей" }).getByRole("option"))
    .toHaveText(["OpenAI", "Anthropic"]);
  await page.getByRole("option", { name: "Anthropic", exact: true }).click();
  await expect(search).toHaveValue("");
  await expect(rows).toHaveText(["fixture-2"]);
});

test("one company has a static status heading and keeps the exact catalog summary", async ({ page }) => {
  const data = statusSnapshot(24, ["fixture-1", "fixture-2"]);
  const items = data.items.map(item => ({ ...item, publisher: "openai" }));
  const summary = { ...data.summary, request_ms: data.summary.span_ms, requests: 2, completed: 2, cache_bps: 3750, cache_samples: 2 };
  await page.route("**/api/hosted/v1/models/status?hours=24", route => route.fulfill({ json: envelope({ ...data, items, summary }) }));
  await page.goto("/app/status");
  await expect(page.locator(".model-status-scope h2")).toHaveText("OpenAI");
  await expect(page.getByRole("combobox", { name: "Компания моделей" })).toHaveCount(0);
  await expect(page.locator(".model-status-summary dd").last()).toContainText(/37,50\s?%/);
  await expect(page.locator(".model-status-row")).toHaveCount(2);
});

test.describe("touch history", () => {
  test.use({ hasTouch: true });
  test("tap opens interval details and tapping outside dismisses them", async ({ page }) => {
    await page.goto("/app/status");
    await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
    const history = page.locator(".model-status-history").first();
    await history.tap({ position: { x: 4, y: 20 } });
    await expect(page.locator(".model-status-tooltip")).toBeVisible();
    await page.getByRole("searchbox", { name: "Поиск моделей", exact: true }).tap();
    await expect(page.locator(".model-status-tooltip")).toHaveCount(0);
  });
});

test("status navigation supports desktop, mobile, reload and browser history", async ({ page }, testInfo) => {
  await page.goto("/app/models");
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
  const status = page.locator(".sidebar-main-nav").getByRole("link", { name: "Статус", exact: true, includeHidden: true });
  if (!await status.isVisible()) {
    await page.getByRole("button", { name: "Меню", exact: true }).click();
    await expect(status).toBeVisible();
    await page.screenshot({ path: testInfo.outputPath("status-sidebar.png") });
  }
  await status.click();
  await expect(page).toHaveURL(/\/app\/status$/);
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
  await expect(status).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".relay-sidebar")).toHaveAttribute("data-open", "false");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("status-page.png") });
  await page.reload();
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("table", { name: "Модели", exact: true })).toBeVisible();
  await page.goForward();
  await expect(page.getByRole("heading", { name: "Статус", level: 1, exact: true })).toBeVisible();
});
