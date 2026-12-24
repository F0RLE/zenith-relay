import { expect, test } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import en from "@/i18n/locales/en.json" with { type: "json" };
import ru from "@/i18n/locales/ru.json" with { type: "json" };
import locales from "@/i18n/registry.json" with { type: "json" };

const searchable = locales.length >= 7;

test("language packs load on demand with both shared and Desktop labels", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  const requests: string[] = [];
  page.on("request", request => {
    const code = new URL(request.url()).pathname.match(/\/assets\/(en|ru|zh-CN)-[^/]+\.js$/)?.[1];
    if (code) requests.push(code);
  });
  await page.goto("/");
  for (const [settings, language, connections, tab, action, expected] of [
    ["", "", "Connections", "Automations", "Add automation", ["en"]],
    ["Settings", "Русский", "Подключения", "Автоматизация", "Добавить автоматизацию", ["en", "ru"]],
    ["Настройки", "简体中文", "连接", "自动化", "添加自动化", ["en", "ru", "zh-CN"]],
  ] as const) {
    if (settings) {
      await page.getByRole("button", { name: settings, exact: true }).click();
      await page.locator(".settings-page .relay-language-picker .relay-option-trigger").click();
      await page.getByRole("option", { name: language, exact: true }).click();
    }
    await page.getByRole("button", { name: connections, exact: true }).click();
    await page.getByRole("tab", { name: tab, exact: true }).click();
    await expect(page.getByRole("button", { name: action, exact: true })).toBeVisible();
    expect(requests).toEqual(expected);
  }
});

for (const variant of [
  { width: 1160, theme: "light" as const, direction: "ltr" },
  { width: 390, theme: "dark" as const, direction: "rtl" },
]) {
  test(`language menu, persistence and native labels ${variant.width}/${variant.direction}`, async ({ page }, info) => {
    await installTauriMock(page, { locale: "en", theme: variant.theme, populated: true });
    await page.setViewportSize({ width: variant.width, height: 900 });
    await page.goto("/");
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await expect(page.locator(".settings-page")).toBeVisible();
    await page.evaluate(direction => { document.documentElement.dir = direction; }, variant.direction);
    const picker = page.locator(".relay-language-picker .relay-option-trigger");
    await expect(picker.locator("span")).toHaveText("System default (English)");
    const trigger = (await picker.boundingBox())!;
    expect((await picker.locator("span").boundingBox())!.width).toBeGreaterThan(40);
    await picker.click();
    const search = page.getByRole("searchbox");
    await expect(search).toHaveCount(searchable ? 1 : 0);
    await expect(page.getByRole("option")).toHaveText(["System default (English)", ...locales.map(locale => locale.nativeName)]);
    await expect(searchable ? search : page.getByRole("option", { selected: true })).toBeFocused();
    const popup = (await page.locator(".relay-language-options").boundingBox())!;
    expect(popup.y).toBeGreaterThanOrEqual(trigger.y + trigger.height);
    expect(popup.x).toBeGreaterThanOrEqual(8);
    expect(popup.x + popup.width).toBeLessThanOrEqual(variant.width - 7);
    await page.screenshot({ path: info.outputPath("languages.png") });
    if (searchable) {
      await search.fill("zh-Hans");
      await expect(page.getByRole("option")).toHaveText(["简体中文"]);
      await search.fill("Russian");
      await page.keyboard.press("ArrowDown");
    } else {
      expect(await page.getByRole("listbox").evaluate(element => element.scrollHeight === element.clientHeight)).toBe(true);
      for (const locale of locales) {
        await page.keyboard.press("ArrowDown");
        if (locale.code === "ru") break;
      }
    }
    await expect(page.getByRole("option", { name: "Русский" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.locator("html")).toHaveAttribute("lang", "ru");
    await expect(page.locator("html")).toHaveAttribute("dir", "ltr");
    await expect.poll(() => page.evaluate(() => localStorage.getItem("relay.language"))).toBe("ru");
    await expect.poll(() => page.evaluate(() => {
      const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: { language?: string; messages?: { quit?: string } } }> }).__TAURI_TEST_INVOKES__;
      return calls.filter(call => call.command === "set_ui_language").at(-1)?.args.messages?.quit;
    })).toBe(ru.native.quit);
    await picker.click();
    await page.getByRole("option", { name: "English", exact: true }).click();
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
    await page.evaluate(direction => { document.documentElement.dir = direction; }, variant.direction);
    if (variant.direction === "rtl") {
      const sidebar = await page.locator(".relay-sidebar").boundingBox();
      const content = await page.locator(".relay-content").boundingBox();
      expect(sidebar!.x).toBeGreaterThan(content!.x);
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
    await page.screenshot({ path: info.outputPath(`localization-${variant.width}-${variant.direction}.png`) });
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem("relay.startupCopy")!).copy.reload)).toBe(en.startup.reload);
  });
}

test("Simplified Chinese selection survives reload and updates startup and native labels", async ({ page }, testInfo) => {
  await installTauriMock(page, { locale: "en", mode: "local", theme: "dark", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const picker = page.locator(".relay-language-picker .relay-option-trigger");
  await picker.click();
  await page.getByRole("option", { name: "简体中文" }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  await expect(picker).toContainText("简体中文");
  await expect(page.getByRole("button", { name: "设置", exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => {
    const calls = (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: unknown }> }).__TAURI_TEST_INVOKES__;
    return calls.filter(call => call.command === "set_ui_language").at(-1)?.args;
  })).toMatchObject({ language: "zh-CN", messages: { quit: "退出", signIn: "登录" } });
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem("relay.startupCopy")!))).toMatchObject({
    locale: "zh-CN", copy: { reload: "重新加载" },
  });
  await page.screenshot({ path: testInfo.outputPath("settings-zh-CN.png") });
  await page.reload();
  await expect(page.getByRole("button", { name: "概览", exact: true })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  await page.getByRole("button", { name: "概览", exact: true }).click();
  await expect(page.getByRole("button", { name: "启动应用", exact: true })).toBeVisible();
  await page.screenshot({ path: testInfo.outputPath("overview-zh-CN.png") });
});

test("system selection is distinct from an explicit language and follows the OS after restart", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", populated: true });
  await page.goto("/");
  await page.getByRole("button", { name: "Настройки", exact: true }).click();
  const picker = page.locator(".settings-page .relay-language-picker .relay-option-trigger");
  await expect(picker).toHaveText("Как в системе (Русский)");
  await picker.click();
  await page.getByRole("option", { name: "Русский", exact: true }).click();
  await expect(picker).toHaveText("Русский");
  await page.addInitScript(() => {
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, ...rest: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    host.invoke = (cmd, ...rest) => cmd === "get_system_locale" ? Promise.resolve("zh-Hans-CN") : invoke(cmd, ...rest);
  });
  await page.reload();
  await page.getByRole("button", { name: "Настройки", exact: true }).click();
  await picker.click();
  await expect(page.getByRole("option", { selected: true })).toHaveText("Русский");
  await page.getByRole("option", { name: "Как в системе (简体中文)" }).click();
  await expect(picker).toHaveText("跟随系统（简体中文）");
  await expect.poll(() => page.evaluate(() => localStorage.getItem("relay.language"))).toBe("system");
  const saved = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { values?: Record<string, string> } }>;
  }).__TAURI_TEST_INVOKES__.filter(call => call.command === "save_appearance_preferences").at(-1)?.args.values);
  expect(saved).toMatchObject({ "relay.language": "system" });
  await page.reload();
  await expect(page.getByRole("button", { name: "设置", exact: true })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
});

test("a late system language updates the menu without undoing a manual choice", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true });
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "language", { configurable: true, value: "en-US" });
    const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, ...rest: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = host.invoke.bind(host);
    const locale = new Promise<string>(resolve => window.addEventListener("test-locale", () => resolve("zh-SG"), { once: true }));
    host.invoke = (cmd, ...rest) => cmd === "get_system_locale" ? locale : invoke(cmd, ...rest);
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const picker = page.locator(".settings-page .relay-language-picker .relay-option-trigger");
  await expect(picker).toHaveText("System default (English)");
  await picker.click();
  await page.getByRole("option", { name: "Русский", exact: true }).click();
  await expect(picker).toHaveText("Русский");
  await page.evaluate(() => window.dispatchEvent(new Event("test-locale")));
  await picker.click();
  await expect(page.getByRole("option", { name: "Как в системе (简体中文)" })).toBeVisible();
  await expect(page.getByRole("option", { selected: true })).toHaveText("Русский");
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  expect(await page.evaluate(() => localStorage.getItem("relay.language"))).toBe("ru");
});

test("setup and settings share the same language selection even if the resolved language stays the same", async ({ page }) => {
  await installTauriMock(page, { populated: false, locale: "en" });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const guide = page.locator(".setup-panel .relay-option-trigger");
  const settings = page.locator(".settings-page .relay-language-picker .relay-option-trigger");
  await guide.click();
  await page.getByRole("option", { name: "English", exact: true }).click();
  await expect(settings).toHaveText("English");
  await settings.click();
  await page.getByRole("option", { name: "简体中文" }).click();
  await expect(guide).toHaveAccessibleName("语言: 简体中文");
  await guide.click();
  await page.getByRole("option", { name: "跟随系统（English）" }).click();
  await expect(settings).toHaveText("System default (English)");
});

for (const width of [1160, 840]) {
  test(`first setup language picker keeps guide and keyboard focus at ${width}px`, async ({ page }, info) => {
    await installTauriMock(page, { populated: false, locale: "ru", theme: width === 840 ? "light" : "dark" });
    await page.setViewportSize({ width, height: 560 });
    await page.goto("/");
    if (width === 840) await page.locator(".setup-trigger").click();
    const guide = page.locator(".setup-panel");
    const picker = guide.getByRole("button", { name: /^Язык:/ });
    await picker.click();
    await expect(searchable ? page.getByRole("searchbox") : page.getByRole("option", { selected: true })).toBeFocused();
    await expect(guide).toBeVisible();
    await page.screenshot({ path: info.outputPath("first-setup.png") });
    await page.keyboard.press("Escape");
    await expect(picker).toBeFocused();
    await picker.press("Enter");
    await page.getByRole("option", { name: "简体中文", exact: true }).click();
    await expect(guide.getByRole("heading")).toHaveText("首次设置");
    await expect(guide.locator(".relay-option-trigger")).toBeFocused();
    await guide.getByRole("button", { name: "账号或服务商" }).click();
    await expect(page.locator('[data-action="connection"]')).toBeVisible();
  });
}

test("Hosted sign-in keeps the address and exposes only appearance at narrow widths", async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 650 });
  await installTauriMock(page, { mode: "hosted", locale: "en", theme: "light" });
  await page.goto("/");
  const address = page.getByRole("textbox");
  await address.fill("https://relay.example");
  await page.getByRole("button", { name: "Appearance", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Dark", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Dark", exact: true })).toHaveAttribute("aria-pressed", "true");
  const picker = dialog.getByRole("button", { name: /^Language:/ });
  await picker.click();
  await expect(page.getByRole("option", { name: "简体中文" })).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: info.outputPath("hosted-appearance-narrow.png") });
  await page.keyboard.press("Escape");
  await expect(picker).toBeFocused();
  await picker.click();
  await page.getByRole("option", { name: "Русский", exact: true }).click();
  await expect(dialog).toHaveAccessibleName("Внешний вид");
  await page.keyboard.press("Escape");
  await expect(address).toHaveValue("https://relay.example");
  await expect(page.locator(".relay-shell")).toHaveAttribute("data-mode", "hosted");
  const calls = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.map(call => call.command));
  for (const command of ["get_relay_storage_info", "get_diagnostic_settings", "open_hosted_admin"]) expect(calls).not.toContain(command);
});

test("pre-bundle fallback works with storage denied", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true });
  await page.addInitScript(() => {
    Storage.prototype.getItem = () => { throw new DOMException("Synthetic storage denial", "SecurityError"); };
    Storage.prototype.setItem = () => { throw new DOMException("Synthetic storage denial", "SecurityError"); };
  });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator(".relay-shell")).toBeVisible();
});

test("failed native preference saves are diagnosed without reverting the selected language", async ({ page }) => {
  await installTauriMock(page, { locale: "en", populated: true });
  await page.addInitScript(() => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    internals.invoke = async (name, args, options) => {
      const result = await invoke(name, args, options);
      if (name === "set_ui_language" && args?.language === "ru") throw new Error("Could not save UI language");
      return result;
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const picker = page.locator(".relay-language-picker .relay-option-trigger");
  await picker.click();
  await page.getByRole("option", { name: "Русский", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  await expect(page.locator(".relay-language-picker [role='alert']")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => {
    const calls = (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { operation?: string; message?: string } } }>;
    }).__TAURI_TEST_INVOKES__;
    return calls.some(call => call.command === "record_frontend_diagnostic" && call.args.input?.operation === "set_ui_language" && call.args.input.message === "Could not save UI language");
  })).toBe(true);
  await picker.click();
  await page.getByRole("option", { name: "English", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await expect.poll(() => page.evaluate(() => {
    const calls = (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { language?: string } }>;
    }).__TAURI_TEST_INVOKES__;
    return calls.filter(call => call.command === "set_ui_language").at(-1)?.args.language;
  })).toBe("en");
});
