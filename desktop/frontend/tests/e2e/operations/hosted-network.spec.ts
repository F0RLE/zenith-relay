import { expect, test, type Page } from "../../bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { openGatewayApi } from "./helpers";

const calls = (page: Page) => page.evaluate(() => (window as unknown as {
  __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
}).__TAURI_TEST_INVOKES__);

for (const locale of ["en", "ru"] as const) {
  test(`${locale} API key presentation stays ungrouped and copies the original key`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale, populated: true, gatewayRunning: true });
    await page.goto("/");
    await page.getByRole("button", { name: locale === "ru" ? "Доступ" : "Access", exact: true }).click();
    await page.getByRole("tab", { name: locale === "ru" ? "Локальный API" : "Local API", exact: true }).click();
    const local = page.locator(".gateway-api-local");
    await expect(local.locator(".gateway-api-secret")).toHaveText("••••••••••••");
    await expect(local.locator(".gateway-api-key > p")).toHaveCount(0);
    await local.getByRole("button", { name: locale === "ru" ? "Копировать ключ" : "Copy key", exact: true }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("zlr_synthetic_local_gateway_key");
    await local.screenshot({ path: `output/playwright/api-key-${locale}-desktop.png` });
    await page.setViewportSize({ width: 390, height: 844 });
    await local.screenshot({ path: `output/playwright/api-key-${locale}-mobile.png` });
    await expect.poll(() => local.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
  });

  test(`${locale} disconnected Hosted centers pairing and leaves the local API running`, async ({ page }, info) => {
    await installTauriMock(page, { mode: "local", locale, theme: locale === "ru" ? "dark" : "light", populated: true, gatewayRunning: true });
    await page.goto("/");
    const computer = locale === "ru" ? "На устройстве" : "Computer";
    const hosted = locale === "ru" ? "На сервере" : "Relay Hosted";
    await page.locator(".mode-picker-trigger").click();
    await expect(page.getByRole("menuitemradio")).toHaveText([computer, hosted]);
    await page.getByRole("menuitemradio", { name: hosted, exact: true }).click();
    const settings = locale === "ru" ? "Настройки" : "Settings";
    const help = locale === "ru" ? "Помощь" : "Help";
    const collapse = locale === "ru" ? "Свернуть боковую панель" : "Collapse sidebar";
    const expand = locale === "ru" ? "Развернуть боковую панель" : "Expand sidebar";
    const title = locale === "ru" ? "Подключите сервер" : "Connect to a Hosted server";
    const openSettings = locale === "ru" ? "Открыть настройки" : "Open settings";
    const prompt = page.locator(".hosted-connect-prompt");
    await expect(prompt.getByRole("heading", { name: title, exact: true })).toBeVisible();
    const utilities = page.locator(".sidebar-nav-utilities");
    const footer = page.locator(".sidebar-footer");
    await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
    await expect(page.locator(".relay-content .relay-page-header")).toHaveCount(0);
    await expect(utilities.getByRole("button")).toHaveText([settings]);
    await expect(footer.locator(".sidebar-version")).toBeVisible();
    for (const [width, height] of [[1160, 760], [840, 560]] as const) {
      await page.setViewportSize({ width, height });
      await expect(footer.getByRole("button", { name: width === 1160 ? collapse : expand })).toBeVisible();
      const offset = await prompt.evaluate(node => {
        const pane = node.closest(".relay-content")!.getBoundingClientRect();
        const box = node.getBoundingClientRect();
        return Math.max(Math.abs(box.x + box.width / 2 - (pane.x + pane.width / 2)),
          Math.abs(box.y + box.height / 2 - (pane.y + pane.height / 2)));
      });
      expect(offset, `Hosted prompt centering at ${width}×${height}`).toBeLessThanOrEqual(1);
      await page.screenshot({ path: info.outputPath(`hosted-connect-${locale}-${width}.png`) });
    }
    await footer.getByRole("button", { name: expand }).click();
    await expect(footer.getByRole("button", { name: collapse })).toBeVisible();
    await footer.getByRole("button", { name: collapse }).click();
    await prompt.getByRole("button", { name: openSettings, exact: true }).press("Enter");
    await expect(page.getByRole("heading", { name: settings, exact: true })).toBeVisible();
    await page.locator(".relay-sidebar").getByRole("button", { name: help, exact: true }).click();
    await expect(page.locator(".relay-page-header").getByRole("heading", { name: help, exact: true })).toBeVisible();
    await utilities.getByRole("button", { name: settings, exact: true }).click();
    await expect(page.getByRole("heading", { name: settings, exact: true })).toBeVisible();
    await expect(utilities.getByRole("button", { name: settings, exact: true })).toHaveAttribute("aria-current", "page");
    await expect(page.getByRole("button", { name: locale === "ru" ? "Проверить сервер" : "Review server" })).toBeDisabled();
    await expect.poll(() => page.evaluate(() => localStorage.getItem("relay.mode"))).toBe("hosted");
    expect((await calls(page)).some(({ command }) => ["stop_local_gateway", "prepare_hosted_device", "get_relay_storage_info", "get_diagnostic_settings"].includes(command) ||
      command.startsWith("read_hosted_") || command.startsWith("get_remote_"))).toBe(false);

    await expect(page.getByRole("button", {name:locale === "ru" ? "Открыть демо" : "Open demo"})).toHaveCount(0);
    await page.locator(".mode-picker-trigger").click();
    await page.getByRole("menuitemradio", { name: computer, exact: true }).click();
    await expect(page.getByRole("button", { name: locale === "ru" ? "Остановить API" : "Stop API", exact: true })).toBeVisible();
  });

  test(`${locale} Hosted invitation uses a compact form with on-demand help`, async ({ page }, info) => {
    const ru = locale === "ru";
    await installTauriMock(page, { mode: "hosted", locale, theme: ru ? "dark" : "light" });
    await page.goto("/");
    await page.getByRole("button", { name: ru ? "Открыть настройки" : "Open settings", exact: true }).click();
    const form = page.locator(".hosted-invitation-form");
    const card = form.locator("xpath=ancestor::section[1]");
    const input = form.getByRole("textbox", { name: ru ? "Приглашение" : "Invitation", exact: true });
    const submit = form.getByRole("button", { name: ru ? "Проверить сервер" : "Review server", exact: true });
    const help = form.getByRole("button", { name: ru ? "Где взять приглашение" : "Where to find the invitation", exact: true });
    const description = ru ? "Скопируйте приглашение из раздела «Подключения» на сервере." : "Copy the invitation from the server’s Connections page.";
    const tip = page.getByRole("tooltip").filter({ hasText: description });
    await expect(submit).toBeDisabled();
    await expect(page.getByText(description, { exact: true })).toHaveCount(0);
    await form.locator("label").click();
    await expect(input).toBeFocused();
    await input.blur();
    await card.screenshot({ path: info.outputPath(`hosted-pairing-${locale}.png`) });

    await help.hover();
    await expect(tip).toHaveCSS("opacity", "1");
    await page.keyboard.press("Escape");
    await expect(tip).toHaveCount(0);
    await help.click();
    await expect(tip).toHaveAttribute("data-instant", "true");
    await expect(help).toHaveAccessibleDescription(description);
    await expect(tip).toHaveCSS("opacity", "1");
    await page.screenshot({ path: info.outputPath(`hosted-pairing-hint-${locale}.png`) });
    await input.click();
    await expect(tip).toHaveCount(0);
    await input.press("Shift+Tab");
    await expect(help).toBeFocused();
    await expect(tip).toBeVisible();
    await help.press("Escape");
    await expect(tip).toHaveCount(0);

    for (const width of [1160, 480, 320]) {
      await page.setViewportSize({ width, height: 760 });
      if (width < 1160) await expect(page.locator(".relay-shell")).toHaveClass(/sidebar-collapsed/);
      const field = (await input.boundingBox())!;
      const button = (await submit.boundingBox())!;
      const row = (await form.boundingBox())!;
      expect(Math.abs(button.x + button.width - row.x - row.width)).toBeLessThanOrEqual(1);
      if (width === 320) {
        expect(button.y).toBeGreaterThanOrEqual(field.y + field.height);
      } else {
        expect(button.x).toBeGreaterThanOrEqual(field.x + field.width);
        expect(Math.abs(button.y + button.height / 2 - field.y - field.height / 2)).toBeLessThanOrEqual(1);
      }
      expect(await form.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      if (width === 480) await card.screenshot({ path: info.outputPath(`hosted-pairing-${locale}-narrow.png`) });
    }
  });
}

test("Hosted startup does not load either runtime", async ({ page }) => {
  await installTauriMock(page, { mode: "hosted", locale: "en", populated: true });
  await page.goto("/");
  await page.locator(".sidebar-nav-utilities").getByRole("button", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("button", { name: "Review server" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Open demo", exact: true })).toHaveCount(0);
  expect((await calls(page)).some(({ command }) => ["get_local_runtime_state","read_hosted_connections","prepare_hosted_device"].includes(command) || command.startsWith("get_remote_"))).toBe(false);
});

test("network sharing is opt-in, confirmed, and has a separate key", async ({ page }) => {
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"], { origin: "http://127.0.0.1:1420" });
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: false });
  await page.goto("/");
  await openGatewayApi(page);
  const sharing = page.getByRole("checkbox", { name: "Allow local network access", exact: true });
  await expect(sharing).not.toBeChecked();
  await expect(sharing).toBeEnabled();
  const portSettings = await page.locator(".gateway-api-settings").boundingBox();
  const networkSettings = await page.locator(".gateway-network-access").boundingBox();
  expect(portSettings && networkSettings && networkSettings.y >= portSettings.y + portSettings.height).toBeTruthy();
  const localAddress = await page.locator(".gateway-api-endpoint code").innerText();
  await page.getByRole("button", { name: "Copy key", exact: true }).click();
  const localKey = await page.evaluate(() => navigator.clipboard.readText());
  expect(localKey).toMatch(/^\S+$/);
  await sharing.click();
  const dialog = page.getByRole("dialog", { name: "Allow local network access", exact: true });
  await expect(dialog).toContainText("HTTP traffic is not encrypted");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(sharing).not.toBeChecked();
  expect((await calls(page)).filter(({ command }) => command === "update_local_network_access")).toHaveLength(0);

  await sharing.click();
  await dialog.getByRole("button", { name: "Enable", exact: true }).click();
  await expect(sharing).toBeChecked();
  await expect(page.locator(".gateway-network-details code")).toHaveText("http://192.168.1.10:14998/v1");
  await expect(page.locator(".gateway-api-secret")).toHaveText(["••••••••••••", "••••••••••••"]);
  await expect(page.locator(".gateway-api-endpoint code")).toHaveText(localAddress);
  await page.getByRole("button", { name: "Copy network API key", exact: true }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).not.toBe(localKey);
  expect(await page.evaluate(() => navigator.clipboard.readText())).toMatch(/^\S+$/);
  await page.locator(".gateway-network-details summary").click();
  await page.getByRole("menuitem", { name: "Reissue API key", exact: true }).click();
  await page.getByRole("dialog", { name: "Network API key", exact: true }).getByRole("button", { name: "Reissue API key", exact: true }).click();
  await expect.poll(async () => (await calls(page)).filter(({ command }) => command === "rotate_local_gateway_api_key").length).toBe(1);
  await page.getByRole("button", { name: "Copy key", exact: true }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(localKey);
  const fields = await page.locator(".gateway-network-details .gateway-api-value").evaluateAll((nodes) => nodes.map((node) => {
    const { top, bottom, left, right } = node.getBoundingClientRect();
    return { top, bottom, left, right };
  }));
  expect(fields).toHaveLength(2);
  expect(fields[0].right <= fields[1].left || fields[0].bottom <= fields[1].top).toBe(true);
  await page.screenshot({ path: "output/playwright/computer-network-api.png" });

  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.locator(".gateway-network-details").evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);

  await sharing.click();
  await expect(sharing).not.toBeChecked();
  const mutations = (await calls(page)).filter(({ command }) => command === "update_local_network_access");
  expect(mutations.map(({ args }) => args)).toEqual([
    { enabled: true, expectedEnabled: false }, { enabled: false, expectedEnabled: true },
  ]);
  expect((await calls(page)).find(({ command }) => command === "rotate_local_gateway_api_key")?.args).toEqual({ network: true });
});

test("failed network setting save never displays sharing as enabled", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await openGatewayApi(page);
  await page.evaluate(() => {
    const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    internals.invoke = (command, args, options) => command === "update_local_network_access"
      ? Promise.reject({ code: "gateway_unavailable", message: "Synthetic bind failure" })
      : invoke(command, args, options);
  });
  const sharing = page.getByRole("checkbox", { name: "Allow local network access", exact: true });
  await sharing.click();
  await page.getByRole("dialog", { name: "Allow local network access", exact: true }).getByRole("button", { name: "Enable", exact: true }).click();
  await expect(page.locator(".global-feedback.error")).toBeVisible();
  await expect(sharing).not.toBeChecked();
  await expect(page.locator(".gateway-network-details")).toHaveCount(0);
});

test("connection panel keeps port validation and start stop actions", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: false });
  await page.goto("/");
  await openGatewayApi(page);
  const port = page.getByRole("spinbutton", { name: "Port", exact: true });
  const save = page.getByRole("button", { name: "Save", exact: true });
  await expect(save).toBeDisabled();
  for (const invalid of ["", "1023", "65536", "14998.5"]) {
    await port.fill(invalid);
    await expect(save).toBeDisabled();
  }
  await port.fill("15432");
  await expect(save).toBeEnabled();
  await port.press("Enter");
  await expect(page.locator(".gateway-api-endpoint code")).toHaveText("http://127.0.0.1:15432/v1");
  await expect(save).toBeDisabled();
  expect((await calls(page)).filter(({ command }) => command === "update_local_gateway_port").map(({ args }) => args)).toEqual([{ port: 15432 }]);

  await page.getByRole("checkbox", { name: "Allow local network access", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Enable", exact: true }).click();
  await expect(page.locator(".gateway-network-details code")).toHaveText("http://192.168.1.10:15432/v1");
  await port.fill("15433");
  await port.press("Enter");
  await expect(page.locator(".gateway-network-details code")).toHaveText("http://192.168.1.10:15433/v1");

  const controls = page.locator(".gateway-api-controls");
  await controls.getByRole("button", { name: "Start API", exact: true }).click();
  await expect(page.locator(".gateway-api-status")).toContainText("API is running");
  await controls.getByRole("button", { name: "Stop API", exact: true }).click();
  await expect(controls.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
  expect((await calls(page)).filter(({ command }) => command === "start_local_gateway" || command === "stop_local_gateway").map(({ command }) => command)).toEqual(["start_local_gateway", "stop_local_gateway"]);
});

for (const state of ["load-failed", "address-unavailable"] as const) {
  test(`network connection panel handles ${state}`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await page.evaluate((state) => {
      const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const invoke = internals.invoke.bind(internals);
      internals.invoke = (command, args, options) => command === "get_local_network_access"
        ? state === "load-failed" ? Promise.reject(new Error("Synthetic network read failure")) : Promise.resolve({ enabled: true, addresses: [] })
        : invoke(command, args, options);
    }, state);
    await openGatewayApi(page);
    const network = page.locator(".gateway-network-access");
    const sharing = network.getByRole("checkbox");
    if (state === "load-failed") {
      await expect(network).toContainText("Could not read network settings");
      await expect(sharing).toBeDisabled();
      await expect(sharing).not.toBeChecked();
      await expect(network.locator(".gateway-network-details")).toHaveCount(0);
    } else {
      await expect(network).toContainText("No private IPv4 address detected");
      await expect(sharing).toBeChecked();
      await expect(network.locator(".gateway-api-field").first().getByRole("button")).toHaveCount(0);
      await expect(network.getByRole("button", { name: "Copy network API key", exact: true })).toBeEnabled();
    }
  });
}
