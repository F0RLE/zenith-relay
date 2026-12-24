import { expect, test, type Page } from "../../support/bun-playwright";
import { checkSourceMenu } from "@shared/test-fixtures/accountActions";
import { selectAllAccounts } from "../account-selection";
import { editSource, sourceMenu } from "../source-actions";
import { emitTauriEvent, failProxyPoolReads, installTauriMock, type MockOptions } from "../tauri-mock";

async function openConnections(page: Page) {
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator("#splash-screen")).toHaveCount(0);
}

test("account proxy shows only the saved route and distinguishes linked methods", async ({ page }, testInfo) => {
  await page.clock.install();
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true, accountRouteKinds: ["siwc", "excel_bps"],
    accountRoutesGrouped: true, proxyCount: 2, commonProxyId: "proxy_synthetic_2",
  });
  await openConnections(page);
  const card = page.locator(".account-card").first();
  await card.locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: /^Proxy:/ }).click();
  const dialog = page.getByRole("dialog", { name: "Account proxy", exact: true });
  const saved = dialog.locator(".proxy-saved-route");
  await expect(saved).toContainText("http://proxy-2.example.test:10001");
  await expect(saved).toContainText("Europe/Amsterdam");
  await expect(dialog.getByText(/different proxy settings/)).toHaveCount(0);
  await page.evaluate(async () => {
    const { invoke } = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    await invoke("set_local_account_proxy", { input: { accountId: "account_synthetic_2", proxyUrl: null, bypassCommonProxy: true } });
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await page.clock.runFor(500);
  await expect(dialog.getByText(/different proxy settings/)).toBeVisible();
  await dialog.screenshot({ path: testInfo.outputPath("account-network.png"), animations: "disabled" });
  await page.clock.fastForward(15 * 60_000);
  await expect(saved).toContainText("Time zone not verified");
  await expect(saved).not.toContainText("Europe/Amsterdam");
  await dialog.getByRole("radio", { name: /^Add a new proxy/ }).click();
  await dialog.getByLabel("HTTP(S) proxy", { exact: true }).fill("http://sample:private@draft.invalid:8080");
  await expect(saved).not.toContainText("private");
  await expect(saved).toContainText("proxy-2.example.test");
  expect(await saved.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
});

test("account proxy refresh follows clean settings without replacing a custom draft", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, proxyCount: 2 });
  await page.clock.install();
  await openConnections(page);
  await page.locator(".account-card").first().locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: /^Proxy:/ }).click();
  const dialog = page.getByRole("dialog", { name: "Account proxy", exact: true });
  await expect(dialog.getByRole("group", { name: "Account route" })).toBeVisible();
  await expect(dialog.locator(".proxy-saved-route")).toContainText("Time zone not verified");
  await page.evaluate(async () => {
    const invoke = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__.invoke;
    const runtime = await invoke("get_local_runtime_state") as { accounts: Array<{ id: string }> };
    await invoke("set_local_account_proxy", { input: { accountId: runtime.accounts[0]!.id, proxyUrl: null, bypassCommonProxy: true } });
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await page.clock.runFor(250);
  await expect(dialog.getByRole("radio", { name: /^No proxy/ })).toBeChecked();
  await expect(dialog.locator(".proxy-saved-route")).not.toContainText("Time zone");
  await dialog.getByRole("radio", { name: /^Add a new proxy/ }).click();
  const address = dialog.getByLabel("HTTP(S) proxy", { exact: true });
  await address.fill("http://draft.invalid:8080");
  await page.evaluate(async () => {
    const invoke = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__.invoke;
    const runtime = await invoke("get_local_runtime_state") as { accounts: Array<{ id: string }> };
    const pool = await invoke("get_local_proxy_pool") as { entries: Array<{ id: string }> };
    await invoke("assign_local_stored_proxy", { input: { accountId: runtime.accounts[0]!.id, proxyId: pool.entries[0]!.id } });
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await emitTauriEvent(page, "zenith-proxy-pool-changed", null);
  await page.clock.runFor(250);
  await expect(dialog.getByRole("radio", { name: /^Add a new proxy/ })).toBeChecked();
  await expect(address).toHaveValue("http://draft.invalid:8080");
});

async function commands(page: Page) {
  return page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }> }).__TAURI_TEST_INVOKES__);
}

for (const bulk of [false, true]) {
  test(`a failed proxy storage read can be retried in the ${bulk ? "bulk" : "account"} dialog`, async ({ page }) => {
    await installTauriMock(page, { populated: true, proxyCount: 2 });
    await openConnections(page);
    const { restore } = await failProxyPoolReads(page);
    if (bulk) {
      const controls = await selectAllAccounts(page);
      await controls.getByRole("button", { name: "Assign proxies", exact: true }).click();
    } else {
      await page.locator(".account-card").first().locator(".account-row-menu summary").click();
      await page.getByRole("menuitem", { name: /^Proxy:/ }).click();
    }
    const dialog = page.getByRole("dialog", { name: bulk ? "Assign account proxies" : "Account proxy", exact: true });
    await expect(dialog.locator(".relay-dialog-header-actions")).toHaveCount(0);
    const action = dialog.getByRole("button", { name: bulk ? "Assign automatically" : "Save", exact: true });
    const alert = dialog.getByRole("alert");
    await expect(alert).toHaveText("Proxy storage is unavailable");
    await expect(action).toHaveCount(0);
    await restore();
    await dialog.getByRole("button", { name: "Retry", exact: true }).click();
    await expect(alert).toHaveCount(0);
    if (!bulk) await dialog.getByRole("radio", { name: "Choose from storage", exact: true }).click();
    await expect(action).toBeEnabled();
    if (bulk) {
      await action.click();
      await expect(dialog.getByRole("status")).toContainText("Assigned 1");
      await expect(action).toHaveCount(0);
      await dialog.getByRole("button", { name: "Done", exact: true }).click();
      await expect(dialog).toBeHidden();
      expect((await commands(page)).filter((call) => call.command === "assign_free_local_account_proxies")).toHaveLength(1);
    }
  });
}

for (const draft of ["stored", "custom"] as const) {
  test(`editing a ${draft} proxy preserves the whole draft across an external route change`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountCount: 2, proxyCount: 2 });
    await page.clock.install();
    await openConnections(page);
    const accountId = await page.evaluate(async () => {
      const invoke = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__.invoke;
      const runtime = await invoke("get_local_runtime_state") as { accounts: Array<{ id: string; label: string }> };
      return runtime.accounts.find((account) => account.label === "Business Workspace")!.id;
    });
    await page.locator(".account-card").filter({ hasText: "Business Workspace" }).locator(".account-row-menu summary").click();
    await page.getByRole("menuitem", { name: /^Proxy:/ }).click();
    const dialog = page.getByRole("dialog", { name: "Account proxy", exact: true });
    await expect(dialog.getByRole("radio", { name: /^Choose from storage/ })).toBeChecked();
    if (draft === "stored") {
      await dialog.getByRole("button", { name: /^Choose from storage:/ }).click();
      await page.getByRole("listbox").locator('[data-value="proxy_synthetic_2"]').click();
    } else {
      await dialog.getByRole("radio", { name: /^Add a new proxy/ }).click();
      await dialog.getByLabel("HTTP(S) proxy", { exact: true }).fill("http://draft.invalid:8080");
    }
    await page.evaluate(async (id) => {
      await (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<unknown> } })
        .__TAURI_INTERNALS__.invoke("set_local_account_proxy", { input: { accountId: id, proxyUrl: null, bypassCommonProxy: true } });
    }, accountId);
    await emitTauriEvent(page, "zenith-state-changed", null);
    await page.clock.runFor(1000);
    await expect(dialog.getByRole("radio", { name: draft === "stored" ? /^Choose from storage/ : /^Add a new proxy/ })).toBeChecked();
    if (draft === "stored") await expect(dialog.getByRole("button", { name: /^Choose from storage:/ })).toHaveAttribute("data-value", "proxy_synthetic_2");
    else await expect(dialog.getByLabel("HTTP(S) proxy", { exact: true })).toHaveValue("http://draft.invalid:8080");
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(dialog).toBeHidden();
    const saved = (await commands(page)).findLast((call) => call.command === (draft === "stored" ? "assign_local_stored_proxy" : "set_local_account_proxy"));
    expect(saved?.args).toEqual({ input: draft === "stored"
      ? { accountId, proxyId: "proxy_synthetic_2" }
      : { accountId, proxyUrl: "http://draft.invalid:8080", bypassCommonProxy: false } });
  });
}

test("removing a draft's stored proxy never silently selects a different endpoint", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, proxyCount: 2 });
  await page.clock.install();
  await openConnections(page);
  await page.locator(".account-card").first().locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: /^Proxy:/ }).click();
  const dialog = page.getByRole("dialog", { name: "Account proxy", exact: true });
  await dialog.getByRole("radio", { name: /^Choose from storage/ }).click();
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
  await page.evaluate(async () => {
    await (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<unknown> } })
      .__TAURI_INTERNALS__.invoke("delete_local_stored_proxy", { proxyId: "proxy_synthetic_1" });
  });
  await emitTauriEvent(page, "zenith-proxy-pool-changed", null);
  await page.clock.runFor(250);
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  await dialog.getByRole("button", { name: /^Choose from storage:/ }).click();
  await page.getByRole("listbox").locator('[data-value="proxy_synthetic_2"]').click();
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
});

test("proxy renaming follows a clean label and preserves typing during background refresh", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, proxyCount: 2 });
  await page.clock.install();
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies", exact: true }).click();
  const row = page.locator(".proxy-storage-row").filter({ hasText: "proxy-1.example.test" });
  await row.locator("summary").click();
  await page.getByRole("menuitem", { name: "Rename proxy", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const input = dialog.getByRole("textbox");
  const rename = async (label: string) => {
    await page.evaluate(async (nextLabel) => {
      await (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<unknown> } })
        .__TAURI_INTERNALS__.invoke("rename_local_stored_proxy", { proxyId: "proxy_synthetic_1", label: nextLabel });
    }, label);
    await emitTauriEvent(page, "zenith-proxy-pool-changed", null);
    await page.clock.runFor(250);
  };
  await rename("External label");
  await expect(input).toHaveValue("External label");
  await input.fill("Unsaved label");
  await rename("Another external label");
  await expect(row).toContainText("Another external label");
  await expect(input).toHaveValue("Unsaved label");
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(row).toContainText("Unsaved label");
});

for (const state of [
  { label: "Ready for requests", options: {} },
  { label: "Saved outside the pool", options: { poolMembers: false } },
  { label: "Disabled", options: { sourceEnabled: false } },
  { label: "Key not saved", options: { sourceSecretAvailable: false } },
  { label: "Unavailable", options: { sourceOperationalStatus: "unavailable" } },
  { label: "Finishing requests", options: { sourceDraining: true } },
  { label: "Source error", options: { sourceErrorCode: "HTTP 401 synthetic failure" } },
] satisfies Array<{ label: string; options: MockOptions }>) {
  test(`API source shows ${state.label} with ${JSON.stringify(state.options)}`, async ({ page }) => {
    await installTauriMock(page, { populated: true, ...state.options });
    await openConnections(page);
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    const card = page.locator(".source-card").first();
    await card.locator(".account-kind-icon").hover();
    await expect(page.getByRole("tooltip")).toContainText(state.label);
    await expect(page.getByRole("tooltip")).not.toContainText("In rotation");
    if ("sourceEnabled" in state.options || "sourceSecretAvailable" in state.options) {
      await expect(card.getByRole("button", { name: "Launch", exact: true })).toBeDisabled();
    }
    expect((await commands(page)).some((call) => call.command.startsWith("launch_"))).toBe(false);
  });
}

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["light", "dark"] as const) {
    test(`compact proxy cards retain actions and selection ${locale} ${theme}`, async ({ page }) => {
      const russian = locale === "ru";
      await installTauriMock(page, { locale, theme, populated: true, proxyCount: 3, accountCount: 3 });
      await page.goto("/");
      await page.getByRole("button", { name: russian ? "Подключения" : "Connections", exact: true }).click();
      await page.getByRole("tab", { name: russian ? "Прокси" : "Proxies", exact: true }).click();
      const cards = page.locator(".proxy-storage-row.account-card");
      await expect(cards).toHaveCount(3);
      const card = cards.first();
      await expect(card.locator(".account-card-actions button")).toHaveCount(3);
      const selection = card.getByRole("checkbox");
      await selection.check();
      await expect(card).toHaveClass(/selected/);
      await selection.uncheck();
      await expect(card.getByRole("button", { name: russian ? "Часовой пояс прокси" : "Proxy timezone", exact: true })).toHaveCount(0);
      await card.locator(".account-row-menu summary").click();
      await expect(card.getByRole("menuitem")).toHaveText(russian
        ? ["Название прокси", "Экспортировать", "Удалить"] : ["Rename proxy", "Export", "Delete"]);
      await page.keyboard.press("Escape");
      await expect(card).not.toContainText("203.0.113.42");
      await expect(card).not.toContainText("Europe/Amsterdam");
      await expect(card.locator(".proxy-region")).toContainText(russian ? "Нидерланды" : "Netherlands");
      await expect(card.locator(".account-kind-icon")).toHaveAttribute("data-status", "ready");
      await expect(card.locator(".proxy-diagnostic-status")).toHaveCount(0);
      await expect(cards.nth(1).locator(".account-kind-icon")).toHaveAttribute("data-status", "ready");
      await expect(cards.nth(1)).not.toContainText("Europe/Amsterdam");
      await expect(cards.locator(".proxy-storage-location, .proxy-storage-timezone.unset, .proxy-storage-bindings > small")).toHaveCount(0);
      const boxes = await cards.evaluateAll((elements) => elements.map((element) => {
        const box = element.getBoundingClientRect();
        const footer = element.querySelector("footer")!.getBoundingClientRect();
        const header = element.querySelector(".account-card-main")!.getBoundingClientRect();
        return { top: box.top, headerBottom: header.bottom, bottom: footer.bottom, width: box.width };
      }));
      expect(boxes.every((box) => box.top === boxes[0]!.top && box.headerBottom === boxes[0]!.headerBottom && box.bottom === boxes[0]!.bottom && box.width < 400)).toBe(true);
      await page.mouse.move(1, 1);
      await page.screenshot({ path: `output/playwright/proxy-cards-${locale}-${theme}.png`, animations: "disabled" });
      const calls = await commands(page);
      expect(calls.filter((call) => call.command === "check_local_stored_proxy")).toHaveLength(0);
      expect(calls.some((call) => ["set_local_stored_proxy_accounts", "set_local_account_proxy"].includes(call.command))).toBe(false);
    });
  }
}

test("proxy choices use native keyboard controls and disable unavailable routes", async ({ page }) => {
  await installTauriMock(page, { populated: true, accountCount: 3, proxyCount: 0, accountProxyRequired: true });
  await openConnections(page);
  await page.locator(".account-card").filter({ hasText: "Backup account" }).locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: "Proxy: No proxy", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Account proxy" });
  const choices = dialog.getByRole("group", { name: "Account route" });
  await expect(choices.getByRole("radio")).toHaveCount(5);
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  for (const name of ["No proxy", "Assign automatically", "Choose from storage"]) {
    await expect(choices.getByRole("radio", { name: new RegExp(`^${name}`) })).toBeDisabled();
  }
  const custom = choices.getByRole("radio", { name: /^Add a new proxy/ });
  await custom.focus();
  await page.keyboard.press("Space");
  await expect(custom).toBeChecked();
  await expect(dialog.getByLabel("HTTP(S) proxy", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  expect((await commands(page)).some((call) => call.command === "set_local_account_proxy")).toBe(false);
});

for (const theme of ["light", "dark"] as const) {
  test(`API source cards distinguish saved and disabled and keep Launch in the footer (${theme})`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", theme, populated: true, poolMembers: false });
    await openConnections(page);
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    const card = page.locator(".source-card").first();
    const icon = card.locator(".account-kind-icon");
    await expect(icon).toHaveAttribute("data-status", "saved");
    const color = await icon.evaluate(el => getComputedStyle(el).color);
    await expect(card.locator(".account-card-actions").getByRole("button", { name: "Launch", exact: true })).toBeEnabled();
    await expect(card.getByRole("button", { name: "Edit", exact: true })).toHaveCount(0);
    await sourceMenu(card).click();
    await expect(card.getByRole("menuitem")).toHaveText(["Edit", "Disable", "Delete"]);
    await card.getByRole("menuitem", { name: "Edit", exact: true }).click();
    await expect(page.getByRole("dialog", { name: "Edit source" })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(sourceMenu(card)).toBeFocused();
    await sourceMenu(card).click();
    await card.getByRole("menuitem", { name: "Disable", exact: true }).click();
    await expect(icon).toHaveAttribute("data-status", "disabled");
    await expect(icon).not.toHaveCSS("color", color);
  });
}

test("proxy choices retain a selected stored endpoint before saving", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  await openConnections(page);
  await page.locator(".account-card").first().locator(".account-row-menu summary").click();
  await page.getByRole("menuitem", { name: "Proxy: Common", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Account proxy" });
  const chooseAction = async (name: string) => {
    await dialog.getByRole("radio", { name: new RegExp(`^${name}`) }).click();
  };
  await chooseAction("Choose from storage");
  await dialog.getByRole("button", { name: /^Choose from storage:/ }).click();
  await page.getByRole("listbox").locator('[data-value="proxy_synthetic_2"]').click();
  await chooseAction("No proxy");
  await expect(dialog.getByRole("button", { name: /^Choose from storage:/ })).toHaveCount(0);
  await chooseAction("Choose from storage");
  await expect(dialog.getByRole("button", { name: /^Choose from storage:/ })).toHaveAttribute("data-value", "proxy_synthetic_2");
  expect((await commands(page)).some((call) => call.command === "assign_local_stored_proxy")).toBe(false);
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toBeHidden();
  expect((await commands(page)).findLast((call) => call.command === "assign_local_stored_proxy")?.args).toEqual({ input: { accountId: "account_synthetic", proxyId: "proxy_synthetic_2" } });
});

test("manual proxy checks refresh host observations and keep account assignments", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2, proxyCheckDelayMs: 1500 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies" }).click();
  const row = page.locator(".proxy-storage-row").first();
  const status = row.locator(".account-kind-icon");
  await expect(row).not.toContainText("Declared:");
  await expect(row).not.toContainText("Not checked yet");
  await row.getByRole("button", { name: "Test proxy", exact: true }).click();
  await expect(row.getByRole("button", { name: "Test proxy", exact: true })).toBeDisabled();
  await expect(status).toHaveAttribute("aria-label", "Checking connection…");
  await expect(status).toHaveAttribute("data-status", "info");
  await expect(row).toContainText("Netherlands");
  await expect(row).not.toContainText("203.0.113.42");
  await expect(row).not.toContainText("Europe/Amsterdam");
  await expect(row).toContainText("184 ms");
  await expect(status).toHaveAttribute("data-status", "ready");
  await expect(status).toHaveAttribute("aria-label", "Connection works");
  await expect(row.locator(".proxy-diagnostic-status")).toHaveCount(0);
  await status.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Connection works");
  await row.locator(".proxy-card-location").hover();
  await expect(page.getByRole("tooltip")).toContainText("Checked:");
  await expect(page.getByRole("tooltip")).toContainText("Europe/Amsterdam");
  await expect(page.getByRole("tooltip")).toContainText("203.0.113.42");
  const calls = await commands(page);
  expect(calls.filter((call) => call.command === "check_local_stored_proxy")).toEqual([
    { command: "check_local_stored_proxy", args: { proxyId: "proxy_synthetic_1" } },
  ]);
  expect(calls.some((call) => ["set_local_account_proxy", "set_local_stored_proxy_accounts", "start_local_gateway"].includes(call.command))).toBe(false);
  await page.getByRole("tab", { name: "Sources" }).click();
  await page.getByRole("tab", { name: "Proxies" }).click();
  await expect(page.locator(".proxy-storage-row").first().locator(".proxy-region")).toContainText("Netherlands");
  await page.locator(".proxy-storage-row .proxy-card-location").first().hover();
  await expect(page.getByRole("tooltip")).toContainText("203.0.113.42");
});

test("host proxy observations do not trigger renderer checks on tab changes", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 5, proxyCheckDelayMs: 200 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies" }).click();
  await page.getByRole("tab", { name: "Sources" }).click();
  await page.getByRole("tab", { name: "Proxies" }).click();
  await expect(page.locator('.proxy-card-location[data-state="success"]')).toHaveCount(5);
  const checkedIds = async () => (await commands(page))
    .filter((call) => call.command === "check_local_stored_proxy")
    .map((call) => call.args["proxyId"]).sort();
  expect(await checkedIds()).toEqual([]);
  await page.getByRole("tab", { name: "Sources" }).click();
  await page.getByRole("tab", { name: "Proxies" }).click();
  await expect(page.locator('.proxy-card-location[data-state="success"]')).toHaveCount(5);
  expect(await checkedIds()).toHaveLength(0);
});

test("import checks only new proxies and retains them after a failed check", async ({ page }, testInfo) => {
  await installTauriMock(page, { populated: true, proxyCount: 0, proxyCheckError: "proxy_check_timeout", proxyCheckDelayMs: 200 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies" }).click();
  await expect(page.getByText("Proxy storage is empty", { exact: true })).toBeVisible();
  const importButton = page.getByRole("button", { name: "Import", exact: true });
  await expect(importButton).toHaveCount(1);
  await expect(page.locator(".relay-page-header").getByRole("button", { name: "Import", exact: true })).toBeVisible();
  await importButton.click();
  const dialog = page.getByRole("dialog", { name: "Import proxies" });
  const input = dialog.getByLabel("One proxy per line");
  await expect(dialog.locator(".relay-dialog-header-actions")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Import", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Import 0", exact: true })).toHaveCount(0);
  await expect(input).toBeFocused();
  await expect(input).toHaveAttribute("rows", "5");
  await expect(input).toHaveCSS("-webkit-text-security", "disc");
  await dialog.screenshot({ path: testInfo.outputPath("proxy-import-desktop.png") });
  await input.fill("proxy-new.example.test:1234:user:synthetic-password\nproxy-new.example.test:1234:user:synthetic-password");
  await dialog.getByRole("button", { name: "Reveal", exact: true }).click();
  await expect(input).toHaveCSS("-webkit-text-security", "none");
  await dialog.getByRole("button", { name: "Hide", exact: true }).click();
  await expect(input).toHaveCSS("-webkit-text-security", "disc");
  await expect(dialog.getByLabel("Check after adding")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Import 2", exact: true }).click();
  await expect(dialog).toContainText("Added 1; skipped 1 duplicate(s).");
  await expect(dialog).toContainText("Check failed");
  await expect(dialog).toContainText("No response within 12 seconds");
  await expect(dialog).not.toContainText("synthetic-password");
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(importButton).toBeFocused();
  await expect(page.locator(".proxy-storage-row")).toHaveCount(1);
  await expect(page.locator(".proxy-storage-row .account-kind-icon")).toHaveAttribute("aria-label", "Check failed");
  await expect(page.locator(".proxy-storage-row .account-kind-icon")).toHaveAttribute("data-status", "error");
  await page.locator(".proxy-storage-row .proxy-card-location").hover();
  await expect(page.getByRole("tooltip")).toContainText("No response within 12 seconds");
  expect((await commands(page)).filter((call) => call.command === "check_local_stored_proxy")).toHaveLength(0);
});

test("proxy import determines timezone without extra controls or a manual save", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 0, proxyCheckDelayMs: 200 });
  await openConnections(page);
  await page.getByRole("tab", { name: "Proxies" }).click();
  await page.getByRole("button", { name: "Import", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Import proxies" });
  await dialog.getByLabel("One proxy per line").fill("proxy-new.example.test:1234:user:synthetic-password");
  await expect(dialog.getByLabel("Check after adding")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Import 1", exact: true }).click();
  await expect(dialog).toContainText("Connection works");
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await page.locator(".proxy-storage-row .proxy-card-location").first().hover();
  await expect(page.getByRole("tooltip")).toContainText("Europe/Amsterdam");
  expect((await commands(page)).filter((call) => call.command === "check_local_stored_proxy")).toHaveLength(0);
});

for (const mode of ["local"] as const) {
  test(`source bulk actions retain the filter and change only selected pool members in ${mode}`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true, sourceCount: 3 });
    await openConnections(page);
    await page.getByRole("tab", { name: "Sources", exact: true }).click();
    const cards = page.locator(".source-card");
    await expect(cards).toHaveCount(3);
    const toolbar = page.locator(".sources-controls");
    const search = toolbar.getByRole("searchbox", { name: "Search", exact: true });
    await search.fill("Backup API");
    await expect(cards).toHaveCount(2);
    await cards.nth(0).getByRole("checkbox", { name: "Select Backup API 1" }).check();
    await cards.nth(1).getByRole("checkbox", { name: "Select Backup API 2" }).check();
    await expect(toolbar.getByRole("status")).toHaveText("2 selected");
    await expect(search).toHaveCount(0);
    await checkSourceMenu(toolbar.locator('summary[aria-haspopup="menu"]'), {
      refresh: "Refresh API data", play: "Enable", pause: "Disable", trash: "Delete",
    }, expect);
    await toolbar.getByRole("button", { name: "Remove from pool", exact: true }).click();
    await expect(cards).toHaveCount(2);
    await expect(cards.nth(0)).toHaveAttribute("data-in-pool", "false");
    await expect(cards.nth(1)).toHaveAttribute("data-in-pool", "false");
    await toolbar.getByRole("button", { name: "Clear selection", exact: true }).click();
    await expect(toolbar.getByRole("status")).toHaveCount(0);
    await expect(search).toHaveValue("Backup API");
    await search.fill("");
    await expect(cards).toHaveCount(3);
    await expect(cards.filter({ hasText: "Example compatible API" })).toHaveAttribute("data-in-pool", "true");
    await expect(cards.filter({ hasText: "Backup API 1" })).toHaveAttribute("data-in-pool", "false");
    await expect(cards.filter({ hasText: "Backup API 2" })).toHaveAttribute("data-in-pool", "false");
  });
}

async function expectDialogFits(page: Page) {
  const dialog = page.getByRole("dialog");
  expect(await dialog.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const body = element.querySelector(".relay-dialog-body")!;
    const footer = element.querySelector("footer")!.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 34 && rect.bottom <= innerHeight
      && body.scrollWidth <= body.clientWidth && footer.bottom <= innerHeight;
  })).toBe(true);
}

for (const theme of ["light", "dark"] as const) {
  for (const viewport of [{ width: 1160, height: 760 }, { width: 840, height: 560 }, { width: 390, height: 844 }]) {
    test(`connections workspace ${theme} ${viewport.width}`, async ({ page }) => {
      await installTauriMock(page, { locale: "ru", theme, populated: true, sourceCount: 2, proxyCount: 3, accountCount: 3 });
      await page.setViewportSize(viewport);
      await page.goto("/");
      await page.getByRole("button", { name: "Подключения", exact: true }).click();
      await expect(page.locator("#splash-screen")).toHaveCount(0);
      const capture = async (name: string) => {
        await page.mouse.move(1, 1);
        await page.screenshot({ path: `output/playwright/connections-${name}-${theme}-${viewport.width}.png`, animations: "disabled" });
      };
      await page.locator(".account-card").first().locator(".account-row-menu summary").click();
      await page.getByRole("menuitem", { name: /^Прокси:/ }).click();
      await expectDialogFits(page);
      await expect(page.getByRole("group", { name: "Маршрут аккаунта" })).toBeVisible();
      await capture("proxy-account");
      await page.getByRole("dialog").getByRole("button", { name: "Отмена", exact: true }).click();
      await page.getByRole("tab", { name: "Источники API", exact: true }).click();
      expect(await page.locator(".source-cards").evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      if (viewport.width > 620) {
        const alignment = await page.locator(".source-card").evaluateAll((elements) => elements.map((element) => ({
          header: element.querySelector(".account-card-main")!.getBoundingClientRect().bottom,
          footer: element.querySelector("footer")!.getBoundingClientRect().bottom,
        })));
        expect(alignment.every((card) => card.header === alignment[0]!.header && card.footer === alignment[0]!.footer)).toBe(true);
      }
      await capture("sources");
      await editSource(page.locator(".source-card").first(), "Изменить");
      await expectDialogFits(page);
      await capture("source-editor");
      await page.getByRole("dialog").getByRole("tab", { name: "Цены", exact: true }).click();
      const prices = page.locator(".source-price-group").first();
      if (await prices.getAttribute("open") == null) await prices.locator("summary").click();
      await expect(prices.locator(".source-price-row").first()).toBeVisible();
      await expectDialogFits(page);
      await capture("source-prices");
      await page.getByRole("dialog").getByRole("button", { name: "Закрыть", exact: true }).click();
      await page.getByRole("tab", { name: "Прокси", exact: true }).click();
      await expect(page.locator(".proxy-storage-row.account-card")).toHaveCount(3);
      expect(await page.locator(".proxy-storage-list").evaluate((element) => getComputedStyle(element).gridTemplateColumns.split(" ").length)).toBe(viewport.width <= 620 ? 1 : viewport.width <= 900 ? 2 : 3);
      await page.locator(".proxy-storage-row").first().getByRole("button", { name: "Проверить прокси", exact: true }).click();
      await expect(page.locator(".proxy-storage-row .proxy-card-location").first()).toHaveAttribute("data-state", "success");
      await expect(page.locator(".proxy-storage-row").first()).not.toContainText("203.0.113.42");
      expect(await page.locator(".proxy-storage-row").evaluateAll((rows) => rows.every((row) => row.scrollWidth <= row.clientWidth))).toBe(true);
      await capture("proxies");
      await page.getByRole("button", { name: "Управлять привязанными аккаунтами" }).first().click();
      await expectDialogFits(page);
      await capture("proxy-accounts");
      await page.getByRole("dialog").getByRole("button", { name: "Отмена", exact: true }).click();
      await page.getByRole("button", { name: "Импортировать", exact: true }).click();
      await expectDialogFits(page);
      await capture("proxy-import");
      await page.getByRole("dialog").getByLabel("Каждый прокси с новой строки").fill("http://proxy-new.example.test:1234");
      await page.getByRole("dialog").getByRole("button", { name: /Импортировать.*1/ }).click();
      await expect(page.getByRole("dialog")).toContainText("203.0.113.42");
      await expectDialogFits(page);
      await capture("proxy-result");
      await page.getByRole("dialog").getByRole("button", { name: "Готово", exact: true }).click();
      await page.getByRole("tab", { name: "Автоматизация", exact: true }).click();
      await expect(page.locator(".connections-toolbar")).toHaveCount(0);
      expect(await page.getByRole("table", { name: "Автоматизация" }).evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      await expect(page.getByRole("button", { name: "Запустить готовые проверки" })).toHaveCount(0);
      await expect(page.locator(".automation-list").getByRole("button", { name: "Проверить" })).toHaveCount(0);
      await capture("automations");
      await page.getByRole("button", { name: "Добавить автоматизацию", exact: true }).click();
      await expectDialogFits(page);
      await expect(page.getByRole("dialog").getByRole("button", { name: /^(Автоматически|Вручную)$/ })).toHaveCount(0);
      await capture("automation-editor");
      await page.getByRole("dialog").screenshot({ path: `output/playwright/automation-type-dialog-${theme}-${viewport.width}.png`, animations: "disabled" });
      await page.getByRole("dialog").getByText("Сбросить недельную квоту", { exact: true }).click();
      await expectDialogFits(page);
      await expect(page.getByRole("dialog").getByRole("button", { name: /^Модель:/ })).toHaveCount(0);
      await capture("automation-weekly-editor");
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    });
  }
}
