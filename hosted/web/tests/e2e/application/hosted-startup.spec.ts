import { expect, test, type Page } from "@playwright/test";
import { checkInterfaceFont } from "@shared/test-fixtures/typography";
import { defaultOwnerUsage } from "@/api/owner/ownerUsage";
import { ownerOverviewFixture, ownerUsageFixture } from "../../fixtures/ownerReports";
import { hold } from "../support/hold";

const configPath = "**/api/hosted/v1/public/config";
const ownerPath = "**/api/hosted/v1/admin/overview";
const localePath = /\/messages\/ru\.json(?:\?|$)/;
const envelope = (data: object) => ({
  meta: { api_version: "1", request_id: "01234567-89ab-4cde-8abc-0123456789ab" }, data,
});
const config = envelope({ display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false });
const owner = envelope({
  service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"],
  session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
});

test.beforeEach(async ({ page }) => {
  await page.route(configPath, route => route.fulfill({ json: config }));
  await page.route(ownerPath, route => route.fulfill({ json: owner }));
  await page.route("**/api/hosted/v1/admin/connections?view=api", route => route.fulfill({
    json: envelope({ items: [], next_after: null }),
  }));
});

async function expectConnections(page: Page, label = "Подключения") {
  await expect(page.locator('[data-workspace="owner"]')).toBeVisible();
  const menu = page.locator(".mobile-menu");
  if (await menu.isVisible()) await menu.click();
  const active = page.locator('.relay-sidebar a[aria-current="page"]');
  await expect(active).toBeVisible();
  await expect(active).toHaveAccessibleName(label);
  await expect(active).toHaveAttribute("href", "/admin/connections");
}

test("owner startup has no intermediate screen during config and session reads", async ({ page }) => {
  const site = hold(), session = hold();
  await page.route(configPath, async route => { await site.wait; await route.fulfill({ json: config }); });
  await page.route(ownerPath, async route => { await session.wait; await route.fulfill({ json: owner }); });
  const configRequested = page.waitForRequest(configPath);
  const sessionRequested = page.waitForRequest(ownerPath);
  try {
    await page.goto("/admin/connections");
    await configRequested;
    await expect(page.locator("#root")).toBeEmpty({ timeout: 1000 });
    site.release();
    await sessionRequested;
    await expect(page.locator("#root")).toBeEmpty({ timeout: 1000 });
  } finally {
    site.release();
    session.release();
  }
  await expectConnections(page);
});

test("Desktop appearance keeps the live owner navigation, connection tabs and pool tabs", async ({ page }, info) => {
  test.skip(!info.project.name.startsWith("desktop"));
  const dark = info.project.name.endsWith("dark");
  await page.route(configPath, route => route.fulfill({ json: envelope({ ...config.data, login_methods: ["email"] }) }));
  await page.route(ownerPath, route => route.fulfill({ json: envelope({
    ...owner.data, runtime_workspace: true, local_account_workspace: true,
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route => route.fulfill({
    json: envelope({ items: [], sign_in_methods: ["codex", "siwc", "excel_bps"] }),
  }));
  for (const [path, data] of Object.entries({
    proxies: { items: [] },
    "pools/model-rules": { items: [] },
    "pools/model-publications": { items: [], earliest_effective_at_s: 1_800_000_000 },
    "pools/model-display-order": { items: [], revision: "1".repeat(64), has_custom_order: false },
    "pools/activity": { strategy: "automatic", member_order: [], items: [] },
  })) {
    await page.route(`**/api/hosted/v1/admin/${path}`, route => route.fulfill({ json: envelope(data) }));
  }
  await page.goto("/admin/connections?tab=api");
  const nav = page.locator(".sidebar-main-nav a");
  const links = () => nav.evaluateAll(elements => elements.map(element => element.getAttribute("href")));
  const browserLinks = ["/admin/overview", "/admin/connections", "/admin/pools", "/admin/usage",
    "/admin/notifications", "/admin/referrals", "/admin/profile", "/admin/profile?open=cabinet", "/docs"];
  await expect.poll(links).toEqual(browserLinks);
  const tabs = page.locator(".owner-section-controls .relay-tabs button");
  const browserTabs = await tabs.allTextContents();
  expect(browserTabs).toEqual(["Учётные записи", "Источники API", "Прокси", "Автоматизация", "Корзина"]);
  await checkInterfaceFont(tabs, expect);

  await page.addInitScript(theme => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { theme, locale: "ru" } });
  }, dark ? "dark" : "light");
  await page.reload();
  const surface = page.locator('.hosted-app[data-desktop-workspace="true"]');
  await expect(surface).toBeVisible();
  await expect(surface).toHaveAttribute("data-theme", dark ? "dark" : "light");
  await expect(page.locator(".relay-sidebar")).toHaveCount(1);
  await expect(page.locator(".relay-sidebar")).toHaveCSS("background-color", dark ? "rgb(23, 23, 23)" : "rgb(247, 248, 242)");
  await expect.poll(links).toEqual(browserLinks);
  await expect(tabs).toHaveText(browserTabs);
  await checkInterfaceFont(tabs, expect);
  await expect(page.locator('h1[data-title-in-sidebar="true"]')).toHaveText("Подключения");
  await expect(surface.locator(".sidebar-footer")).toHaveCount(0);
  const sidebarToggle = (label: string) => surface.locator(".relay-sidebar").getByRole("button", { name: label });
  await sidebarToggle("Свернуть меню").click();
  await expect(page.locator(".relay-shell")).toHaveClass(/sidebar-collapsed/);
  await expect(page.locator('h1[data-title-in-sidebar="true"]')).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Подключения", exact: true })).toBeVisible();
  await sidebarToggle("Развернуть меню").click();
  await page.screenshot({ path: info.outputPath("desktop-owner-connections.png"), animations: "disabled" });

  const addSource = page.getByRole("button", { name: "Добавить источник", exact: true });
  await addSource.click();
  await expect(page.getByRole("dialog", { name: "Добавить источник", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(addSource).toBeFocused();

  await tabs.filter({ hasText: "Учётные записи" }).click();
  // Theme integration alone is not the embedded pane.
  await expect(page.getByRole("button", { name: "Войти", exact: true })).toHaveCount(0);
  const importAccounts = page.getByRole("button", { name: "Импорт", exact: true });
  await importAccounts.click();
  await expect(page.getByRole("dialog", { name: "Импорт учётных записей", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(importAccounts).toBeFocused();

  await nav.filter({ hasText: "Пул" }).click();
  await expect(page).toHaveURL(/\/admin\/pools$/);
  const poolTabs = page.getByRole("group", { name: "Раздел пула" });
  const addMember = page.getByRole("button", { name: "Добавить участника", exact: true });
  await addMember.click();
  await expect(page.getByRole("dialog", { name: "Добавить подключения в пул", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(addMember).toBeFocused();
  const modelRules = poolTabs.getByRole("button", { name: "Правила моделей", exact: true });
  await modelRules.click();
  await expect(page).toHaveURL(/\/admin\/pools\?tab=models$/);
  await expect(modelRules).toHaveAttribute("aria-pressed", "true");
  for (const target of ["/admin/usage", "/admin/notifications", "/admin/referrals", "/admin/profile", "/admin/overview"]) {
    const link = page.locator(`.sidebar-main-nav a[href="${target}"]`);
    await link.click();
    await expect(page).toHaveURL(new RegExp(`${target}$`));
    await expect(link).toHaveAttribute("aria-current", "page");
  }
});

test("the first sidebar frame uses the saved language", async ({ page }) => {
  const language = hold();
  await page.route(localePath, async route => { await language.wait; await route.continue(); });
  await page.addInitScript(() => {
    const watch = new MutationObserver(() => {
      if (document.querySelector('.hosted-app[lang="en"] .relay-sidebar'))
        document.documentElement.dataset.fallbackSidebar = "true";
    });
    watch.observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ["lang"] });
  });
  const languageRequested = page.waitForRequest(localePath);
  const configResponded = page.waitForResponse(configPath);
  try {
    await page.goto("/admin/connections");
    await languageRequested;
    await configResponded;
    // Give a cached, fast session response a chance to paint before the dictionary arrives.
    await page.evaluate(() => new Promise<void>(resolve =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await expect(page.locator("#root")).toBeEmpty({ timeout: 1000 });
  } finally { language.release(); }
  await expectConnections(page);
  await expect(page.locator("html")).not.toHaveAttribute("data-fallback-sidebar", "true");
});

test("the embedded owner view follows Desktop appearance without reloading or changing browser preferences", async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem("relay-hosted-locale", "zh-CN");
    localStorage.setItem("relay-hosted-theme", "light");
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "dark", locale: "en" } });
  });
  await page.goto("/admin/connections");
  const view = page.locator('.hosted-app[data-desktop-pane="true"]');
  await expect(view).toHaveAttribute("lang", "en");
  await expect(view).toHaveAttribute("data-theme", "dark");
  await expect(view.locator(".hosted-tools [data-theme-toggle], .hosted-tools [role=combobox]")).toHaveCount(0);
  await page.evaluate(() => {
    Object.assign(window, { appearanceFixture: true, __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "light", locale: "ru" } });
    localStorage.setItem("relay-hosted-theme", "dark");
    window.dispatchEvent(new Event("relay-hosted-appearance"));
  });
  await expect(view).toHaveAttribute("lang", "ru");
  await expect(view).toHaveAttribute("data-theme", "light");
  await page.evaluate(() => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "light", locale: "zh-CN" } });
    window.dispatchEvent(new Event("relay-hosted-appearance"));
  });
  await expect(view).toHaveAttribute("lang", "zh-CN");
  await expect(page).toHaveURL(/\/admin\/connections$/);
  expect(await page.evaluate(() => ({
    alive: (window as typeof window & { appearanceFixture?: boolean }).appearanceFixture,
    language: localStorage.getItem("relay-hosted-locale"),
    theme: localStorage.getItem("relay-hosted-theme"),
  }))).toEqual({ alive: true, language: "zh-CN", theme: "dark" });
});

test("embedded titles follow the Desktop sidebar instead of the pane width", async ({ page }, info) => {
  test.skip(!info.project.name.startsWith("desktop"));
  const theme = info.project.name.endsWith("dark") ? "dark" : "light";
  const initiallyCollapsed = theme === "light";
  await page.setViewportSize({ width: initiallyCollapsed ? 1070 : 900, height: 730 });
  await page.addInitScript(({ theme, sidebarCollapsed }) => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru", sidebarCollapsed },
  }), { theme, sidebarCollapsed: initiallyCollapsed });
  await page.route(ownerPath, route => route.fulfill({ json: envelope({
    ...owner.data, runtime_workspace: true, local_account_workspace: true,
  }) }));
  await page.route("**/api/hosted/v1/admin/inbox", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/notifications", route => route.fulfill({ json: envelope({ items: [] }) }));

  const view = page.locator('[data-desktop-pane="true"]');
  const header = view.locator("main .relay-workspace-header");
  const titles = header.getByRole("heading", { level: 1 });
  const setSidebar = (sidebarCollapsed: boolean) => page.evaluate(({ theme, sidebarCollapsed }) => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru", sidebarCollapsed } });
    window.dispatchEvent(new Event("relay-hosted-appearance"));
  }, { theme, sidebarCollapsed });

  await page.goto("/admin/connections?tab=api");
  await expect(view.locator(".relay-sidebar")).toHaveCount(0);
  await expect(titles).toHaveCount(1);
  await expect(titles).toHaveAccessibleName("Подключения");
  await expect(titles).toHaveCSS("clip-path", initiallyCollapsed ? "none" : "inset(50%)");
  if (initiallyCollapsed) {
    await page.setViewportSize({ width: 900, height: 730 });
    await expect(titles).toHaveCSS("clip-path", "none");
    await setSidebar(false);
    await expect(titles).toHaveCSS("clip-path", "inset(50%)");
  }

  const tabs = header.locator(".relay-tabs");
  const api = tabs.getByRole("button", { name: "Источники API", exact: true });
  const add = header.getByRole("button", { name: "Добавить источник", exact: true });
  const checkControls = async () => {
    await expect(tabs.getByRole("button")).toHaveText(["Учётные записи", "Источники API", "Прокси", "Автоматизация", "Корзина"]);
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await expect(add).toBeVisible();
  };
  await checkControls();
  await page.screenshot({ path: info.outputPath("connections-sidebar-expanded.png") });
  await api.focus();
  await page.setViewportSize({ width: 1070, height: 730 });
  await expect(titles).toHaveCSS("clip-path", "inset(50%)");
  await setSidebar(true);
  await expect(titles).toHaveCSS("clip-path", "none");
  await checkControls();
  await page.screenshot({ path: info.outputPath("connections-sidebar-collapsed.png") });
  await setSidebar(false);
  await expect(titles).toHaveCSS("clip-path", "inset(50%)");
  await checkControls();
  await expect(api).toBeFocused();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=api$/);

  await page.evaluate(() => window.dispatchEvent(new CustomEvent("relay-hosted-navigate", {
    detail: "/admin/notifications", cancelable: true,
  })));
  await expect(titles).toHaveCount(1);
  await expect(titles).toHaveAccessibleName("Уведомления");
  await expect(titles).toHaveCSS("clip-path", "inset(50%)");
  await setSidebar(true);
  await expect(titles).toHaveCSS("clip-path", "none");
  await setSidebar(false);
  await expect(titles).toHaveCSS("clip-path", "inset(50%)");
});

test("the embedded owner keeps its current page until the next section has data", async ({ page }) => {
  await page.addInitScript(() => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "dark", locale: "ru" },
  }));
  const session = hold();
  await page.route(ownerPath, async route => { await session.wait; await route.fulfill({ json: owner }); });
  const usageRead = hold();
  const usagePath = "**/api/hosted/v1/admin/usage/requests?*";
  const usage = { ...defaultOwnerUsage, model: "unlisted-fixture-model" };
  await page.route(usagePath, async route => {
    await usageRead.wait;
    await route.fulfill({ json: envelope(ownerUsageFixture(usage, usage.window)) });
  });
  try {
    await page.goto("/admin/connections?tab=api");
    await page.evaluate(() => {
      const host = window as Window & { chrome?: object };
      Object.assign(host.chrome ??= {}, { webview: { postMessage: (state: { section?: string }) => {
        if (state.section) document.documentElement.dataset.ownerSection = state.section;
      } } });
    });
  } finally { session.release(); }
  const connections = page.getByText("Нет сохранённых подключений", { exact: true });
  const placeholder = page.locator(".workspace-loading-rows");
  await expect(connections).toBeVisible();
  const requested = page.waitForRequest(usagePath);
  try {
    await page.evaluate(() => window.dispatchEvent(new CustomEvent("relay-hosted-navigate", {
      detail: "/admin/usage", cancelable: true,
    })));
    await requested;
    await expect(connections).toBeVisible({ timeout: 1000 });
    await expect(page.locator("html")).toHaveAttribute("data-owner-section", "connections");
    await expect(placeholder).toHaveCount(1);
    await expect(placeholder).toBeHidden();
    await expect(page.getByRole("region", { name: "Использование", exact: true })).toHaveCount(0);
  } finally {
    usageRead.release();
  }
  await expect(page.getByText("Запросов не найдено", { exact: true })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-owner-section", "usage");
  await expect(connections).toHaveCount(0);
  await expect(placeholder).toHaveCount(0);
});

test("owner navigation drops superseded reads, honors Back and shows a failed destination", async ({ page }) => {
  const usage = hold(), referrals = hold();
  const usagePath = "**/api/hosted/v1/admin/usage/requests?*";
  const refPath = "**/api/hosted/v1/admin/referrals?*";
  await page.route(usagePath, async route => { await usage.wait; await route.fulfill({ status: 503, json: {} }); });
  await page.route(refPath, async route => { await referrals.wait; await route.fulfill({ status: 503, json: {} }); });
  await page.goto("/admin/connections");
  const connections = page.getByText("Нет сохранённых подключений", { exact: true });
  const sidebar = page.locator("#hosted-sidebar");
  async function open(path: string) {
    const menu = page.locator(".mobile-menu");
    if (await menu.isVisible()) await menu.click();
    await sidebar.locator(`a[href="/admin/${path}"]`).click();
  }
  try {
    await expect(connections).toBeVisible();
    const readUsage = page.waitForRequest(usagePath);
    await open("usage");
    await readUsage;
    const readReferrals = page.waitForRequest(refPath);
    await open("referrals");
    await readReferrals;
    usage.release();
    await expect(page.locator(".owner-usage")).toHaveCount(0);
    await expect(connections).toBeVisible();
    await page.goBack();
    await expect(page).toHaveURL(/\/admin\/usage$/);
    await expect(page.getByRole("alert").filter({ hasText: "Сервер не смог вернуть данные. Обновите их чуть позже." })).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "usage");
    referrals.release();
    await expect(page.locator(".owner-referrals")).toHaveCount(0);
    await page.goBack();
    await expect(connections).toBeVisible();
    await expect(page.locator(".workspace-page-pane")).toHaveCount(1);
  } finally {
    usage.release(); referrals.release();
  }
});

test("connection and pool tabs keep showing the current list during a slow switch", async ({ page }) => {
  const proxy = hold(), activity = hold(), order = hold();
  const proxyPath = "**/api/hosted/v1/admin/proxies";
  const activityPath = "**/api/hosted/v1/admin/pools/activity";
  const orderPath = "**/api/hosted/v1/admin/pools/model-display-order";
  await page.route(proxyPath, async route => { await proxy.wait; await route.fulfill({ json: envelope({ items: [] }) }); });
  for (const path of ["model-rules", "model-publications"]) {
    await page.route(`**/api/hosted/v1/admin/pools/${path}`, route => route.fulfill({
      json: envelope({ items: [], earliest_effective_at_s: 1_800_000_000 }),
    }));
  }
  await page.route(activityPath, async route => {
    await activity.wait;
    await route.fulfill({ json: envelope({ items: [], strategy: "automatic", member_order: [] }) });
  });
  await page.route(orderPath, async route => {
    await order.wait;
    await route.fulfill({ json: envelope({ items: [], revision: "1".repeat(64), has_custom_order: false }) });
  });
  await page.goto("/admin/connections");
  const api = page.getByRole("button", { name: "Источники API", exact: true });
  const proxies = page.getByRole("button", { name: "Прокси", exact: true });
  await expect(page.getByText("Нет сохранённых подключений", { exact: true })).toBeVisible();
  const readProxies = page.waitForRequest(proxyPath);
  try {
    await proxies.press("Enter");
    await readProxies;
    await expect(api).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByText("Нет сохранённых подключений", { exact: true })).toBeVisible();
  } finally { proxy.release(); }
  await expect(proxies).toHaveAttribute("aria-pressed", "true");
  await expect(proxies).toBeFocused();

  const menu = page.locator(".mobile-menu");
  if (await menu.isVisible()) await menu.click();
  const readActivity = page.waitForRequest(activityPath);
  try {
    await page.locator('#hosted-sidebar a[href="/admin/pools"]').click();
    await readActivity;
    await expect(proxies).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator(".relay-shell")).toHaveAttribute("data-page", "connections");
  } finally { activity.release(); }
  const members = page.getByText("В пуле пока нет участников", { exact: true });
  const models = page.getByRole("button", { name: "Правила моделей", exact: true });
  await expect(members).toBeVisible();
  const readOrder = page.waitForRequest(orderPath);
  try {
    await models.click();
    await readOrder;
    await expect(models).toHaveAttribute("aria-pressed", "false");
    await expect(members).toBeVisible();
  } finally { order.release(); }
  await expect(models).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByText("В пуле пока нет моделей", { exact: true })).toBeVisible();
  await expect(members).toBeHidden();
});

test("embedded overview aligns its filters with the bell", async ({ page }, info) => {
  test.skip(!info.project.name.startsWith("desktop"));
  await page.addInitScript(theme => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru", sidebarCollapsed: false },
  }), info.project.name.endsWith("dark") ? "dark" : "light");
  await page.route("**/api/hosted/v1/admin/inbox", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/overview/usage?hours=24", route =>
    route.fulfill({ json: envelope(ownerOverviewFixture({ hours: 24 })) }));
  await page.goto("/admin/overview");

  const toolbar = page.locator(".overview-heading");
  const bell = page.locator(".hosted-tools .notification-button");
  const model = toolbar.getByRole("combobox");
  const period = toolbar.getByRole("button", { name: "24 часа", exact: true });
  const refresh = toolbar.locator(".report-refresh");
  await expect(toolbar.getByRole("heading", { name: "Обзор" })).toHaveCSS("clip-path", "inset(50%)");
  await expect(model).toBeEnabled();
  await expect(refresh).toBeEnabled();
  await page.evaluate(() => document.fonts.ready);
  for (const width of [1060, 690, 320]) {
    await page.setViewportSize({ width, height: 730 });
    await page.screenshot({ path: info.outputPath(`overview-${width}.png`) });
    const notice = (await bell.boundingBox())!;
    if (width >= 640) await expect(toolbar).toHaveCSS("height", "56px");
    for (const control of [model, period, refresh]) {
      await expect(control).toBeInViewport({ ratio: 1 });
      const box = (await control.boundingBox())!;
      if (width >= 640) {
        expect(box.x + box.width).toBeLessThanOrEqual(notice.x);
        expect.soft(Math.abs(box.y + box.height / 2 - (notice.y + notice.height / 2)),
          `row alignment at ${width}px`).toBeLessThanOrEqual(1);
      } else {
        expect(box.y).toBeGreaterThanOrEqual(notice.y + notice.height);
        expect(box.height).toBeGreaterThanOrEqual(44);
      }
    }
  }
});

test("embedded owner headers align page actions next to the bell", async ({ page }, info) => {
  test.skip(!info.project.name.startsWith("desktop"));
  await page.addInitScript(theme => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru" } });
  }, info.project.name.endsWith("dark") ? "dark" : "light");
  await page.route(ownerPath, route => route.fulfill({ json: envelope({
    ...owner.data, runtime_workspace: true, local_account_workspace: true,
  }) }));
  const usage = { ...defaultOwnerUsage, model: "unlisted-fixture-model" };
  const responses = {
    inbox: { items: [] },
    "local-accounts": { items: [], sign_in_methods: ["codex", "siwc", "excel_bps"] },
    "pools/model-rules": { items: [] },
    "pools/model-publications": { items: [], earliest_effective_at_s: 1_800_000_000 },
    "pools/activity": { strategy: "automatic", member_order: [], items: [] },
    notifications: { items: [] },
    referrals: { count: 0, payouts: [] },
    "usage/requests": ownerUsageFixture(usage, usage.window),
  };
  for (const [path, data] of Object.entries(responses)) {
    await page.route(url => url.pathname === `/api/hosted/v1/admin/${path}`, route => route.fulfill({ json: envelope(data) }));
  }

  const heading = page.locator(".hosted-owner-page .relay-workspace-header");
  const bell = page.locator(".hosted-tools .notification-button");
  const cases = [
    ["connections", ".relay-tabs button", ".relay-page-actions button:last-child", "Нет учётных записей провайдеров"],
    ["pools", ".relay-tabs button", ".owner-pool-add", "В пуле пока нет участников"],
    ["usage", ".owner-usage-heading-controls .option-trigger", ".report-export-button", "Запросов не найдено"],
    ["notifications", null, ".relay-page-actions button", "Уведомлений пока нет"],
    ["referrals", ".relay-tabs button", ".relay-page-actions button", "Заявок пока нет."],
  ] as const;
  for (const [section, controls, action, empty] of cases) {
    await page.setViewportSize({ width: 920, height: 730 });
    await page.goto(section === "usage" ? `/admin/usage?model=${usage.model}` : `/admin/${section}`);
    await expect(page.getByText(empty, { exact: true })).toBeVisible();
    const actionButton = heading.locator(action);
    await expect(actionButton).toBeEnabled();
    await page.evaluate(() => document.fonts.ready);
    await expect(heading).toHaveCSS("height", "56px");
    await page.screenshot({ path: info.outputPath(`${section}-wide.png`) });

    const bellBox = (await bell.boundingBox())!;
    const actionBox = (await actionButton.boundingBox())!;
    const gap = bellBox.x - (actionBox.x + actionBox.width);
    expect.soft(gap, `${section}: gap before the bell`).toBeGreaterThanOrEqual(4);
    expect.soft(gap, `${section}: gap before the bell`).toBeLessThanOrEqual(12);
    for (const item of await heading.locator(["h1", controls, action].filter(Boolean).join(", ")).all()) {
      const box = (await item.boundingBox())!;
      const center = box.y + box.height / 2;
      expect.soft(Math.abs(center - (bellBox.y + bellBox.height / 2)), `${section}: header row alignment`).toBeLessThanOrEqual(1);
    }
    if (section === "notifications") {
      await actionButton.click();
      const draft = page.getByRole("form", { name: "Черновик уведомления" });
      await expect(draft.getByLabel("Заголовок", { exact: true })).toBeFocused();
      await draft.getByRole("button", { name: "Отмена", exact: true }).click();
      await expect(actionButton).toBeFocused();
    }
    if (section === "referrals") {
      await bell.click();
      await expect(page.locator("#notifications-panel")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(bell).toBeFocused();
    }

    for (const width of [920, 690, 320]) {
      await page.setViewportSize({ width, height: 730 });
      await expect(bell).toBeInViewport();
      await expect(actionButton).toBeInViewport();
      expect(await heading.evaluate(node => node.scrollWidth <= node.clientWidth + 1), `${section}: header fits at ${width}px`).toBe(true);
      if (section === "usage") {
        const toolbar = page.locator(".owner-usage-toolbar");
        const [input, submit, reset] = await Promise.all([
          toolbar.getByRole("searchbox").boundingBox(),
          toolbar.locator(".owner-request-lookup > button").boundingBox(),
          toolbar.getByRole("button", { name: "Сбросить фильтры" }).boundingBox(),
        ]);
        if (!input || !submit || !reset) throw new Error("Usage toolbar controls must be visible");
        expect(submit).toMatchObject({ y: input.y, height: input.height, width: input.height });
        expect(reset).toMatchObject({ y: input.y, height: input.height, width: input.height });
        expect(reset.x - (submit.x + submit.width)).toBeCloseTo(8);
      }
    }
    await page.screenshot({ path: info.outputPath(`${section}-narrow.png`) });
  }
});

test("a failed initial dictionary still lets the owner open the cabinet", async ({ page }) => {
  await page.route(localePath, route => route.abort());
  await page.goto("/admin/connections");
  await expectConnections(page, "Connections");
  await expect(page.getByRole("alert")).toContainText("Could not load this language");
});

test("the guide keeps its page shell instead of showing a connection message", async ({ page }) => {
  const guide = hold();
  const modulePath = /\/src\/features\/public\/DocsPage\.tsx(?:\?|$)/;
  await page.route(modulePath, async route => { await guide.wait; await route.continue(); });
  const requested = page.waitForRequest(modulePath);
  try {
    await page.goto("/docs");
    await requested;
    const main = page.locator("#main-content");
    await expect(main).toHaveCount(1);
    await expect(main).not.toContainText(/Подключение…|Connecting…/);
  } finally { guide.release(); }
  await expect(page.locator("#docs-heading")).toBeVisible();
});

test("a real session error can be retried without the startup screen", async ({ page }) => {
  const retry = hold();
  let attempt = 0;
  await page.route(ownerPath, async route => {
    if (++attempt === 1) return route.fulfill({ status: 503, json: {} });
    await retry.wait;
    await route.fulfill({ json: owner });
  });
  try {
    await page.goto("/admin/connections");
    await expect(page.getByRole("alert")).toHaveText("Сервер не смог вернуть данные. Обновите их чуть позже.");
    await page.getByRole("button", { name: "Повторить", exact: true }).click();
    await expect(page.locator("#root")).toBeEmpty({ timeout: 1000 });
  } finally { retry.release(); }
  await expectConnections(page);
});
