import { expect, test, type Locator, type Page } from "../bun-playwright";
import { installTauriMock, type MockOptions } from "./tauri-mock";

async function openConnections(page: Page) {
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator("#splash-screen")).toHaveCount(0);
}

async function expectControlsFit(controls: Locator) {
  expect(await controls.evaluate((element) => {
    const panel = element.getBoundingClientRect();
    const boxes = [...element.querySelectorAll<HTMLElement>("input, button, summary")]
      .filter((item) => item.getClientRects().length && getComputedStyle(item).visibility !== "hidden")
      .map((item) => item.getBoundingClientRect());
    return panel.left >= 0 && panel.right <= innerWidth
      && element.scrollWidth <= element.clientWidth + 1
      && boxes.every((box) => box.width > 0 && box.left >= panel.left && box.right <= panel.right
        && box.top >= panel.top && box.bottom <= panel.bottom)
      && boxes.every((box, index) => boxes.slice(index + 1).every((other) =>
        box.right <= other.left || other.right <= box.left || box.bottom <= other.top || other.bottom <= box.top));
  })).toBe(true);
}

async function calls(page: Page, command: string) {
  return page.evaluate((name) => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__.filter((call) => call.command === name), command);
}

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["dark", "light"] as const) {
    for (const width of [1160, 840, 390, 360]) {
      test(`connection toolbars fit and retain summaries ${locale} ${theme} ${width}`, async ({ page }) => {
        const russian = locale === "ru";
        await installTauriMock(page, { locale, theme, populated: true, sourceCount: 3, proxyCount: 3, accountCount: 3 });
        await page.setViewportSize({ width, height: 844 });
        await page.goto("/");
        await page.getByRole("button", { name: russian ? "Подключения" : "Connections", exact: true }).click();
        await expect(page.locator("#splash-screen")).toHaveCount(0);
        for (const view of ["sources", "proxies"] as const) {
          const source = view === "sources";
          await page.getByRole("tab", { name: source ? russian ? "Источники API" : "Sources" : russian ? "Прокси" : "Proxies", exact: true }).click();
          const controls = page.locator(source ? ".sources-controls" : ".proxy-controls");
          const counts = controls.locator(".relay-status-summary strong");
          const search = controls.getByRole(source ? "searchbox" : "textbox", { name: russian ? "Поиск" : "Search", exact: true });
          await expect(counts).toHaveText(source ? ["3", "3", "0", "0"] : ["3", "2", "1"]);
          await expectControlsFit(controls);
          if (source) {
            const [field, icon] = await Promise.all([search.boundingBox(), controls.locator(".source-search > svg").boundingBox()]);
            expect(icon!.x).toBeGreaterThan(field!.x);
            expect(icon!.x + icon!.width).toBeLessThan(field!.x + 31);
          }
          await page.mouse.move(1, 1);
          await page.screenshot({ path: `output/playwright/toolbar-${view}-${locale}-${theme}-${width}.png`, animations: "disabled" });
          const cards = page.locator(source ? ".source-card" : ".proxy-storage-row");
          const before = (await controls.boundingBox())!;
          const cardTop = (await cards.first().boundingBox())!.y;
          await cards.first().locator(".account-select-button").click();
          await expect(controls.getByRole("checkbox")).toHaveJSProperty("indeterminate", true);
          await expect(counts).toHaveText(source ? ["3", "3", "0", "0"] : ["3", "2", "1"]);
          await expect(search).toHaveCount(0);
          await expect(controls.locator('.connection-command-bar[data-selection="true"]')).toHaveCount(1);
          expect((await controls.boundingBox())!.height).toBeLessThanOrEqual(before.height + 1);
          expect((await cards.first().boundingBox())!.y).toBeLessThanOrEqual(cardTop + 1);
          await expectControlsFit(controls);
          await controls.getByRole("checkbox").check();
          await expect(controls).toContainText(russian ? "Выбрано: 3" : "Selected: 3");
          expect((await cards.first().boundingBox())!.y).toBeLessThanOrEqual(cardTop + 1);
          await page.mouse.move(1, 1);
          await page.screenshot({ path: `output/playwright/toolbar-${view}-selected-${locale}-${theme}-${width}.png`, animations: "disabled" });
          await controls.getByRole("button", { name: russian ? "Снять выделение" : "Clear selection", exact: true }).click();
          await expect(controls.getByRole("checkbox")).not.toBeChecked();
          await expect(controls.getByRole("checkbox")).toHaveJSProperty("indeterminate", false);
          await expect(search).toBeVisible();
          expect(Math.abs((await controls.boundingBox())!.height - before.height)).toBeLessThanOrEqual(1);
        }
      });
    }
  }
}

for (const state of [
  { options: { poolMembers: false }, counts: ["3", "0", "0", "0"], filter: "outside" },
  { options: { sourceEnabled: false }, counts: ["3", "3", "0", "3"], filter: "disabled" },
  { options: { sourceSecretAvailable: false }, counts: ["3", "3", "3", "0"], filter: "error" },
  { options: { sourceOperationalStatus: "unavailable" }, counts: ["3", "3", "3", "0"], filter: "error" },
  { options: { sourceErrorCode: "HTTP 401 synthetic failure" }, counts: ["3", "3", "3", "0"], filter: "error" },
] satisfies Array<{ options: MockOptions; counts: string[]; filter: string }>) {
  test(`source summary follows card state ${JSON.stringify(state.options)}`, async ({ page }) => {
    await installTauriMock(page, { populated: true, sourceCount: 3, ...state.options });
    await openConnections(page);
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    const controls = page.locator(".sources-controls");
    await expect(controls.locator(".relay-status-summary strong")).toHaveText(state.counts);
    await controls.getByRole("button", { name: "Status: All states", exact: true }).click();
    await page.locator(`[role="option"][data-value="${state.filter}"]`).click();
    await expect(page.locator(".source-card")).toHaveCount(3);
    await controls.getByRole("searchbox", { name: "Search", exact: true }).fill("no-synthetic-match");
    await expect(page.locator(".source-card")).toHaveCount(0);
    await expect(page.getByText("No matching results", { exact: true })).toBeVisible();
    await expect(controls.locator(".relay-status-summary strong")).toHaveText(state.counts);
    await expect(controls.getByRole("checkbox")).toBeDisabled();
  });
}

test("source toolbar scopes selection to search and state and refreshes the complete inventory", async ({ page }) => {
  await installTauriMock(page, { populated: true, sourceCount: 3 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  const controls = page.locator(".sources-controls");
  const cards = page.locator(".source-card");
  const search = controls.getByRole("searchbox", { name: "Search", exact: true });
  await controls.getByRole("button", { name: "Order: Pool order", exact: true }).click();
  await page.getByRole("option", { name: "Name", exact: true }).click();
  await expect(cards.first()).toContainText("Backup API 1");
  await controls.getByRole("button", { name: "Order: Name", exact: true }).click();
  await page.getByRole("option", { name: "Sort Name descending", exact: true }).click();
  await expect(cards.first()).toContainText("Example compatible API");
  await controls.getByRole("button", { name: "Status: All states", exact: true }).click();
  await page.getByRole("option", { name: "In pool", exact: true }).click();
  await search.fill("Backup API 2");
  await expect(cards).toHaveCount(1);
  await controls.getByRole("checkbox").check();
  await expect(controls.getByRole("status")).toHaveText("Selected: 1");
  await controls.getByRole("button", { name: "Remove from pool", exact: true }).click();
  await expect(cards).toHaveCount(0);
  await expect(search).toHaveValue("Backup API 2");
  await expect(search).toBeFocused();
  await controls.getByRole("button", { name: "Status: In pool", exact: true }).click();
  await page.getByRole("option", { name: "Outside pool", exact: true }).click();
  await expect(cards).toHaveCount(1);
  await expect(cards.first()).toHaveAttribute("data-in-pool", "false");
  await expect(controls.locator(".relay-status-summary strong")).toHaveText(["3", "2", "0", "0"]);
  await expect(controls.getByRole("checkbox")).not.toBeChecked();
  await controls.getByRole("button", { name: "Refresh API data", exact: true }).click();
  await expect.poll(async () => (await calls(page, "refresh_local_source_data")).length).toBe(3);
  await expect(controls.getByRole("button", { name: "Refresh API data", exact: true })).toBeEnabled();
  await expect(page.locator(".connection-toolbar-result")).toHaveCount(0);
  await expect(cards).toHaveCount(1);
  await search.fill("");
  await expect(cards).toHaveCount(1);
  await controls.getByRole("button", { name: "Status: Outside pool", exact: true }).click();
  await page.getByRole("option", { name: "All states", exact: true }).click();
  await expect(cards).toHaveCount(3);
});

test("proxy toolbar keeps its filter on selection changes, refreshes and deletes only selected proxies", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 3, accountCount: 1, commonProxyConfigured: false });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const controls = page.locator(".proxy-controls");
  const cards = page.locator(".proxy-storage-row");
  const search = controls.getByRole("textbox", { name: "Search", exact: true });
  await expect(controls.locator(".relay-status-summary strong")).toHaveText(["3", "3", "0"]);
  await search.fill("proxy-2.");
  await expect(cards).toHaveCount(1);
  await controls.getByRole("checkbox").check();
  await expect(controls).toContainText("Selected: 1");
  await expect(search).toHaveCount(0);
  await controls.getByRole("checkbox").uncheck();
  await expect(search).toHaveValue("proxy-2.");
  await search.fill("no-synthetic-match");
  await expect(controls.getByRole("checkbox")).toBeDisabled();
  await expect(controls.locator(".relay-status-summary strong")).toHaveText(["3", "3", "0"]);
  await search.fill("");
  await cards.nth(0).locator(".account-select-button").click();
  await cards.nth(1).locator(".account-select-button").click();
  await expect(controls).toContainText("Selected: 2");
  await cards.nth(1).locator(".account-select-button").click();
  await expect(controls).toContainText("Selected: 1");
  await expect(controls.getByRole("checkbox")).toHaveJSProperty("indeterminate", true);
  await controls.getByRole("button", { name: "Clear selection", exact: true }).click();
  const before = (await calls(page, "get_local_proxy_pool")).length;
  await controls.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect.poll(async () => (await calls(page, "get_local_proxy_pool")).length).toBeGreaterThan(before);
  await cards.first().locator(".account-select-button").click();
  await expect(controls).toContainText("Selected: 1");
  await controls.getByRole("button", { name: "Delete", exact: true }).click();
  await page.getByRole("dialog", { name: "Confirm action" }).getByRole("button", { name: "Confirm", exact: true }).click();
  await expect(cards).toHaveCount(2);
  await expect(controls.locator(".relay-status-summary strong")).toHaveText(["2", "2", "0"]);
  expect((await calls(page, "delete_local_stored_proxy")).at(-1)?.args).toEqual({ proxyId: "proxy_synthetic_1" });
});

test("proxy export confirms the scope, then sends only IDs for all or selected proxies", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 3 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const controls = page.locator(".proxy-controls");
  const cards = page.locator(".proxy-storage-row");
  const dialog = page.getByRole("dialog", { name: "Export proxies", exact: true });
  const exportAll = controls.getByRole("button", { name: "Export all proxies", exact: true });
  await controls.getByRole("textbox", { name: "Search", exact: true }).fill("proxy-2.");
  await expect(cards).toHaveCount(1);
  await exportAll.click();
  await expect(dialog).toContainText("Proxies: 3.");
  await expect(dialog).toContainText("passwords are exported in plain text");
  await expect(dialog.getByRole("button", { name: "Cancel", exact: true })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(exportAll).toBeFocused();

  await exportAll.click();
  await dialog.press("Escape");
  await expect(exportAll).toBeFocused();
  expect(await calls(page, "export_local_proxy_pool")).toHaveLength(0);

  await exportAll.click();
  await dialog.getByRole("button", { name: "Download file", exact: true }).click();
  await expect(page.getByText("Proxy list saved.", { exact: true })).toBeVisible();
  await cards.first().locator(".account-select-button").click();
  await controls.getByRole("button", { name: "Export selected proxies", exact: true }).click();
  await expect(dialog).toContainText("Proxies: 1.");
  await dialog.getByRole("button", { name: "Download file", exact: true }).click();
  await expect.poll(async () => (await calls(page, "export_local_proxy_pool")).map(({ args }) => args)).toEqual([
    { proxyIds: ["proxy_synthetic_1", "proxy_synthetic_2", "proxy_synthetic_3"] },
    { proxyIds: ["proxy_synthetic_2"] },
  ]);
  await expect(cards).toHaveCount(1);
});

test("proxy card offers a file or clipboard for that proxy regardless of bulk selection", async ({ page }, testInfo) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const clipboard = await page.evaluateHandle(() => {
    const writes: string[] = [];
    document.execCommand = command => {
      const field = document.querySelector<HTMLTextAreaElement>('textarea[aria-hidden="true"][readonly]');
      if (command !== "copy" || !field) return false;
      writes.push(field.value);
      return true;
    };
    return writes;
  });
  const cards = page.locator(".proxy-storage-row");
  await cards.first().locator(".account-select-button").click();
  const trigger = cards.nth(1).locator(".account-row-menu > summary");
  const exportItem = page.getByRole("menuitem", { name: "Export", exact: true });
  const dialog = page.getByRole("dialog", { name: "Export proxies", exact: true });
  await trigger.focus();
  await trigger.press("Enter");
  await exportItem.press("Enter");
  await expect(dialog).toContainText("Proxies: 1.");
  expect(await calls(page, "export_local_proxy_pool_text")).toHaveLength(0);
  expect(await calls(page, "export_local_proxy_pool")).toHaveLength(0);
  await dialog.screenshot({ path: testInfo.outputPath("proxy-export.png") });

  await dialog.getByRole("button", { name: "Copy", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
  expect((await calls(page, "export_local_proxy_pool_text")).map(({ args }) => args))
    .toEqual([{ proxyIds: ["proxy_synthetic_2"] }]);
  expect(await clipboard.jsonValue()).toEqual(["http://proxy-test-user:proxy-test-pass@proxy-2.example.test:10001\n"]);
  await expect(page.locator(".proxy-storage")).not.toContainText("proxy-test-pass");

  await trigger.click();
  await exportItem.click();
  await dialog.getByRole("button", { name: "Download file", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect((await calls(page, "export_local_proxy_pool")).map(({ args }) => args)).toEqual([{ proxyIds: ["proxy_synthetic_2"] }]);
  await expect(page.locator(".proxy-controls")).toContainText("Selected: 1");
});

test("cancelling the native proxy save does not show success or reload the list", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 1, proxyExportCancelled: true });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const exportAll = page.getByRole("button", { name: "Export all proxies", exact: true });
  await expect(exportAll).toBeEnabled();
  const reads = (await calls(page, "get_local_proxy_pool")).length;
  await exportAll.click();
  const dialog = page.getByRole("dialog", { name: "Export proxies", exact: true });
  await dialog.getByRole("button", { name: "Download file", exact: true }).click();
  await expect.poll(async () => (await calls(page, "export_local_proxy_pool")).length).toBe(1);
  await expect(dialog.getByRole("button", { name: "Copy", exact: true })).toBeEnabled();
  await expect(exportAll).toBeEnabled();
  await expect(page.getByText("Proxy list saved.", { exact: true })).toHaveCount(0);
  expect(await calls(page, "get_local_proxy_pool")).toHaveLength(reads);
});

test("proxy export is hidden when storage is empty", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 0 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  await expect(page.getByText("Proxy storage is empty", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Export all proxies", exact: true })).toHaveCount(0);
});

test("source refresh disables duplicate actions without an inline summary", async ({ page }, testInfo) => {
  await installTauriMock(page, { populated: true, sourceCount: 3 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let held = false;
    internals.invoke = async (command, args, options) => {
      if (command === "refresh_local_source_data") {
        if (!held) {
          held = true;
          await new Promise<void>((resolve) => window.addEventListener("release-source-refresh", () => resolve(), { once: true }));
        }
        if (args?.sourceId === "source_synthetic_2") {
          return { sourceId: args.sourceId, status: "partial", addedModels: 1, removedModels: 1 };
        }
      }
      return invoke(command, args, options);
    };
  });
  const controls = page.locator(".sources-controls");
  const refresh = controls.getByRole("button", { name: "Refresh API data", exact: true });
  await refresh.click();
  await expect(refresh).toBeDisabled();
  await expect(controls.getByRole("checkbox")).toBeDisabled();
  await page.evaluate(() => window.dispatchEvent(new Event("release-source-refresh")));
  await expect(refresh).toBeEnabled();
  await expect(page.locator(".connection-toolbar-result")).toHaveCount(0);
  await expect(page.locator(".source-card")).toHaveCount(3);
  await page.screenshot({ path: testInfo.outputPath("source-refresh-desktop.png"), animations: "disabled" });
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator(".connection-toolbar-result")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("source-refresh-mobile.png"), animations: "disabled" });
});

test("proxy storage shows loading, a recoverable error, and a working retry", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 3 });
  await openConnections(page);
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let held = false;
    internals.invoke = async (command, args, options) => {
      if (command === "get_local_proxy_pool" && !held) {
        held = true;
        await new Promise<void>((resolve) => window.addEventListener("release-proxy-pool", () => resolve(), { once: true }));
        throw new Error("synthetic storage read failure");
      }
      return invoke(command, args, options);
    };
  });
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  await expect(page.locator(".center-loading")).toBeVisible();
  await expect(page.locator(".proxy-controls")).toHaveCount(0);
  await page.evaluate(() => window.dispatchEvent(new Event("release-proxy-pool")));
  await expect(page.getByText("Proxy storage is unavailable", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(page.locator(".proxy-storage-row")).toHaveCount(3);
  await expectControlsFit(page.locator(".proxy-controls"));
  expect((await calls(page, "delete_local_stored_proxy")).length).toBe(0);
});

test("empty connection views keep their actions without empty toolbars", async ({ page }) => {
  await installTauriMock(page, { populated: false });
  await openConnections(page);
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await expect(page.getByText("No API sources", { exact: true })).toBeVisible();
  await expect(page.locator(".sources-controls")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Add source", exact: true })).toBeVisible();
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  await expect(page.getByText("Proxy storage is empty", { exact: true })).toBeVisible();
  await expect(page.locator(".proxy-controls")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Import", exact: true }).first()).toBeVisible();
});
