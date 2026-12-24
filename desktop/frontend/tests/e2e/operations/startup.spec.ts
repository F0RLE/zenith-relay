import { expect, test } from "../../support/bun-playwright";
import { checkInterfaceFont } from "@shared/test-fixtures/typography";
import { installTauriMock } from "../tauri-mock";
import en from "@/i18n/locales/en.json" with { type: "json" };
import ru from "@/i18n/locales/ru.json" with { type: "json" };

const mainBundle = /\/assets\/main-[^/]+\.js$/;

for (const stalled of [false, true]) {
  test(`startup restores native appearance or falls back if stalled: ${stalled}`, async ({ page }) => {
    await installTauriMock(page, { locale: "en", theme: "light", mode: "local" });
    await page.addInitScript((blocked) => {
      const host = (window as unknown as {
        __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> };
      }).__TAURI_INTERNALS__;
      const invoke = host.invoke.bind(host);
      host.invoke = (name, args, options) => name === "get_appearance_preferences"
        ? blocked ? new Promise(() => {}) : Promise.resolve({ "relay.theme": "dark", "relay.language": "ru" })
        : invoke(name, args, options);
    }, stalled);
    await page.goto("/");
    await page.getByRole("button", { name: stalled ? "Settings" : "Настройки", exact: true }).click();
    await expect(page.locator(`[data-theme-choice="${stalled ? "light" : "dark"}"]`)).toHaveAttribute("aria-pressed", "true");
    await page.locator('[data-theme-choice="system"]').click();
    await expect(page.locator('[data-theme-choice="system"]')).toHaveAttribute("aria-pressed", "true");
    const writes = () => page.evaluate(() => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string; args: { values?: Record<string, string> } }>;
    }).__TAURI_TEST_INVOKES__.filter(call => call.command === "save_appearance_preferences")
      .map(call => call.args.values?.["relay.theme"]).filter(Boolean));
    await expect.poll(writes).toEqual(stalled ? [] : ["system"]);
  });
}

for (const appearance of [
  { locale: "ru", theme: "dark", width: 840, height: 560 },
  { locale: "en", theme: "light", width: 1160, height: 760 },
] as const) {
  test(`loader paints before React in ${appearance.locale}/${appearance.theme}`, async ({ page }) => {
    await installTauriMock(page, { ...appearance, populated: true });
    await page.addInitScript((locale) => localStorage.setItem("relay.language", locale), appearance.locale);
    await page.addInitScript(({ locale, copy }) => localStorage.setItem("relay.startupCopy", JSON.stringify({ locale, direction: "ltr", copy })),
      { locale: appearance.locale, copy: appearance.locale === "ru" ? ru.startup : en.startup });
    await page.setViewportSize({ width: appearance.width, height: appearance.height });
    let release!: () => void;
    const waiting = new Promise<void>((resolve) => { release = resolve; });
    await page.route(mainBundle, async (route) => { await waiting; await route.continue(); });
    try {
      await page.goto("/", { waitUntil: "domcontentloaded" });
      await expect(page.locator("#splash-message")).toHaveText(appearance.locale === "ru" ? "Подготовка интерфейса…" : "Preparing the interface…");
      await expect(page.locator("#root")).toHaveAttribute("inert", "");
      await expect(page.locator(".splash-logo")).toHaveJSProperty("naturalWidth", 512);
      await checkInterfaceFont(page.locator(".splash-brand, #splash-message, #splash-reload"), expect);
      await expect.poll(() => page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__.some((call) => call.command === "plugin:window|show"))).toBe(true);
      const box = await page.locator(".splash-content").boundingBox();
      expect(box).not.toBeNull();
      expect(Math.abs(box!.x + box!.width / 2 - appearance.width / 2)).toBeLessThan(1);
      expect(Math.abs(box!.y + box!.height / 2 - appearance.height / 2)).toBeLessThan(1);
      await page.screenshot({ path: `output/playwright/startup-${appearance.locale}-${appearance.theme}.png` });
    } finally {
      release();
    }
    await expect(page.locator("#splash-screen")).toHaveCount(0);
    await expect(page.locator("#root")).not.toHaveAttribute("inert");
    await expect(page.locator(".relay-shell")).toBeVisible();
  });
}

test("startup reuses the resolved dictionary for an automatic regional locale", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", populated: true });
  await page.addInitScript((copy) => {
    Object.defineProperty(navigator, "language", { configurable: true, value: "ru-RU" });
    localStorage.removeItem("relay.language");
    localStorage.setItem("relay.startupCopy", JSON.stringify({ locale: "ru", direction: "ltr", copy }));
  }, ru.startup);
  let release!: () => void;
  const waiting = new Promise<void>((resolve) => { release = resolve; });
  await page.route(mainBundle, async (route) => { await waiting; await route.continue(); });
  try {
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await expect(page.locator("#splash-message")).toHaveText(ru.startup.interface);
    expect(await page.evaluate(() => localStorage.getItem("relay.language"))).toBeNull();
  } finally {
    release();
  }
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  await expect(page.locator(".relay-shell")).toBeVisible();
});

test("slow runtime loading does not block navigation, settings or help", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { locale: "ru", theme: "dark", runtimeStateDelayMs: 20_000 });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator(".relay-content .data-placeholder")).toHaveCount(0);
  await expect(page.locator(".relay-content")).not.toContainText("Загрузка");
  expect(await page.evaluate(() => performance.getEntriesByName("zenith:interactive", "measure"))).toEqual([]);
  await page.getByRole("button", { name: "Настройки", exact: true }).click();
  await expect(page.locator(".settings-page")).toBeVisible();
  await page.getByRole("button", { name: "Помощь", exact: true }).click();
  await expect(page.locator('.relay-shell[data-page="help"] .relay-page')).toBeVisible();
  await page.getByRole("button", { name: "Пул", exact: true }).click();
  await expect(page.locator(".relay-content .data-placeholder")).toHaveCount(0);
  await expect(page.locator(".pool-controls")).toHaveCount(0);
  await page.screenshot({ path: "output/playwright/startup-runtime-pending-ru-dark.png" });
  await page.locator(".window-controls .minimize").click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string }> }).__TAURI_TEST_INVOKES__.some((call) => call.command === "plugin:window|minimize"))).toBe(true);
  await page.clock.fastForward(20_000);
  await expect(page.locator(".pool-controls")).toBeVisible();
});

test("local snapshot failure is not recorded as successful startup", async ({ page }) => {
  await page.clock.install();
  await installTauriMock(page, { mode: "local", runtimeState: "error", locale: "en" });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator(".relay-content")).toContainText("Could not refresh the selected runtime.");
  await expect(page.getByRole("button", { name: "Retry", exact: true })).toBeVisible();
  await page.screenshot({ path: "output/playwright/startup-runtime-error-en-light.png" });
  await page.clock.fastForward(12_000);
  expect(await page.evaluate(() => performance.getEntriesByName("zenith:interactive", "measure"))).toEqual([]);
  await expect(page.locator("#root")).not.toHaveAttribute("inert");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await expect(page.locator(".settings-page")).toBeVisible();
});

test("a failed initial snapshot can retry without reloading the renderer", async ({ page }) => {
  await installTauriMock(page, { locale: "en" });
  await page.addInitScript(() => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let fail = true;
    internals.invoke = (name, args, options) => {
      if (name === "get_local_runtime_state" && fail) {
        fail = false;
        return Promise.reject({ code: "invalid_state", message: "Synthetic initial snapshot failure" });
      }
      return invoke(name, args, options);
    };
  });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Retry", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  await expect.poll(() => page.evaluate(() => performance.getEntriesByName("zenith:interactive", "measure").length)).toBe(1);
});

test("startup does not retain an unused all-time Usage report", async ({ page }) => {
  await installTauriMock(page, { locale: "en" });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Stop API", exact: true })).toBeVisible();
  const usageReads = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { range?: string; includeEvents?: boolean } } }>;
  }).__TAURI_TEST_INVOKES__.filter(({ command }) => command === "get_local_usage_page").map(({ args }) => args.input));
  await expect.poll(async () => (await usageReads()).length).toBeGreaterThan(0);
  expect((await usageReads()).every((input) => input?.range === "custom")).toBe(true);
  await page.getByRole("button", { name: "Usage", exact: true }).click();
  await expect(page.locator(".usage-page")).toBeVisible();
  await expect.poll(async () => (await usageReads()).filter((input) => input?.range === undefined && input.includeEvents === true).length).toBe(1);
});

test("a failed UI bundle can be reloaded without losing preferences", async ({ page }) => {
  await installTauriMock(page, { theme: "light", locale: "en" });
  await page.route(mainBundle, (route) => route.abort("failed"));
  await page.goto("/");
  await expect(page.locator("#splash-message")).toHaveText("Relay could not start");
  await page.screenshot({ path: "output/playwright/startup-error-en-light.png" });
  await page.evaluate(() => localStorage.setItem("relay.startup-test", "keep"));
  await page.unroute(mainBundle);
  await page.getByRole("button", { name: "Reload", exact: true }).click();
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem("relay.startup-test"))).toBe("keep");
});

test("render failure reveals the error boundary instead of hiding it behind the loader", async ({ page }) => {
  await installTauriMock(page, { locale: "en", runtimeState: "invalid" });
  await page.goto("/");
  await expect(page.locator(".relay-render-error")).toBeVisible();
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator("#root")).not.toHaveAttribute("inert");
  await expect(page.getByRole("button", { name: "Reload", exact: true })).toBeEnabled();
});

test("migrating a saved legacy mode does not leave a stuck loader", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
  await installTauriMock(page, { storedMode: "remote", theme: "system" });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("data-startup-ready", "true");
  await expect(page.locator("#root")).not.toHaveAttribute("inert");
});

test("secondary pages load only on navigation intent, not idle readiness", async ({ page }) => {
  await page.clock.install();
  const requested: string[] = [];
  page.on("request", (request) => requested.push(request.url()));
  await installTauriMock(page, { locale: "en", runtimeStateDelayMs: 20_000 });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  const secondaryPage = /\/(?:ConnectionsPage|ImportDialog|OAuthDialogs|connection-flows|PoolPage|IntegrationsPage|UsagePage|ProfilesPage|SettingsPage|HelpCenter)-/;
  expect(requested.filter((url) => secondaryPage.test(url))).toEqual([]);
  expect(requested.some((url) => /\/markdown-/.test(url))).toBe(false);
  await page.getByRole("button", { name: "Pool", exact: true }).focus();
  await expect.poll(() => requested.some((url) => /\/PoolPage-/.test(url))).toBe(true);
  await page.getByRole("button", { name: "Pool", exact: true }).click();
  await page.clock.fastForward(20_000);
  await expect(page.locator('.relay-shell[data-page="pool"] .relay-page')).toBeVisible();
  await page.clock.fastForward(10_000);
  expect(requested.some((url) => /\/UsagePage-/.test(url))).toBe(false);
  expect(requested.some((url) => /\/(?:ImportDialog|OAuthDialogs|connection-flows)-/.test(url))).toBe(false);
  expect(requested.some((url) => /\/markdown-/.test(url))).toBe(false);
  await page.getByRole("button", { name: "Usage", exact: true }).focus();
  await expect.poll(() => requested.some((url) => /\/UsagePage-/.test(url))).toBe(true);
  const commands = await page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: { input?: { range?: string } } }>;
  }).__TAURI_TEST_INVOKES__);
  expect(commands.some(({ command }) => command === "get_local_proxy_pool")).toBe(false);
  expect(commands.some(({ command, args }) => command === "get_local_usage_page" && args.input?.range !== "custom")).toBe(false);
  await page.getByRole("button", { name: "Help", exact: true }).click();
  await expect(page.locator('.relay-shell[data-page="help"]')).toBeVisible();
  await expect.poll(() => requested.filter((url) => /\/markdown-/.test(url)).length).toBe(1);
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const openImport = page.locator(".relay-page-header").getByRole("button", { name: "Import", exact: true });
  await expect(openImport).toBeEnabled();
  expect(requested.some(url => /\/connection-flows-/.test(url))).toBe(false);
  await openImport.click();
  await expect.poll(() => requested.some(url => /\/connection-flows-/.test(url))).toBe(true);
});

test("first launch opens Overview without starting the API or configuring clients", async ({ page }) => {
  await installTauriMock(page, { populated: false, locale: "en", gatewayRunning: false });
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.locator("#root")).not.toHaveAttribute("inert");
  await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "overview");
  const commands = () => page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string }>;
  }).__TAURI_TEST_INVOKES__.map(({ command }) => command));
  await expect.poll(commands).toContain("get_local_runtime_state");
  expect((await commands()).filter(command => [
    "start_local_gateway",
    "attach_codex_to_local_gateway",
    "connect_claude_desktop",
    "connect_opencode_to_local_gateway",
    "set_local_pool_membership",
  ].includes(command))).toEqual([]);

  await page.getByRole("button", { name: "Connections", exact: true }).click();
  const toolbar = page.locator(".relay-page-header");
  await expect(toolbar.getByRole("button", { name: "Sign in", exact: true })).toBeVisible();
  await expect(toolbar.getByRole("button", { name: "Import", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Repeat quick setup", exact: true })).toHaveCount(0);
  await page.getByRole("tab", { name: "Sources", exact: true }).click();
  await expect(toolbar.getByRole("button", { name: "Add source", exact: true })).toBeVisible();
});

test("a saved Hosted connection opens directly despite an incomplete legacy setup flag", async ({ page }) => {
  const address = "https://relay.example";
  await installTauriMock(page, { mode: "hosted", populated: false, locale: "en" });
  await page.addInitScript((address) => {
    localStorage.setItem("relay.onboarding", "0");
    localStorage.setItem("relay.hosted.adminAddress", address);
  }, address);
  await page.goto("/");
  await expect(page.locator("#splash-screen")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Sign in to server", exact: true })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Server address", exact: true })).toHaveValue(address);
  await expect(page.getByRole("button", { name: "Sign in", exact: true })).toBeEnabled();
});
