import { expect, test } from "../../support/bun-playwright";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

test("Access unifies pool API and applications with keyboard navigation", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  const navigation = page.getByRole("navigation", { name: "Main navigation" });
  await expect(navigation.getByRole("button")).toHaveText(["Overview", "Connections", "Pool", "Access", "Usage"]);
  await expect(page.getByRole("navigation", { name: "Maintenance", exact: true }).getByRole("button")).toHaveText(["Recovery", "Settings"]);
  await navigation.getByRole("button", { name: "Access", exact: true }).click();
  await page.getByRole("button", { name: "Start API", exact: true }).click();
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await expect(page.getByRole("region", { name: "Local API", exact: true })).toBeVisible();
  await expect(page.locator(".integrations-page").getByRole("tablist")).toHaveCount(1);
  await expect(page.getByRole("button", { name: "All applications", exact: true })).toHaveCount(0);
  const chatgpt = page.getByRole("tab", { name: "ChatGPT", exact: true });
  await expect(chatgpt).toHaveAttribute("aria-selected", "true");
  const picker = page.locator(".integration-picker");
  await expect(picker.getByRole("tab")).toHaveText(["ChatGPT", "Claude Desktop", "OpenCode"]);
  await expect(picker.getByRole("tablist")).toHaveAttribute("aria-orientation", "vertical");
  await expect(chatgpt.locator("img")).toHaveAttribute("src", "/icons/chatgpt.svg");
  await expect(picker.getByRole("tab", { name: "OpenCode", exact: true }).locator("img")).toHaveAttribute("src", "/icons/opencode.svg");
  await expect(picker.getByRole("tab", { name: "Claude Desktop", exact: true }).locator("img")).toHaveAttribute("src", "/icons/claude-desktop.svg");
  expect(await picker.getByRole("tab").evaluateAll((elements) => elements.every((element) => {
    const style = getComputedStyle(element);
    const icon = element.querySelector("img");
    return style.borderTopWidth === "0px" && style.borderRightWidth === "0px"
      && style.borderBottomWidth === "0px" && style.borderLeftWidth === "0px"
      && icon?.complete && icon.naturalWidth > 0;
  }))).toBe(true);
  await chatgpt.focus();
  await chatgpt.press("ArrowDown");
  const claude = picker.getByRole("tab", { name: "Claude Desktop", exact: true });
  await expect(claude).toBeFocused();
  await expect(page.getByRole("heading", { name: "Claude Desktop" })).toBeVisible();
  await claude.press("ArrowDown");
  await expect(page.getByRole("tab", { name: "OpenCode", exact: true })).toBeFocused();
  const openCode = page.getByRole("tabpanel", { name: "OpenCode", exact: true });
  await expect(openCode.getByRole("textbox", { name: "Application path" })).toHaveCount(0);
  await openCode.getByRole("button", { name: "Application path: OpenCode" }).click();
  await expect(openCode.getByRole("textbox", { name: "Application path" })).toBeVisible();
  await expect(openCode.getByRole("heading", { name: "Request format" })).toBeVisible();
  await expect(openCode.getByText("In development", { exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "Stop API", exact: true }).click();
  await expect(page.getByRole("button", { name: "Start API", exact: true })).toBeVisible();
});

test("application navigation stays readable with the sidebar expanded in a narrow window", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Access", exact: true }).click();
  await page.getByRole("button", { name: "Expand sidebar", exact: true }).click();
  const row = page.locator(".application-workspace .integration-picker .relay-tabs");
  await expect(row).toHaveAttribute("aria-orientation", "horizontal");
  expect(await row.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
  expect(await row.getByRole("tab").evaluateAll((elements) => elements.every((element) =>
    element.getBoundingClientRect().height >= 42 && element.scrollWidth <= element.clientWidth))).toBe(true);
  const chatgpt = row.getByRole("tab", { name: "ChatGPT", exact: true });
  await chatgpt.focus();
  await chatgpt.press("ArrowLeft");
  const opencode = row.getByRole("tab", { name: "OpenCode", exact: true });
  await expect(opencode).toBeFocused();
  expect(await opencode.evaluate((element) => {
    const box = element.getBoundingClientRect();
    const row = element.parentElement!.getBoundingClientRect();
    return box.left >= row.left - 1 && box.right <= row.right + 1;
  })).toBe(true);
});

for (const width of [840, 1280, 1600]) {
  test(`Access pickers stay visible while settings scroll at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 560 });
    await installTauriMock(page, { locale: "en", theme: "dark", mode: "local", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Access", exact: true }).click();
    const scroller = page.locator(".relay-content");
    const picker = page.locator(".integration-picker");
    const settings = page.locator(".integrations-settings");
    await settings.evaluate(element => { element.style.minHeight = "1800px"; });
    await scroller.evaluate(element => { element.scrollTop = 350; });
    const header = page.locator(".integrations-page > .relay-workspace-header");
    const top = (await picker.boundingBox())!.y;
    const before = (await settings.boundingBox())!.y;
    await scroller.evaluate(element => { element.scrollTop = 650; });
    await expect.poll(async () => (await picker.boundingBox())!.y).toBeCloseTo(top, 0);
    expect((await settings.boundingBox())!.y).toBeLessThan(before - 250);
    if (width === 1600) await page.setViewportSize({ width: 1100, height: 560 });
    const headerBox = (await header.boundingBox())!;
    expect((await picker.boundingBox())!.y).toBeGreaterThanOrEqual(headerBox.y + headerBox.height - 1);
    for (const tab of await picker.getByRole("tab").all()) {
      await expect(tab).toBeInViewport({ ratio: 1 });
      expect(await tab.evaluate(element => {
        const box = element.getBoundingClientRect();
        return element.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
      })).toBe(true);
    }
    expect(await scroller.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    const claude = picker.getByRole("tab", { name: "Claude Desktop", exact: true });
    await claude.click();
    await expect(claude).toHaveAttribute("aria-selected", "true");
    await expect(page.getByRole("heading", { name: "Claude Desktop" })).toBeVisible();
    await claude.press("ArrowUp");
    await expect(picker.getByRole("tab", { name: "ChatGPT", exact: true })).toBeFocused();
  });
}

test("compact network dialog restores focus and keeps the two drafts independent", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installTauriMock(page, { locale: "ru", theme: "light", mode: "local", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Доступ", exact: true }).click();
  const api = page.getByRole("button", { name: "Порт и сеть", exact: true });
  await expect(api).toHaveAttribute("aria-haspopup", "dialog");
  await page.locator(".application-path-trigger").click();
  await page.getByRole("textbox", { name: "Путь приложения" }).fill("C:\\Draft.exe");
  await api.click();
  const port = page.getByRole("spinbutton", { name: "Порт" });
  await port.fill("15555");
  await page.keyboard.press("Escape");
  await expect(api).toBeFocused();
  await expect(port).toBeHidden();
  await expect(page.getByRole("textbox", { name: "Путь приложения" })).toHaveValue("C:\\Draft.exe");
  await api.click();
  await expect(port).toHaveValue("15555");
  expect(await page.locator(".relay-content").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
});

for (const client of [
  { name: "Codex", kind: "codex" },
  { name: "SIWC", kind: "siwc" },
  { name: "Excel", kind: "excel_bps" },
] as const) {
  test(`Connections signs in using ${client.name} without an extra completion dialog`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", mode: "local", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
    await expect(dialog.getByRole("radio", { name: "Codex", exact: true })).toBeChecked();
    await dialog.getByText(client.name, { exact: true }).click();
    await expect(dialog.getByRole("radio", { name: client.name, exact: true })).toBeChecked();
    await expect(dialog.locator(".account-connection-purpose")).toHaveCount(0);
    await dialog.getByRole("button", { name: "Open sign-in page", exact: true }).click();
    await expect.poll(() => page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
    }).__TAURI_TEST_INVOKES__.findLast((call) => call.command === "start_codex_oauth")?.args))
      .toEqual({ presentation: { openWindow: false, embedded: true }, clientKind: client.kind });
    await expect(dialog.getByRole("button", { name: "Go to sign-in page", exact: true })).toBeEnabled();
    await expect(dialog.getByRole("button", { name: "Copy sign-in link" })).toHaveCount(0);
    await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    await expect(dialog).not.toBeVisible();
    await expect(page.getByRole("dialog", { name: "Account added", exact: true })).toHaveCount(0);
    await expect(page.getByRole("heading", { name: "Connections", exact: true })).toBeVisible();
    await expect(page.getByRole("tab", { name: "Accounts", exact: true })).toHaveAttribute("aria-selected", "true");
  });
}

test("copying the email from compact sign-in details can be retried after clipboard refusal", async ({ page }) => {
  const pageErrors: string[] = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Sign in", exact: true });
  await dialog.getByRole("button", { name: "Sign-in details", exact: true }).click();
  const email = dialog.getByLabel("Email", { exact: true });
  await email.fill("fixture@example.test");
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(email).not.toBeEditable();
  await page.evaluate(() => {
    const original = document.execCommand.bind(document);
    document.execCommand = (command, ...args) => {
      if (command !== "copy") return original(command, ...args);
      document.execCommand = original;
      return false;
    };
  });

  const copy = dialog.getByRole("button", { name: "Copy: Email", exact: true });
  await copy.click();
  const retry = dialog.getByRole("button", { name: "Copy: Email: Could not copy", exact: true });
  await expect(retry).toBeEnabled();
  await retry.press("Enter");
  await expect(dialog.getByRole("button", { name: "Copy: Email: Copied", exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("fixture@example.test");
  await expect(copy).toBeVisible();
  expect(pageErrors).toEqual([]);
});

test("sidebar bottom actions stay below feedback and updates in both states", async ({ page }) => {
  await page.setViewportSize({ width: 840, height: 560 });
  await installTauriMock(page, { locale: "ru", theme: "dark", mode: "local", populated: true, updateVersion: "1.1.3" });
  await page.goto("/");
  await page.getByRole("button", { name: "Доступ", exact: true }).click();
  await page.getByRole("button", { name: "Правила запросов", exact: true }).click();
  await page.getByRole("checkbox", { name: "Ожидать восстановления маршрута", exact: true }).click();
  await page.keyboard.press("Escape");
  const feedback = page.getByRole("status", { name: "Сохранено.", exact: true });
  await expect(feedback).toBeVisible();
  await expect(page.getByRole("button", { name: "Открыть обновление 1.1.3", exact: true })).toBeVisible();
  for (const state of ["collapsed", "expanded"]) {
    if (state === "expanded") await page.getByRole("button", { name: "Развернуть боковую панель", exact: true }).click();
    for (const button of await page.getByRole("navigation").getByRole("button").all()) {
      await expect(button).toBeInViewport({ ratio: 1 });
    }
    expect(await page.locator(".relay-sidebar").evaluate((element) => {
      const selectors = [".sidebar-header", ".sidebar-navigation", ".sidebar-feedback", ".sidebar-update-row", ".sidebar-nav-utilities", ".sidebar-bottom-actions > button"];
      const boxes = selectors.map((selector) => element.querySelector(selector)!.getBoundingClientRect());
      const bounds = element.getBoundingClientRect();
      const centers = [...element.querySelectorAll(".sidebar-update, .global-feedback, .sidebar-bottom-actions > button")].map(node => {
        const box = node.getBoundingClientRect();
        return box.left + box.width / 2;
      });
      return Math.max(...centers) - Math.min(...centers) <= 1
        && boxes.every((box, index) => box.top >= bounds.top && box.bottom <= bounds.bottom
          && (index === 0 || boxes[index - 1]!.bottom <= box.top));
    })).toBe(true);
    await page.screenshot({ path: `output/playwright/access-sidebar-feedback-${state}-ru-dark.png` });
  }
  await page.getByRole("navigation", { name: "Обслуживание", exact: true }).getByRole("button", { name: "Восстановление", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Восстановление", exact: true })).toBeVisible();
});

for (const locale of ["ru", "en"] as const) {
  for (const theme of ["dark", "light"] as const) {
    for (const viewport of [{ width: 1280, height: 900 }, { width: 840, height: 560 }, { width: 390, height: 844 }]) {
      test(`Access layout ${locale} ${theme} ${viewport.width}`, async ({ page }) => {
        const russian = locale === "ru";
        await page.setViewportSize(viewport);
        await installTauriMock(page, { locale, theme, mode: "local", populated: true, accountCount: 4 });
        await page.goto("/");
        await page.getByRole("button", { name: russian ? "Доступ" : "Access", exact: true }).click();
        const applications = page.locator(".integration-picker");
        await expect(applications.getByRole("tab")).toHaveText(["ChatGPT", "Claude Desktop", "OpenCode"]);
        await expect(page.locator(".client-setup > p")).toHaveText(russian
          ? "Codex использует API-ключ Relay без входа в ChatGPT. Запросы к моделям идут через пул."
          : "Codex uses the Relay API key without signing in to ChatGPT. Model requests go through the pool.");
        const api = (await page.locator(".gateway-page").boundingBox())!;
        const clients = (await page.locator(".application-workspace").boundingBox())!;
        const picker = (await applications.boundingBox())!;
        const settingsPanel = (await page.locator(".integrations-settings").boundingBox())!;
        expect(api.y + api.height).toBeCloseTo(clients.y, 0);
        const compact = viewport.width === 390;
        if (compact) expect(picker.y + picker.height).toBeLessThanOrEqual(settingsPanel.y);
        else expect(picker.x + picker.width).toBeLessThanOrEqual(settingsPanel.x);
        expect(await applications.getByRole("tab").evaluateAll((elements, horizontal) => elements.every((element, index) => {
          const box = element.getBoundingClientRect();
          const previous = elements[index - 1]?.getBoundingClientRect();
          const icon = element.querySelector("img")!.getBoundingClientRect();
          return (!previous || (horizontal ? previous.right <= box.left && previous.top === box.top
            : previous.bottom <= box.top && previous.left === box.left))
            && box.height >= 42 && element.scrollWidth <= element.clientWidth + 1
            && Math.abs(icon.top + icon.height / 2 - box.top - box.height / 2) < 1;
        }), compact)).toBe(true);
        expect(await page.locator(".relay-content, .integration-picker, .gateway-api-local .relay-button, .gateway-setting-row, .oauth-binding-settings")
          .evaluateAll(elements => elements.every(element => element.scrollWidth <= element.clientWidth + 1))).toBe(true);
        await page.screenshot({ path: `output/playwright/access-paired-${locale}-${theme}-${viewport.width}.png` });
        await applications.getByRole("tab", { name: "Claude Desktop", exact: true }).click();
        await expect(page.getByRole("heading", { name: "Claude Desktop", exact: true })).toBeVisible();
        await page.screenshot({ path: `output/playwright/access-claude-desktop-${locale}-${theme}-${viewport.width}.png` });
        const expand = page.getByRole("button", { name: russian ? "Развернуть боковую панель" : "Expand sidebar", exact: true });
        if (await expand.isVisible()) await expand.click();
        const settings = page.getByRole("navigation", { name: russian ? "Обслуживание" : "Maintenance", exact: true })
          .getByRole("button", { name: russian ? "Настройки" : "Settings", exact: true });
        await settings.scrollIntoViewIfNeeded();
        await expect(settings).toBeInViewport();
      });
    }
  }
}
