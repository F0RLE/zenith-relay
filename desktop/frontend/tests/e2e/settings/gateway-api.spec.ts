import { expect, test, type Page } from "../../support/bun-playwright";
import { installTauriMock, type MockOptions } from "../tauri-mock";
import type { RuntimeSnapshot } from "@/features/relay/api/types";

async function openApi(page: Page, options: MockOptions = {}) {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, ...options });
  await page.goto("/");
  await page.getByRole("button", { name: options.locale === "ru" ? "Доступ" : "Access", exact: true }).click();
  await expect(page.locator(".gateway-page")).toBeVisible();
}

function keyCommands(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.filter(({ command }) => /^(reveal|rotate)_(local|remote)_gateway_api_key$/.test(command)).map(({ command }) => command));
}

for (const mode of ["local"] as const) {
  test(`${mode} API copies credentials only on request and confirms key replacement`, async ({ page }) => {
    await openApi(page, { mode });
    const tab = page.getByRole("region", { name: "Local API", exact: true });
    await expect(tab.getByRole("menu")).toHaveCount(0);
    const address = await tab.locator(".gateway-api-address").innerText();
    await tab.getByRole("button", { name: "Copy address", exact: true }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(address);
    expect(await keyCommands(page)).toEqual([]);
    const copyKey = tab.getByRole("button", { name: "Copy key", exact: true });
    await copyKey.click();
    await expect(copyKey).toBeEnabled();
    const prefix = mode === "local" ? "zlr" : "zrs";
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`${prefix}_synthetic_${mode}_gateway_key`);
    expect(await keyCommands(page)).toEqual([`reveal_${mode}_gateway_api_key`]);
    await expect(tab).not.toContainText("synthetic");

    const rotate = page.getByRole("button", { name: "Reissue API key" });
    await rotate.click();
    const confirmation = page.getByRole("dialog", { name: "Reissue API key" });
    await expect(tab.getByRole("menu")).toHaveCount(0);
    await confirmation.getByRole("button", { name: "Cancel", exact: true }).click();
    expect(await keyCommands(page)).toEqual([`reveal_${mode}_gateway_api_key`]);
    await rotate.click();
    await confirmation.getByRole("button", { name: "Reissue API key", exact: true }).click();
    await expect.poll(() => keyCommands(page)).toEqual([`reveal_${mode}_gateway_api_key`, `rotate_${mode}_gateway_api_key`]);
    await expect(copyKey).toBeEnabled();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(`${prefix}_synthetic_rotated_gateway_key`);
    await expect(tab).not.toContainText("synthetic");
  });
}

for (const running of [true, false]) {
  test(`API port changes are explicit and validated while ${running ? "running" : "stopped"}`, async ({ page }) => {
    await openApi(page, { gatewayRunning: running });
    const tab = page.locator(".integrations-page");
    await expect(tab.getByRole("spinbutton")).toHaveCount(0);
    await tab.getByRole("button", { name: "Port and network" }).click();
    const port = tab.getByRole("spinbutton", { name: "Port", exact: true });
    const save = tab.getByRole("button", { name: running ? "Save and restart" : "Save", exact: true });
    const portCalls = () => page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { port?: number } }>;
    }).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "update_local_gateway_port").map(({ args }) => args.port));
    await expect(save).toBeDisabled();
    await port.press("Enter");
    for (const value of ["", "1023", "65536", "14998.5"]) {
      await port.fill(value);
      await expect(save).toBeDisabled();
      await port.press("Enter");
    }
    expect(await portCalls()).toEqual([]);
    await port.fill("15001");
    await expect(save).toBeEnabled();
    await expect(tab.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:14998/v1");
    if (running) await expect(tab.getByText("Saving will restart the API at the new address.")).toBeVisible();
    await port.press("Enter");
    await expect(tab.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:15001/v1");
    await expect(save).toBeDisabled();
    expect(await portCalls()).toEqual([15001]);
    await expect(tab.locator(".gateway-api-status")).toHaveText(running ? "Local API running" : "Local API stopped");
  });
}


test("a failed launch and a live sync failure offer different recovery actions", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 });
  await openApi(page, { gatewayRunning: false });
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let attempts = 0;
    let synced = false;
    internals.invoke = async (command, args, options) => {
      if (command === "start_local_gateway" && ++attempts === 1) {
        throw { code: "gateway_unavailable", message: "Synthetic bind failure" };
      }
      const result = await invoke(command, args, options);
      if (command === "start_local_gateway") {
        throw { code: "invalid_state", message: "Synthetic post-bind failure" };
      }
      if (command === "restart_local_gateway") synced = true;
      if (command === "get_local_runtime_state" && attempts) {
        const snapshot = result as RuntimeSnapshot;
        if (attempts === 1) {
          snapshot.gateway.lifecycle = { state: "failed", reason: "portInUse" };
          snapshot.warnings.push("gateway_configured_but_not_running");
        } else {
          snapshot.gateway.lifecycle = !snapshot.gateway.running ? { state: "stopped" }
            : synced ? { state: "running" } : { state: "degraded", reason: "accountSync" };
          snapshot.warnings.push("usage_persistence_failed", "response_affinity_persistence_failed");
        }
      }
      return result;
    };
  });
  const tab = page.locator(".integrations-page");
  const start = tab.getByRole("button", { name: "Start API", exact: true });
  const status = tab.locator(".gateway-api-status");
  await start.click();
  await expect(status).toHaveText("Local API unavailable");
  await expect(tab.getByText(/port was in use/)).toBeVisible();
  await expect(start).toBeInViewport();
  await start.click();
  await expect(status).toHaveText("Local API running with limitations");
  await expect(tab.getByText(/account states may be out of date/)).toBeVisible();
  await expect(tab.getByText(/port was in use/)).toHaveCount(0);
  await tab.getByRole("button", { name: "Restart API", exact: true }).click();
  await expect(status).toHaveText("Local API running");
  await expect(tab.getByText(/account states may be out of date/)).toHaveCount(0);
  await expect(tab.getByText(/Some usage records/)).toBeVisible();
  await expect(tab.getByText(/Some conversation links/)).toBeVisible();
  await expect(tab).not.toContainText("persistence_failed");
  await tab.getByRole("button", { name: "Stop API", exact: true }).click();
  await expect(status).toHaveText("Local API stopped");
});

test("a failed port update preserves the current address and the editable draft", async ({ page }) => {
  await openApi(page);
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let failNextSave = true;
    internals.invoke = async (command, args, options) => {
      if (command === "update_local_gateway_port" && failNextSave) {
        failNextSave = false;
        throw { code: "gateway_unavailable", message: "Synthetic port conflict" };
      }
      return invoke(command, args, options);
    };
  });
  const tab = page.locator(".integrations-page");
  await tab.getByRole("button", { name: "Port and network" }).click();
  const port = tab.getByRole("spinbutton", { name: "Port", exact: true });
  const save = tab.getByRole("button", { name: "Save and restart", exact: true });
  await port.fill("15001");
  await save.click();
  await expect(page.locator(".global-feedback.error")).toBeVisible();
  await expect(port).toHaveValue("15001");
  await expect(tab.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:14998/v1");
  await expect(save).toBeEnabled();
  await port.fill("15002");
  await save.click();
  await expect(tab.locator(".gateway-api-address")).toHaveText("http://127.0.0.1:15002/v1");
  await expect(save).toBeDisabled();
});

for (const theme of ["light", "dark"] as const) {
  for (const width of [1160, 840, 390]) {
    test(`API connection layout ${theme} ${width}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 800 });
      await openApi(page, { locale: "ru", theme, accountCount: 4 });
      const tab = page.getByRole("region", { name: "Локальный API", exact: true });
      await expect(tab.getByRole("button", { name: "Копировать адрес", exact: true })).toBeInViewport();
      await expect(tab.getByRole("button", { name: "Копировать ключ", exact: true })).toBeInViewport();
      const overflow = await tab.evaluate((element) => Array.from(element.querySelectorAll("div, form, code, input, button, h3, p")).flatMap((node) => {
        if (!node.getClientRects().length) return [];
        const rect = node.getBoundingClientRect();
        if (node.scrollWidth <= node.clientWidth + 1 && rect.left >= 0 && rect.right <= innerWidth) return [];
        return [{ tag: node.tagName, className: node.className, width: node.clientWidth, scrollWidth: node.scrollWidth, left: rect.left, right: rect.right, viewportWidth: innerWidth }];
      }));
      expect(overflow).toEqual([]);
      await page.locator(".gateway-page").screenshot({ path: `output/playwright/gateway-api-${theme}-${width}.png` });
      await page.getByRole("button", { name: "Порт и сеть" }).click();
      const network = page.getByRole("dialog", { name: "Порт и сеть" });
      await expect(network.getByRole("spinbutton", { name: "Порт", exact: true })).toBeInViewport();
      await expect(network).toBeInViewport({ ratio: 1 });
      await page.keyboard.press("Escape");
      await page.getByRole("button", { name: "Сменить API-ключ" }).click();
      const dialog = page.getByRole("dialog", { name: "Сменить API-ключ" });
      await expect(dialog).toBeInViewport();
      expect(await dialog.evaluate((element) => {
        const rect = element.getBoundingClientRect();
        return rect.left >= 0 && rect.right <= innerWidth;
      })).toBe(true);
      await page.screenshot({ path: `output/playwright/gateway-api-confirm-${theme}-${width}.png` });
    });
  }
}
