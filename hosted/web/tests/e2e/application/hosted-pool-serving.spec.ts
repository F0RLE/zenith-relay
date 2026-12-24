import { expect, test } from "@playwright/test";
import { checkAccountIcons, checkModelListRefusal, checkNotesAcrossSignInPage, checkRequiredSignIn, checkUnavailableAutomation } from "@shared/test-fixtures/accountActions";
import { accountConnectorCases } from "@shared/test-fixtures/accountConnectors";
import { checkConnectionFilter, checkPinnedSelection, openConnectionFilters } from "@shared/test-fixtures/connectionFilter";
import { checkHiddenModels, uncheckMatchingModel } from "@shared/test-fixtures/memberModels";
import { checkPickerHealth, checkPickerSelection } from "@shared/test-fixtures/poolPicker";
import { changedPoolFields, checkIsolatedSelection, checkPoolCountdown, poolClockStart, poolTokenDeadline } from "@shared/test-fixtures/poolSelection";
import { checkPassiveWheel, checkQuotaKeyboard, dragQuotaToMaximum } from "@shared/test-fixtures/quotaLimit";
import { checkRotationEditor } from "@shared/test-fixtures/rotationEditor";
import type { Locator, Page } from "@playwright/test";
import type { PoolRoutingPolicy } from "@shared/pool/poolRotation";
import type { ServingChange } from "@/api/connections/connections";
import { ownerOverviewFixture } from "../../fixtures/ownerReports";
import { hold } from "../support/hold";
import { useEmbeddedOwner } from "../support/workspace";

const source = "01234567-89ab-4cde-8abc-0123456789ab";
const rule = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const csrf = "a".repeat(64);
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: rule }, data });

function modelGroups(page: Page) {
  return page.getByRole("table", { name: "Модели", exact: true }).getByRole("button", { name: "Модель", exact: true });
}

async function mountHostedPool(page: Page, { canAddSource = true, accounts = true, serverAccountSupply = false, ownerCsrf = () => csrf } = {}) {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: ownerCsrf(), connection_methods: canAddSource ? ["api_key"] : [],
    runtime_workspace: true, local_account_workspace: accounts && !serverAccountSupply, server_account_supply: serverAccountSupply,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-publications", route =>
    route.fulfill({ json: envelope({ items: [], earliest_effective_at_s: 1_800_000_000 }) }));
  await page.route("**/api/hosted/v1/admin/pools/activity", route =>
    route.fulfill({ json: envelope({ strategy: "automatic", member_order: [], items: [] }) }));
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: [], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [] }) }));
}

function modelRule(admitted: boolean, paused = false, revision = 0) {
  return { id: rule, source_id: source, source: "Fixture source", model: "fixture-model", proxy: false, revision: "0",
    enabled: false, ready: true, supply_ready: false, admitted, purchase: null, effective: null, draft: null,
    serving: { revision: String(revision), state: paused ? "paused" : "enabled", in_pool: admitted, draining: false },
    source_markup: { revision: "0", percent: null },
    sale_rule: { revision: "0", mode: "fixed", percent: null, stale: false, below_cost: false } };
}

function savedSource(id: string, label: string, endpoint: string, models: string[] = []) {
  return { id, label, endpoint, verified_models: models, declared_models: [], credential_state: "stored", proxy_bound: false,
    serving: { revision: "0", state: "enabled", in_pool: false, draining: false } };
}

function savedAccount(connected: boolean) {
  return {
    id: source, revision: rule, label: "Fixture account", note: "", method: "siwc", exportable: connected,
    state: connected ? "connected" : "sign_in_required", enabled: true, in_pool: false,
    pool_eligible: connected, models_ready: connected, health: connected ? "healthy" : "unknown",
    plan: "plus", expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
    quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
  };
}

async function openOwnerSection(page: Page, name: string) {
  const menu = page.getByRole("button", { name: "Меню", exact: true });
  if (await menu.isVisible()) await menu.click();
  const sidebar = page.locator("#hosted-sidebar");
  await sidebar.getByRole("link", { name, exact: true }).click();
  await expect(sidebar.locator('a[aria-current="page"]')).toHaveAttribute("aria-label", name);
}

const localAccountsPath = "**/api/hosted/v1/admin/local-accounts";
for (const { catalog, methods } of accountConnectorCases.slice(0, 4)) {
  test(`account connector inventory only offers compatible methods: ${methods.join(",") || "none"}`, async ({ page }) => {
    await useEmbeddedOwner(page);
    await mountHostedPool(page);
    await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [], account_connectors: catalog }) }));
    await page.goto("/admin/connections?tab=accounts");
    const signIn = page.getByRole("button", { name: "Войти", exact: true });
    if (!methods.length) {
      await expect(page.getByRole("alert")).toContainText("Нет совместимых способов входа");
      await expect(signIn).toHaveCount(0);
      return;
    }
    await signIn.click();
    const choices = page.locator(".oauth-client-choice input");
    await expect(choices).toHaveCount(methods.length);
    expect(await choices.evaluateAll(elements => elements.map(el => el.getAttribute("value")))).toEqual([...methods]);
  });
}
const modelOrderPath = "**/api/hosted/v1/admin/pools/model-display-order";
const primary = { version: "1.0.0", host: { cores: 8, cpu: 26, memory: 48, ram_mib: 16384,
  uptime_s: 897000, rx_bps: 81400000, tx_bps: 28600000 } };
async function mountWorkerOverview(page: Page) {
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/inbox", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/overview/usage?hours=24", route =>
    route.fulfill({ json: envelope(ownerOverviewFixture({ hours: 24 })) }));
}

test("only the primary server is present before enrollment, even with missing metrics", async ({ page }) => {
  await mountWorkerOverview(page);
  await page.route("**/api/hosted/v1/admin/operations/workers", route => route.fulfill({
    json: envelope({ secure: false, build: null, primary: { version: primary.version, host: { cores: 4, cpu: null } }, workers: [] }),
  }));
  await page.goto("/admin/overview?tab=workers");
  const main = page.getByRole("article", { name: "Основной сервер" });
  await expect(main).toBeVisible();
  await expect(page.getByRole("article")).toHaveCount(1);
  await expect(main.getByRole("meter")).toHaveCount(0);
  await expect(main.getByText("4", { exact: true })).toBeVisible();
  await main.getByRole("button", { name: "Сведения о сервере: Основной сервер" }).click();
  await expect(main.locator(".worker-rate")).toHaveText("—");
  await expect(main.getByRole("combobox")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Добавить сервер" })).toHaveCount(0);
  await expect(page.getByText("Для подключения серверов нужен адрес HTTPS.")).toBeVisible();
});

test("worker servers keep statistics visible during a slow read and reject stale edits", async ({ page }) => {
  await mountWorkerOverview(page);
  const first = hold();
  const path = "**/api/hosted/v1/admin/operations/workers";
  const worker = { id: source, revision: "1", label: "Madrid", enabled: true, online: true, pending: false,
    automatic: false, slots: 4, updating: false, build: null, stats: { ...primary.host, network_bps: 110000000,
      active: 1, capacity: 4, streams: 1, latency_ms: 8, completed: 10, failed: 0 } };
  await page.route(path, async route => {
    await first.wait;
    await route.fulfill({ json: envelope({ secure: true, primary, build: null, workers: [worker] }) });
  });
  await page.goto("/admin/overview");
  const tab = page.getByRole("button", { name: "Серверы", exact: true });
  const stats = page.getByRole("button", { name: "Статистика", exact: true });
  const read = page.waitForRequest(path);
  try {
    await tab.press("Enter");
    await read;
    await expect(stats).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator(".overview-heading").getByRole("combobox")).toBeVisible();
  } finally { first.release(); }
  await expect(tab).toBeFocused();
  const card = page.getByRole("article", { name: "Madrid" });
  const title = (await card.getByRole("heading").boundingBox())!;
  await page.mouse.click(title.x + 10, title.y + 8);
  const limit = card.getByRole("combobox", { name: "Параллельность" });
  await expect(limit).toHaveText("4");
  await limit.press("Enter");
  await limit.press("ArrowUp");
  const choice = page.getByRole("option", { name: "3", exact: true });
  await expect(choice).toHaveAttribute("data-active", "true");
  await expect(page.getByRole("option", { name: "32", exact: true })).toHaveCount(1);
  worker.stats.cpu = 90;
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(card.getByRole("meter", { name: "CPU" })).toHaveAttribute("aria-valuenow", "90");
  await expect(choice).toHaveAttribute("data-active", "true");
  worker.revision = "2";
  worker.slots = 2;
  worker.stats.capacity = 2;
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(card.getByRole("alert")).toContainText("Настройки сервера изменились");
  await expect(page.getByRole("listbox")).toHaveCount(0);
  await expect(limit).toHaveText("2");
  await limit.press("Enter");
  await expect(card.getByRole("alert")).toHaveCount(0);
  await expect(page.getByRole("option", { name: "2", exact: true })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Escape");
  await expect(limit).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(card.getByRole("button", { name: "Сведения о сервере: Madrid" })).toBeFocused();
  await expect(limit).toHaveCount(0);
  await page.goBack();
  await expect(stats).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("article", { name: "Madrid" })).toHaveCount(0);
});

test("worker servers use owner confirmation, one-time enrollment and draining", async ({page}, info) => {
  await mountWorkerOverview(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({json: envelope({ items: [] })}));
  const api = "**/api/hosted/v1/admin/operations/workers";
  const initial = { id: source, label: "Frankfurt", slots: 32, automatic: true, enabled: true, online: true, pending: false, updating: false,
    revision: "1", build: "1".repeat(64), stats: { ...primary.host, version: primary.version, max_slots: 8, cores: 4, ram_mib: 8192,
      cpu: 42, memory: 53, network_bps: 12400000, rx_bps: 8600000, tx_bps: 3800000, active: 3, capacity: 6,
      streams: 2, latency_ms: 16, completed: 1254, failed: 0 } };
  let node: typeof initial | null = initial;
  const paused = { ...initial, id: rule, label: "Warsaw", enabled: false, slots: 4, automatic: false,
    stats: { ...initial.stats, cpu: 7, memory: 28, rx_bps: 0, tx_bps: 0, network_bps: 0, active: 0, streams: 0, capacity: 0, latency_ms: 31 } };
  const offline = { ...initial, id: "aa9fe03c-4c7b-44fa-9009-b0bae20c367f", label: "Zurich", online: false, stats: null };
  const resize = hold();
  let operation = "", action = "";
  let reject = true;
  await page.route(api, route => route.fulfill({ json: envelope({ secure: true, build: initial.build,
    primary: { ...primary, load: { active: 28, capacity: 36, waiting: 3, storage_mib: 8192 } },
    workers: [node, paused, offline].filter(Boolean) }) }));
  await page.route(`${api}/options`, async route => {
    const request = route.request();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const body = request.postDataJSON();
    operation = body.operation_id;
    action = body.action;
    if (action === "add") expect(body).toMatchObject({ label: "Helsinki", revision: "0" });
    else expect(body).toMatchObject({ id: source, revision: node?.revision });
    if (action === "resize") expect(body.slots).toBe(5);
    else expect(body).not.toHaveProperty("slots");
    if (action === "rename") expect(body.label).toBe("Berlin");
    await route.fulfill({ json: envelope({ confirmation_id: rule, method: "recent_verification" }) });
  });
  await page.route(`${api}/${rule}/verify`, async route => {
    if (reject) {
      reject = false;
      return route.fulfill({ status: 409, json: { error: { code: "worker_changed" } } });
    }
    if (action === "resize") await resize.wait;
    if (node) node = { ...node, revision: String(Number(node.revision) + 1) };
    if (node && (action === "pause" || action === "resume")) node.enabled = action === "resume";
    if (node && (action === "resize" || action === "auto")) {
      node.automatic = action === "auto";
      node.slots = node.automatic ? 32 : 5;
      node.stats.capacity = node.automatic ? 6 : 5;
    }
    if (node && action === "rename") node.label = "Berlin";
    if (action === "remove") node = null;
    await route.fulfill({ json: envelope({ applied: true, operation_id: operation, ...(action === "add" && { command: "fixture-install" }) }) });
  });
  await page.goto("/admin/pools");
  await expect(page.getByRole("button", { name: "Участники", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Серверы", exact: true })).toHaveCount(0);
  await openOwnerSection(page, "Обзор");
  await expect(page.getByRole("button", { name: "Статистика", exact: true })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Серверы", exact: true }).click();
  await expect(page).toHaveURL(/\/admin\/overview\?tab=workers$/);
  const list = page.getByRole("region", { name: "Серверы" });
  const main = list.getByRole("article").first();
  await expect(main).toHaveAccessibleName("Основной сервер");
  await expect(main.getByText("28 / 36")).toBeVisible();
  await expect(main.getByText("В очереди")).toBeVisible();
  await expect(main.getByRole("switch")).toHaveCount(0);
  await expect(main.locator('[aria-haspopup="menu"]')).toHaveCount(0);
  await expect(list.locator("footer")).toHaveCount(0);
  await expect(page.locator(".overview-filters")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Серверы", exact: true })).toBeFocused();
  const card = list.getByRole("article", { name: "Frankfurt" });
  const expand = card.getByRole("button", { name: "Сведения о сервере: Frankfurt" });
  const toggle = card.getByRole("switch", { name: "Принимать задачи на сервере Frankfurt" });
  const add = page.getByRole("button", { name: "Добавить сервер" });
  await expect(card.getByText("В сети")).toBeVisible();
  await expect(card.getByText("3 / 6")).toBeVisible();
  await expect(expand).toHaveAttribute("aria-expanded", "false");
  await expect(card.getByRole("combobox")).toHaveCount(0);
  await expect(card.getByText("Сеть")).toBeHidden();
  await expect(card.getByRole("meter", { name: "CPU" })).toHaveAttribute("aria-valuenow", "42");
  await expect(card.getByRole("meter", { name: "RAM" })).toHaveAttribute("aria-valuenow", "53");
  const pausedCard = list.getByRole("article", { name: "Warsaw" });
  await expect(pausedCard.getByRole("switch")).not.toBeChecked();
  await expect(pausedCard.locator("dd").first()).toHaveText("0");
  const disconnected = list.getByRole("article", { name: "Zurich" });
  await expect(disconnected.getByText("Нет связи")).toBeVisible();
  await expect(disconnected.getByRole("meter")).toHaveCount(0);
  expect(await list.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  const viewport = page.viewportSize()!;
  if (viewport.width >= 640) {
    const bell = (await page.locator(".hosted-tools .notification-button").boundingBox())!;
    const action = (await add.boundingBox())!;
    expect(action.x + action.width <= bell.x || action.y >= bell.y + bell.height).toBe(true);
  }
  if (viewport.width < 400) {
    const tabs = page.getByRole("button", { name: "Серверы", exact: true });
    expect((await add.boundingBox())!.y).toBeLessThan((await tabs.boundingBox())!.y);
    expect((await tabs.boundingBox())!.y).toBe((await page.getByRole("button", { name: "Статистика", exact: true }).boundingBox())!.y);
  } else if (viewport.width >= 1024) {
    expect((await card.boundingBox())!.width).toBeLessThanOrEqual(360);
  }
  if (process.env["RELAY_WORKER_SCREENSHOT"]) {
    await page.screenshot({ path: info.outputPath("workers.png"), animations: "disabled" });
    await list.screenshot({ path: info.outputPath("cards.png"), animations: "disabled" });
    await page.locator(".owner-overview").screenshot({ path: info.outputPath("overview-servers.png"), animations: "disabled" });
  }
  const primaryDetails = main.getByRole("button", { name: "Сведения о сервере: Основной сервер" });
  await primaryDetails.press("Enter");
  const details = page.getByRole("dialog");
  await expect(details).toHaveCount(0);
  await expect(primaryDetails).toHaveAttribute("data-relay-tooltip", /Версия 1.0.0/);
  await expect(main.getByText("16 ГиБ")).toBeVisible();
  await expect(main.getByText("8 ГиБ")).toBeVisible();
  await expect(main.getByText("Сеть")).toBeVisible();
  await expect(main.getByRole("combobox")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(primaryDetails).toHaveAttribute("aria-expanded", "false");
  await toggle.click();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(toggle).toBeChecked();
  await toggle.press("Space");
  await expect(card.getByText("Завершает задачи")).toBeVisible();
  await expect(card.locator("dd").first()).toHaveText("3");
  await expect(toggle).not.toBeChecked();
  await expect(toggle).toBeFocused();
  await toggle.press("Space");
  await expect(card.getByText("В сети")).toBeVisible();
  await expect(toggle).toBeChecked();
  await expect(expand).toHaveAttribute("aria-expanded", "false");
  const collapsed = (await card.boundingBox())!;
  const neighbor = (await main.boundingBox())!;
  if (viewport.width >= 1024) {
    const hint = page.getByRole("tooltip");
    await expand.hover();
    await expect(hint).toHaveText("Frankfurt · Версия 1.0.0");
    await card.getByRole("meter", { name: "CPU" }).hover();
    await expect(hint).toHaveText("Ядра CPU: 4");
    await card.getByRole("meter", { name: "RAM" }).hover();
    await expect(hint).toHaveText("RAM: 8 ГиБ");
  }
  await card.getByRole("meter", { name: "CPU" }).click();
  await expect(expand).toHaveAttribute("aria-expanded", "true");
  await expect(details).toHaveCount(0);
  await expect(card.getByText("Выполнено за сеанс")).toBeVisible();
  await expect(card.locator(".worker-rate")).toHaveText(/Приём: 8,6.*Отправка: 3,8.*Мбит\/с/);
  const limit = card.getByRole("combobox", { name: "Параллельность" });
  await expect(limit).toHaveText("Авто");
  await expect(limit).toHaveAttribute("data-relay-tooltip", /Максимум сервера: 8/);
  await expect.poll(() => card.evaluate(node => node.clientHeight)).toBeGreaterThan(collapsed.height + 100);
  expect((await main.boundingBox())!.height).toBe(neighbor.height);
  expect(await card.evaluate(node => node.scrollWidth - node.clientWidth)).toBeLessThanOrEqual(1);
  if (process.env["RELAY_WORKER_SCREENSHOT"]) {
    await card.screenshot({ path: info.outputPath("details.png"), animations: "disabled" });
    await list.screenshot({ path: info.outputPath("expanded.png"), animations: "disabled" });
  }
  await expand.press("Space");
  await expect(card.getByText("Сеть")).toBeHidden();
  await expect.poll(async () => (await card.boundingBox())!.height).toBe(collapsed.height);
  await expand.press("Enter");
  await limit.click();
  await expect(page.getByRole("option")).toHaveCount(9);
  await expect(page.getByRole("option", { name: "Авто" })).toHaveAttribute("aria-selected", "true");
  try {
    await page.getByRole("option", { name: "5", exact: true }).click();
    await expect(limit).toHaveAttribute("aria-busy", "true");
    await expect(limit).toHaveText("Авто");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await expect(toggle).toBeDisabled();
  } finally { resize.release(); }
  await expect(limit).toHaveText("5");
  await expect(card.getByText("3 / 5")).toBeVisible();
  await expect(expand).toHaveAttribute("aria-expanded", "true");
  await expect(limit).toBeFocused();
  await page.keyboard.press("Enter");
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect(limit).toHaveText("Авто");
  await expect(card.getByText("3 / 6")).toBeVisible();
  await card.getByRole("button", { name: "Действия: Frankfurt" }).click();
  await expect(expand).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("menuitem", { name: "Обновить сервер" })).toHaveCount(0);
  await page.getByRole("menuitem", { name: "Переименовать" }).click();
  await expect(details.getByLabel("Название сервера")).toHaveValue("Frankfurt");
  await details.getByLabel("Название сервера").fill("Berlin");
  await details.getByRole("button", { name: "Сохранить" }).click();
  const menu = page.getByRole("button", { name: "Действия: Berlin" });
  const remove = page.getByRole("menuitem", { name: "Отключить от Relay" });
  await menu.click();
  await remove.click();
  await page.getByRole("button", { name: "Отмена" }).click();
  await expect(menu).toBeFocused();
  await menu.click();
  await remove.click();
  await details.getByRole("button", { name: "Отключить от Relay" }).click();
  await expect(menu).toHaveCount(0);
  await expect(list.getByRole("article")).toHaveCount(3);
  await add.click();
  const dialog = page.getByRole("dialog", { name: "Добавить сервер" });
  await expect(dialog.getByRole("spinbutton")).toHaveCount(0);
  await dialog.getByLabel("Название сервера").fill("Helsinki");
  await dialog.getByRole("button", { name: "Получить команду" }).click();
  await expect(page.getByRole("button", { name: "Скопировать команду" })).toBeVisible();
  expect(page.url()).not.toContain("fixture-install");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(add).toBeFocused();
});

test.describe("worker cards on touch screens", () => {
  test.use({ hasTouch: true, reducedMotion: "reduce" });
  test("a hold shows hardware and capacity, a tap expands the card or opens the limit", async ({ page }) => {
    await mountWorkerOverview(page);
    const worker = { id: source, label: "Frankfurt", revision: "1", enabled: true, online: true, pending: false,
      updating: false, build: null, automatic: true, slots: 32, stats: { ...primary.host, version: primary.version,
        max_slots: 16, active: 3, streams: 1, capacity: 2, latency_ms: 12, network_bps: 0, completed: 55, failed: 1 } };
    await page.route("**/api/hosted/v1/admin/operations/workers", route =>
      route.fulfill({ json: envelope({ secure: true, build: null, primary, workers: [worker] }) }));
    await page.goto("/admin/overview?tab=workers");
    const card = page.getByRole("article", { name: worker.label });
    const button = card.getByRole("button", { name: "Сведения о сервере: Frankfurt" });
    const session = await page.context().newCDPSession(page);
    async function holdHint(target: Locator, expected: string) {
      await target.scrollIntoViewIfNeeded();
      const rect = (await target.boundingBox())!;
      await session.send("Input.dispatchTouchEvent", { type: "touchStart",
        touchPoints: [{ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 }] });
      await expect(page.getByRole("tooltip")).toContainText(expected);
      await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await expect(page.getByRole("tooltip")).toContainText(expected);
    }
    await holdHint(card.getByRole("meter", { name: "CPU" }), "Ядра CPU: 8");
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await button.tap();
    await expect(card.locator("dd").first()).toHaveText("3");
    await expect(card.getByText("Выполнено за сеанс")).toBeVisible();
    const limit = card.getByRole("combobox", { name: "Параллельность" });
    await holdHint(limit, "Максимум сервера: 16");
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await limit.tap();
    await expect(page.getByRole("listbox")).toBeVisible();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await button.tap();
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await expect(button).toHaveAttribute("aria-expanded", "false");
    await session.detach();
  });
});

test("embedded worker cards distinguish pending enrollment, capacity and administrative pause", async ({ page }, info) => {
  const theme = info.project.use.colorScheme === "dark" ? "dark" : "light";
  await page.addInitScript(theme => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru", sidebarCollapsed: false },
  }), theme);
  await mountWorkerOverview(page);
  const pending = { id: source, label: "Helsinki", slots: 32, automatic: true, enabled: true, online: false, pending: true, updating: false,
    revision: "1", build: null, stats: null };
  const current = { ...pending, id: rule, pending: false, online: true, label: "Stockholm", build: "2".repeat(64),
    stats: { cpu: 98, memory: 53, network_bps: 2200000, active: 1, capacity: 0,
      streams: 1, latency_ms: 18, completed: 12, failed: 0 } };
  await page.route("**/api/hosted/v1/admin/operations/workers", route => route.fulfill({
    json: envelope({ secure: true, primary, build: "1".repeat(64), workers: [pending, current] }),
  }));
  await page.goto("/admin/pools?tab=workers");
  await expect(page).toHaveURL(/\/admin\/overview\?tab=workers$/);
  const pane = page.locator('[data-desktop-pane="true"]');
  const card = pane.getByRole("article", { name: current.label });
  await expect(card.getByText("Не принимает задачи")).toBeVisible();
  await expect(card.locator("dd").first()).toHaveText("1");
  await expect(card.getByRole("switch")).toBeChecked();
  await card.getByRole("button", { name: "Сведения о сервере: Stockholm" }).click();
  await expect(card.getByText("Прервано за сеанс")).toBeVisible();
  await expect(card.locator(".worker-rate")).toHaveText("—");
  await expect(card.getByRole("combobox")).toHaveText("Авто");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  if (process.env["RELAY_WORKER_SCREENSHOT"]) await pane.locator(".owner-overview").screenshot({
    path: info.outputPath("embedded.png"), animations: "disabled",
  });
  await card.getByRole("button", { name: "Действия: Stockholm" }).click();
  await expect(page.getByRole("menuitem", { name: "Обновить сервер" })).toBeVisible();
  await page.keyboard.press("Escape");
  const waiting = pane.getByRole("article", { name: pending.label });
  await expect(waiting.getByText("Подключение", { exact: true })).toBeVisible();
  await expect(waiting.getByRole("button", { name: /Сведения о сервере/ })).toHaveCount(0);
  await expect(waiting.getByRole("switch")).toHaveCount(0);
  await waiting.getByRole("button", { name: "Действия: Helsinki" }).click();
  await expect(page.getByRole("menuitem")).toHaveCount(1);
  await expect(page.getByRole("menuitem", { name: "Отключить от Relay" })).toBeEnabled();
  await page.keyboard.press("Escape");
  await pane.getByRole("button", { name: "Статистика", exact: true }).click();
  await expect(pane.getByRole("button", { name: "Добавить сервер" })).toHaveCount(0);
  await expect(pane.locator(".overview-heading").getByRole("combobox")).toBeVisible();
  await expect(page).toHaveURL(/\/admin\/overview$/);
});

const identityButtonLabel = "Показать идентификаторы аккаунтов";
const identityFixture = {
  ...savedAccount(true), card_id: source, label: "r***@e***.test", in_pool: true, identity_available: true,
};

test("pool shows a same-plan subscription separately from its selected token", async ({ page }, info) => {
  const now = Date.UTC(2026, 11, 7, 13, 5);
  const ends = now + 10 * 86_400_000;
  await page.clock.install({ time: now });
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const account = { ...savedAccount(true), in_pool: true, expires_at_ms: now + 43 * 60_000,
    methods: ["siwc", "excel_bps", "codex"] };
  const linked = { access_only_expires_at_ms: null, observed_at_ms: now - 20_000 };
  const window = (kind: "primary" | "secondary", windowMinutes: number, availableBasisPoints: number) => ({
    kind, windowMinutes, availableBasisPoints, observedAtMs: linked.observed_at_ms, resetAtMs: now + windowMinutes * 30_000,
  });
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [
    { ...account, linked_quota_readers: [{
      method: "codex", access_only_expires_at_ms: null, subscription_until_ms: null, display_eligible: true,
      quota: { ...account.quota, updatedAtMs: linked.observed_at_ms,
        primary: window("primary", 300, 100), secondary: window("secondary", 10080, 600) },
    }], linked_subscriptions: [
      { ...linked, method: "codex", plan: "pro", active_until_ms: ends + 86_400_000, observed_at_ms: now - 1000 },
      { ...linked, method: "excel_bps", plan: "chatgpt_plus", active_until_ms: ends },
    ] },
    { ...account, id: rule, label: "Other plan", plan: "business",
      linked_subscriptions: [{ ...linked, method: "excel_bps", plan: "plus", active_until_ms: ends }] },
    { ...account, id: "e317c118-6478-4782-b70a-0754a52817c5", label: "Plan only", plan: null, expires_at_ms: now - 1_000,
      linked_subscriptions: [{ ...linked, method: "codex", plan: "plus", active_until_ms: null }] },
  ] }) }));
  await page.goto("/admin/pools");
  const card = page.getByRole("article", { name: account.label, exact: true });
  const token = card.locator(".owner-account-token");
  const subscription = card.locator(".owner-account-subscription");
  await expect(token).toHaveText(/\d+ мин/);
  await expect(subscription.locator("time")).toHaveAttribute("datetime", new Date(ends).toISOString());
  await expect(subscription).toHaveAttribute("data-relay-tooltip", /^Источник: Excel · \d/);
  await expect(card.getByRole("meter", { name: /Квота из Codex/ })).toHaveCount(2);
  const layout = await card.evaluate(el => {
    const token = el.querySelector(".owner-account-token")!.getBoundingClientRect();
    const date = el.querySelector(".owner-account-subscription")!;
    const bounds = date.getBoundingClientRect();
    return token.bottom <= bounds.top + 1 && bounds.right <= innerWidth && date.scrollWidth <= date.clientWidth + 1;
  });
  expect(layout).toBe(true);
  await expect(page.getByRole("article", { name: "Other plan", exact: true }).locator(".owner-account-subscription")).toHaveCount(0);
  const planOnly = page.getByRole("article", { name: "Plan only", exact: true });
  await expect(planOnly.locator(".owner-account-plan")).toHaveText("Plus");
  await expect(planOnly.locator(".owner-account-token")).toHaveText("Ожидает обновления");
  await expect(planOnly.locator(".owner-account-subscription")).toHaveCount(0);
  await subscription.focus();
  await expect(page.getByRole("tooltip")).toContainText("Источник: Excel");
  await card.screenshot({ path: info.outputPath("pool-subscription.png"), animations: "disabled" });
});

test("selecting one pool account leaves unrelated card fields alone", async ({ page }) => {
  await mountHostedPool(page);
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const items = Array.from({ length: 8 }, (_, i) => ({
    ...savedAccount(true), id: `01234567-89ab-4cde-8abc-0123456789a${i}`, label: `Fixture ${i}`, in_pool: true,
  }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items }) }));
  await page.goto("/admin/pools");
  await checkIsolatedSelection(page, ".local-account-card .relay-selection-control input", expect);
});

for (const path of ["/admin/pools", "/admin/connections?tab=accounts"]) test(`${path}: a countdown and one token renewal leave other cards alone`, async ({ page }) => {
  await page.clock.install({ time: poolClockStart });
  await mountHostedPool(page);
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const items = Array.from({ length: 100 }, (_, i) => ({
    ...savedAccount(true), id: `01234567-89ab-4cde-8abc-${String(i).padStart(12, "0")}`, label: `Fixture ${i}`,
    in_pool: true, expires_at_ms: poolTokenDeadline,
  }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items }) }));
  await page.goto(path);
  await expect(page.locator(".local-account-card")).toHaveCount(items.length);
  await checkPoolCountdown(page, ".local-account-card", ".owner-account-token", "Ожидает обновления", expect);
  items[0]!.expires_at_ms += 3_600_000;
  const changed = await changedPoolFields(page, ".local-account-card .relay-selection-control input", async () => {
    await page.evaluate(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await expect(page.locator(".owner-account-token").filter({ hasText: /мин/ })).toHaveCount(1);
  });
  expect(changed).toHaveLength(1);
});

test("pool observes a renewed token and a new model without a manual refresh", async ({ page }, info) => {
  const now = Date.UTC(2026, 11, 7, 13, 5);
  await page.clock.install({ time: now });
  await mountHostedPool(page);
  const account = { ...savedAccount(true), in_pool: true, expires_at_ms: now - 1 };
  let model = "gpt-old";
  let inputPrice = 8000000;
  const writes: string[] = [];
  page.on("request", request => { if (request.method() !== "GET" && request.url().includes("local-accounts")) writes.push(request.method()); });
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [account] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: (model === "gpt-old" ? "1" : "2").repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: false, only: true } }],
  }) }));
  const prices = hold();
  await page.route(`${localAccountsPath}/sale-pricing`, async route => {
    await prices.wait;
    await route.fulfill({ json: envelope({ revision: rule, discounts: {}, accounts: [] }) });
  });
  await page.route(`${localAccountsPath}/sale-pricing?model=gpt-new`, route =>
    route.fulfill({ json: envelope({ revision: rule, discounts: {}, accounts: [{
      id: account.id, label: "Studio Plus", subscription: "plus", supply_configured: true, available: false, supply_block: "disabled",
      discount_bps: null, rates: { input: inputPrice, output: 40000000, cacheRead: 800000, cacheWrite: 10000000 },
    }] }) }));
  await page.goto("/admin/pools");
  const token = page.locator(".owner-account-token");
  await expect(token).toHaveText("Ожидает обновления");
  account.expires_at_ms = now + 3_600_000;
  await page.clock.fastForward(11_000);
  await expect(token).toHaveText(/\d+ мин/);
  const waiting = page.waitForRequest(`${localAccountsPath}/sale-pricing`);
  await page.getByRole("button", { name: "Правила моделей", exact: true }).click();
  try {
    await waiting;
    await expect(token).toBeVisible();
    await expect(page.locator('tr[data-model-id="gpt-old"]')).not.toBeVisible();
  } finally { prices.release(); }
  await expect(page.locator('tr[data-model-id="gpt-old"]')).toBeVisible();
  model = "gpt-new";
  await page.clock.fastForward(11_000);
  await expect(page.locator('tr[data-model-id="gpt-new"]')).toBeVisible();
  await expect(page.locator('tr[data-model-id="gpt-old"]')).toHaveCount(0);
  await page.getByRole("button", { name: `Настроить ${model}`, exact: true }).click();
  const card = page.locator(".price-quote-card");
  await expect(card).toBeVisible();
  expect(await card.evaluate(el => el.parentElement!.clientWidth < 540 || el.clientWidth <= el.parentElement!.clientWidth / 2)).toBe(true);
  await page.screenshot({ path: info.outputPath("single-account.png"), animations: "disabled" });
  // A catalog update can change a quote with no edit to the owner's saved rules.
  await expect(card.locator("dd").first()).toHaveText("$8");
  inputPrice = 9000000;
  await page.clock.fastForward(11_000);
  await expect(card.locator("dd").first()).toHaveText("$9");
  expect(writes).toEqual([]);
});

test("catalog refresh updates only the changed price in a large inventory", async ({ page }) => {
  await page.clock.install();
  await mountHostedPool(page);
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route =>
    route.fulfill({ json: envelope({ revision: rule, discounts: {}, accounts: [] }) }));
  const items = Array.from({ length: 200 }, (_, index) => {
    const model = `gpt-test-${index}`;
    return { model, publisher: "openai", local: { model, members: 1, enabled: false, only: true },
      reference: { kind: "official", rates: { input: "2.000000000000", output: "5.000000000000" } } };
  });
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false, items,
  }) }));
  await page.goto("/admin/pools?tab=models");
  const rows = "tr[data-model-id]";
  await expect(page.locator(`${rows} .owner-member-switch`)).toHaveCount(items.length);
  expect(await changedPoolFields(page, `${rows} .owner-member-switch`, async () => {
    const refreshed = page.waitForResponse(modelOrderPath);
    await page.clock.fastForward(11_000);
    await (await refreshed).finished();
  })).toEqual([]);
  const target = items[100]!;
  const row = `[data-model-id="${target.model}"]`;
  const price = page.locator(`${row} [data-component="input"] bdi`);
  await expect(price).toHaveText("$2");
  target.reference.rates.input = "3.000000000000";
  expect(await changedPoolFields(page, `${rows}:not(${row}) .owner-member-switch`, async () => {
    await page.clock.fastForward(11_000);
    await expect(price).toHaveText("$3");
  })).toEqual([]);
});

test("embedded model rules pick up a publication from another window without reloading or writing", async ({ page }) => {
  await page.clock.install();
  await page.addInitScript(() => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "light", locale: "ru" },
  }));
  await mountHostedPool(page);
  const model = "fixture-model";
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  let enabled = false, layouts = 0, publications = 0, documents = 0;
  const writes: string[] = [];
  page.on("request", request => {
    if (request.isNavigationRequest()) documents++;
    if (request.method() !== "GET" && request.url().includes("/admin/pools/")) writes.push(request.method());
  });
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), enabled, pool_access: { enabled, revision: enabled ? "1" : "0" },
    purchase: terms, supply_ready: true, effective: enabled ? terms : null,
  }] }) }));
  await page.route("**/admin/pools/model-publications", route => {
    publications++;
    return route.fulfill({ json: envelope({ items: enabled ? [{
      model, revision: "1", enabled, scope_id: source, rates: terms, pending: null,
      impact: { workspaces: 0, keys: 0, reserved: 0, holds: 0 },
    }] : [], earliest_effective_at_s: 1_800_000_000 }) });
  });
  await page.route(modelOrderPath, route => {
    layouts++;
    return route.fulfill({ json: envelope({
      revision: "1".repeat(64), has_custom_order: false, items: [{ model, publisher: "openai" }],
    }) });
  });
  await page.goto("/admin/pools?tab=models");
  const row = page.locator(`tr[data-model-id="${model}"]`);
  const access = row.getByRole("switch");
  await expect(access).not.toBeChecked();
  await expect(row.locator("td[data-empty]")).toHaveCount(2);
  await modelGroups(page).click();
  const search = page.locator(".owner-catalog-search input");
  await search.fill("fixture");
  enabled = true;
  await page.clock.fastForward(11_000);
  await expect(access).toBeChecked();
  await expect(row.locator('[data-component="input"] bdi')).toHaveText("$2");
  await expect.poll(() => layouts).toBe(2);
  expect(publications).toBe(2);
  await expect(search).toHaveValue("fixture");
  expect(documents).toBe(1);
  expect(writes).toEqual([]);
});

test("a refreshed quote cancels its preview and a decrease never submits a schedule", async ({ page }) => {
  await page.clock.install();
  await page.addInitScript(() => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "light", locale: "ru" },
  }));
  await mountHostedPool(page, { accounts: false });
  const current = { input: "5.000000000000", output: "8.000000000000", cached: "0.400000000000" };
  const lower = { ...current, input: "3.000000000000" };
  let changed = false;
  const writes: unknown[] = [];
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model: "fixture-model", publisher: "openai" }],
  }) }));
  await page.route("**/admin/pools/model-rules", route => {
    const terms = changed ? lower : { ...current, input: "6.000000000000" };
    return route.fulfill({ json: envelope({ items: [{
      ...modelRule(true), wire: "responses", enabled: true, supply_ready: true, purchase: lower,
      revision: changed ? "2" : "1", pool_access: { enabled: true, revision: "1" },
      effective: writes.length ? lower : current,
      supplier_price: { percent: null, overrides: {}, rates: terms, terms, selected: true, available: true },
    }] }) });
  });
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    const body = route.request().postDataJSON();
    writes.push(body);
    return route.fulfill({ json: envelope({ applied: true, operation_id: body.operation_id }) });
  });
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: "Настроить fixture-model" }).click();
  const choose = page.getByRole("button", { name: "Выбрать цену" });
  const summary = page.locator(".owner-current-rates");
  await choose.click();
  await summary.getByRole("button", { name: "Позже" }).click();
  await expect(summary.locator("input[type=datetime-local]")).toBeVisible();
  changed = true;
  await page.clock.fastForward(11_000);
  await expect(summary.locator(".price-apply-panel")).toHaveCount(0);
  await expect(summary).not.toHaveAttribute("data-preview");
  await expect(summary.locator("td bdi").first()).toHaveText("$5");
  await choose.click();
  await expect(summary.locator("td bdi").first()).toHaveText("$3");
  await expect(summary.locator(".price-timing")).toHaveCount(0);
  expect(writes).toEqual([]);
  await summary.getByRole("button", { name: "Применить сейчас" }).click();
  await expect(page.locator(".price-quote-selected")).toBeVisible();
  expect(writes).toEqual([{ operation_id: expect.any(String), action: "supplier_use", expected_revision: "2", supplier_terms: lower }]);
});

test("one click publishes an account without a dialog or a separate provider", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const supply = { source, revision: rule, terms };
  const writes: unknown[] = [];
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({
    items: !writes.length ? [] : [{ ...modelRule(true), account_supply: true, revision: "5", enabled: true,
      ready: true, supply_ready: true, effective: terms, purchase: terms, pool_access: { enabled: true, revision: "1" },
      supplier_price: { percent: null, overrides: terms, rates: terms, terms, selected: true, available: true } }],
  }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 2, enabled: true, only: !writes.length } }],
  }) }));
  const catalog = { input: 4_000_000, output: 10_000_000, cacheRead: 200_000, cacheWrite: 500_000 };
  const discounts = { groups: { openai: 5000 } };
  await page.route(`${localAccountsPath}/sale-pricing`, route =>
    route.fulfill({ json: envelope({ revision: rule, discounts, accounts: [],
      bands: { [model]: { catalog, inherited: catalog, minimum: { input: 7_000_000 }, maximum: { input: 7_000_000 } } } }) }));
  const accounts = [{ id: source, label: "Studio Plus", supply_configured: true, subscription: "plus",
    rates: { input: 2000000, output: 5000000, cacheRead: 100000 }, available: true, discount_bps: null, supply },
    { id: rule, label: "Studio Pro", supply_configured: true, subscription: "pro",
      rates: { input: 7000000, output: 5000000, cacheRead: 100000 }, available: true, discount_bps: null,
      supply: { source: rule, revision: source, terms: { ...terms, input: "7.000000000000" }, model_terms: terms } }];
  await page.route(`${localAccountsPath}/sale-pricing?model=${model}`, route =>
    route.fulfill({ json: envelope({ revision: rule, discounts, accounts }) }));
  await page.route(`${localAccountsPath}/model-access`, () => { throw new Error("Already granted privately"); });
  const publishing = hold();
  await page.route(`${localAccountsPath}/supply`, async route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    const body = route.request().postDataJSON();
    await publishing.wait;
    writes.push(body);
    return route.fulfill({ json: envelope({ source, operation_id: body.operation_id, members: 2 }) });
  });
  await page.goto("/admin/pools?tab=models");
  const access = page.getByRole("switch", { name: `Доступ: ${model}`, exact: true });
  await expect(access).not.toBeChecked();
  expect(writes).toEqual([]);
  const row = page.locator(`tr[data-model-id="${model}"]`);
  const prices = row.locator("[data-component] bdi");
  const expected = ["$2", "$5", "$0,1", "$0,25"];
  await expect(prices).toHaveText(expected);
  await page.evaluate(() => document.fonts.ready);
  const height = await row.evaluate(el => el.getBoundingClientRect().height);
  const switchTop = await access.evaluate(el => el.getBoundingClientRect().top);
  // On phones the fourth (preview-only) price occupies a second grid row.
  const previewHeight = await prices.evaluateAll(cells =>
    cells[3]!.getBoundingClientRect().top - cells[0]!.getBoundingClientRect().top);
  const sent = page.waitForRequest(r => r.url().endsWith("/local-accounts/supply"));
  await access.click();
  await sent;
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(access).toBeDisabled();
  await expect(access).not.toBeChecked();
  const name = page.getByRole("button", { name: `Настроить ${model}`, exact: true });
  await expect(name).toHaveAttribute("aria-busy", "true");
  await expect(name).toHaveAccessibleDescription("Публикуем модель…");
  await expect(name).not.toHaveAttribute("data-error");
  expect(await row.evaluate(el => el.getBoundingClientRect().height)).toBeCloseTo(height, 0);
  publishing.release();
  await expect(access).toBeChecked();
  await expect(access).toBeEnabled();
  await expect(name).not.toHaveAttribute("data-relay-tooltip");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const published = ["$2", "$5", "$0,1"];
  await expect(prices).toHaveText(published);
  await expect(row.locator('[data-component^="cacheWrite"]')).toHaveCount(0);
  await expect(row.locator(".owner-catalog-meta")).toHaveCount(0);
  expect(await access.evaluate(el => el.getBoundingClientRect().top)).toBeCloseTo(switchTop, 0);
  expect(await row.evaluate(el => el.getBoundingClientRect().height)).toBeCloseTo(height - previewHeight, 0);
  await page.screenshot({ path: info.outputPath("model-switch.png"), animations: "disabled" });
  await name.click();
  const ledger = page.locator(".owner-current-rates");
  await expect(ledger.locator("td > bdi")).toHaveText(published);
  await expect(ledger.locator('[data-component^="cacheWrite"]')).toHaveCount(0);
  await expect(page.locator(".price-quote-card")).toHaveCount(2);
  await expect(page.locator(".price-quote-card").filter({ hasText: "Studio Plus" })).toContainText("Выбранный прайс");
  await expect(page.locator(".price-quote-card").filter({ hasText: "Studio Plus" })
    .getByRole("img", { name: "Источник готов" })).toHaveAttribute("data-status", "ready");
  await expect(page.locator(".price-quote-card").filter({ hasText: "Studio Pro" })).toContainText("$7");
  await expect(page.getByRole("button", { name: "Проверить и опубликовать" })).toHaveCount(0);
  expect(writes).toEqual([{ operation_id: expect.any(String), account: source, model,
    expected_access: "0", expected_revision: rule, included_capacity: true,
    peers: [{ account: rule, expected_revision: source }] }]);
});

async function expectQuoteFooter(card: Locator) {
  const cell = card.locator("footer.relay-card-action-strip > :only-child");
  await expect(cell).toBeVisible();
  const layout = await cell.evaluate(node => {
    const box = node.getBoundingClientRect();
    const bounds = node.closest("li")!.getBoundingClientRect();
    return {
      inset: Math.max(box.left - bounds.left, bounds.right - box.right, bounds.bottom - box.bottom),
      height: box.height, border: getComputedStyle(node).borderTopWidth,
    };
  });
  expect(layout.inset).toBeLessThan(2);
  expect(layout.height).toBe(44);
  expect(layout.border).toBe("0px");
}

test("account quote applies the complete tariff once from the selected range without a dialog", async ({ page }, info) => {
  if (info.project.name.startsWith("desktop")) await page.addInitScript(theme => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru" },
  }), info.project.name.endsWith("dark") ? "dark" : "light");
  await mountHostedPool(page);
  const model = "fixture-model";
  const base = { input: "0.005000000000", output: "0.030000000000", cached: "0.000500000000" };
  const live = { ...base, bands: [{ after: 272000, rates: { input: "0.01", output: "0.045" } }] };
  const offer = { ...base, short: "0.01", long: "0.02",
    bands: [{ after: 272000, rates: { input: "0.008", output: "0.04", short: "0.02", long: "0.04" } }] };
  const writes: unknown[] = [];
  const saving = hold();
  let applied = false;
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), account_supply: true, revision: applied ? "6" : "5", enabled: true, wire: "responses",
    supply_ready: true, effective: base, effective_terms: applied ? offer : live, purchase: base,
    pool_access: { enabled: true, revision: "2" },
    supplier_price: { percent: null, overrides: {}, rates: base, terms: applied ? offer : live, selected: true, available: true },
  }] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: true, only: false },
      reference: { kind: "official", cache_write_kind: "catalog", rates: {
        input: "0.062500000000", output: "0.375000000000", cacheWrite30m: "0.125000000000",
      } } }],
  }) }));
  const row = { id: source, label: "Studio Plus", supply_configured: true, subscription: "plus", available: true,
    allowed: true, settings: { revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: null },
    discount_bps: 9200, rates: { input: 5000, output: 30000, cacheRead: 500 },
    supply: { source, revision: rule, protocol: "responses", terms: offer } };
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: rule, discounts: {}, accounts: route.request().url().includes("?model=") ? [row] : [],
  }) }));
  await page.route(`${localAccountsPath}/${source}/member`, route => route.fulfill({ json: envelope({
    revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: null,
    sale_pricing: { models: { [model]: { discountBps: 9200 } } },
    items: [{ model, publisher: "openai", allowed: true, reference: {
      input: 62500, output: 375000, cacheRead: 6250, cacheWrite30m: 125000, cacheWrite12h: 250000,
      above272k: { standard: { input: 100000, output: 500000, cacheWrite30m: 250000, cacheWrite12h: 500000, cacheWrite5m: 300000 } },
    } }],
  }) }));
  await page.route(`${localAccountsPath}/supply`, async route => {
    const body = route.request().postDataJSON();
    writes.push(body);
    if (writes.length === 1) return route.fulfill({ status: 409, json: { error: { code: "rule_changed" } } });
    await saving.wait;
    applied = true;
    return route.fulfill({ json: envelope({ source, operation_id: body.operation_id }) });
  });
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const card = page.locator(".price-quote-card");
  const use = card.getByRole("button", { name: "Выбрать цену" });
  const ledger = page.locator(".owner-current-rates td > bdi");
  await expect(card.getByRole("switch")).toBeChecked();
  await expect(card.getByRole("checkbox")).toHaveCount(0);
  await expect(page.locator(".owner-catalog-detail").getByRole("tablist")).toHaveCount(0);
  await expect(page.locator(".owner-current-rates .owner-price-range")).toBeVisible();
  await expect(card.locator("dd")).toHaveText(["$0,005", "$0,03", "$0,0005", "$0,01", "$0,02"]);
  const currentWrites = page.locator('.owner-current-rates [data-component^="cacheWrite"]');
  await expect(currentWrites).toHaveCount(0);
  await expect(page.locator(".owner-current-rates")).not.toContainText("Справочная цена");
  await expect(ledger.first()).toHaveAttribute("data-relay-tooltip", "Официальная цена: $0,0625");
  await expect(card.locator("dd bdi").nth(3)).toHaveAttribute("data-relay-tooltip", "Справочная цена: $0,125");
  const layout = await card.evaluate(node => {
    const rows = Array.from(node.querySelectorAll("dl > div"), row => row.getBoundingClientRect());
    return {
      grid: node.parentElement!.clientWidth, width: node.getBoundingClientRect().width,
      overflow: node.scrollWidth - node.clientWidth,
      stacked: rows.length === 5 && rows.every((row, i) => i === 0 || row.top >= rows[i - 1]!.bottom - 1),
    };
  });
  if (layout.grid >= 2 * 264 + 12) expect(layout.width).toBeLessThan(layout.grid / 2);
  else expect(Math.abs(layout.width - layout.grid)).toBeLessThan(2);
  expect(layout.overflow).toBeLessThanOrEqual(1);
  expect(layout.stacked).toBe(true);
  await expectQuoteFooter(card);
  await page.locator(".owner-price-range button").last().click();
  await expect(page.locator(".owner-catalog-meta")).not.toContainText("API: 1");
  await expect(page.locator(".owner-catalog-meta")).toContainText("Источников в пуле: 1");
  await expect(ledger).toHaveText(["$0,01", "$0,045", "$0,0005"]);
  await expect(currentWrites).toHaveCount(0);
  expect(await ledger.evaluateAll(cells => cells.every(cell => cell.getClientRects().length === 1))).toBe(true);
  await expect(card.locator("dd")).toHaveText(["$0,008", "$0,04", "$0,0005", "$0,02", "$0,04"]);
  await expect(page.locator(".supplier-price-summary, .owner-catalog-panel details")).toHaveCount(0);
  await page.mouse.move(0, 0);
  await page.locator(".owner-catalog-detail").screenshot({ path: info.outputPath("account-range.png"), animations: "disabled" });
  await expect(ledger.first()).not.toHaveAttribute("data-relay-tooltip");
  const summary = page.locator(".owner-current-rates");
  const height = await summary.evaluate(el => el.clientHeight);
  await use.hover();
  await expect(summary).toContainText("Предпросмотр · Studio Plus");
  await expect(ledger).toHaveText(["$0,008", "$0,04", "$0,0005", "$0,02", "$0,04"]);
  await expect(currentWrites).toHaveCount(2);
  await expect(summary.locator("del")).toHaveText(["$0,01", "$0,045"]);
  expect(await summary.evaluate(el => el.clientHeight)).toBe(height);
  await page.locator(".owner-catalog-detail").screenshot({ path: info.outputPath("account-preview.png"), animations: "disabled" });
  await page.mouse.move(0, 0);
  await expect(ledger).toHaveText(["$0,01", "$0,045", "$0,0005"]);
  await expect(currentWrites).toHaveCount(0);
  await card.getByRole("button", { name: "Настроить цены: Studio Plus" }).focus();
  await page.keyboard.press("Tab");
  await expect(use).toBeFocused();
  await expect(summary).toContainText("Предпросмотр · Studio Plus");
  await page.keyboard.press("Shift+Tab");
  await expect(summary).not.toHaveAttribute("data-preview");
  expect(writes).toHaveLength(0);
  await card.getByRole("button", { name: "Настроить цены: Studio Plus" }).click();
  const editor = page.getByRole("dialog", { name: "Цены аккаунта" });
  await expect(editor.getByRole("button", { name: /> 272\s000/ })).toHaveAttribute("aria-pressed", "true");
  await expect(editor.locator(".account-pricing-cells input")).toHaveCount(5);
  await expect(editor.locator(".account-pricing-cells")).not.toContainText("Запись 5 мин");
  await expect(editor.getByRole("textbox", { name: `Вход · ${model}`, exact: true })).toHaveAttribute("placeholder", "0,008");
  await editor.screenshot({ path: info.outputPath("account-range-edit.png"), animations: "disabled" });
  await editor.getByRole("button", { name: "Отмена" }).click();
  expect(writes).toHaveLength(0);
  const apply = summary.getByRole("button", { name: "Применить сейчас" });
  await expect(apply).toHaveCount(0);
  await use.press("Enter");
  await expect(apply).toBeEnabled();
  await expect(summary).toContainText("Предпросмотр · Studio Plus");
  await page.keyboard.press("Escape");
  await expect(use).toBeFocused();
  await expect(summary).not.toHaveAttribute("data-preview");
  await expect(apply).toHaveCount(0);
  await use.click();
  await expect(summary.getByRole("button", { name: "Сразу" })).toHaveAttribute("aria-pressed", "true");
  expect(writes).toHaveLength(0);
  await apply.click();
  await expect(card.getByRole("alert")).toContainText("Правило изменилось");
  await expect(apply).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await use.click();
  await apply.click();
  try {
    await expect(card.locator('button[aria-busy="true"]')).toBeDisabled();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(ledger).toHaveText(["$0,01", "$0,045", "$0,0005"]);
  } finally { saving.release(); }
  await expect(card.locator(".price-quote-selected")).toHaveText("Выбранный прайс");
  await expectQuoteFooter(card);
  await expect(ledger).toHaveText(["$0,008", "$0,04", "$0,0005", "$0,02", "$0,04"]);
  await expect(currentWrites.locator("td")).toHaveText(["$0,02", "$0,04"]);
  expect(writes).toEqual([0, 1].map(() => ({ operation_id: expect.any(String), account: source, model,
    expected_access: "2", expected_revision: rule, included_capacity: false,
    use_price: { item: rule, revision: "5", timing: { mode: "now", notify: true } } })));
});

test("account quotes use only the priced windows of their own protocol", async ({ page }) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const base = { input: "1", output: "2", cached: "0" };
  const accounts = (["messages", "responses"] as const).map((protocol, index) => ({
    id: index ? rule : source, label: protocol, supply_configured: true, subscription: "plus", available: true,
    allowed: true, settings: { revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: null },
    discount_bps: null, rates: {}, supply: { source: index ? rule : source, revision: rule, protocol,
      terms: { ...base, ...(index ? { short: "0" } : { long: "3" }) } },
  }));
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 2, enabled: true, only: true } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: rule, discounts: {}, accounts: route.request().url().includes("?model=") ? accounts : [],
  }) }));
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  for (const [name, label, rate] of [["messages", "Запись 1 час", "$3"], ["responses", "Запись 30 мин", "$0"]] as const) {
    const card = page.locator(".price-quote-card").filter({ hasText: name });
    await expect(card.locator("dt").filter({ hasText: "Запись" })).toHaveText([label]);
    await expect(card.locator("dd").last()).toHaveText(rate);
  }
});

test("scheduled account writes stay outside current prices and follow the selected range", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const rates = { input: "0.200000000000", output: "1.000000000000", cached: "0.010000000000" };
  const next = { ...rates, short: "0.250000000000", long: "0.500000000000",
    bands: [{ after: 272000, rates: { short: "0.500000000000", long: "1.000000000000" } }] };
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), model, wire: "responses", enabled: true, supply_ready: true, purchase: rates,
    pool_access: { enabled: true, revision: "1" }, effective: rates, effective_terms: applied ? next : rates,
  }] }) }));
  const writes: unknown[] = [];
  let pending = { id: source, action: "price", rates, terms: next, effective_at_s: 1_900_000_001,
    reason: "Price update", recipients: 0, due: false };
  let applied = false;
  await page.route("**/admin/pools/model-publications", route => {
    if (route.request().method() === "POST") {
      const body = route.request().postDataJSON();
      writes.push(body);
      if (body.change.timing.mode === "now") applied = true;
      else pending = { ...pending, id: body.operation_id, effective_at_s: body.change.timing.effective_at_s, recipients: 1 };
      return route.fulfill({ json: envelope({ applied: true, operation_id: body.operation_id }) });
    }
    return route.fulfill({ json: envelope({
    earliest_effective_at_s: 1_800_000_000, items: [{
      model, revision: applied ? "2" : "1", enabled: true, scope_id: rule, rates, protocol: "responses", terms: applied ? next : rates,
      pending: applied ? null : pending,
      impact: { workspaces: 0, keys: 0, reserved: 0, holds: 0 },
    }],
    }) });
  });
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model, publisher: "fixture" }],
  }) }));
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const summary = page.locator(".owner-current-rates");
  const planned = page.getByRole("region", { name: "Изменение цены запланировано" });
  await expect(summary.locator("td")).toHaveText(["$0,2", "$1", "$0,01"]);
  await expect(planned.locator("bdi")).toHaveText(["$0,25", "$0,5"]);
  await summary.locator(".owner-price-range button").last().click();
  await expect(planned.locator("bdi")).toHaveText(["$0,5", "$1"]);
  await expect(summary.locator("td")).toHaveText(["$0,2", "$1", "$0,01"]);
  await expect(planned.locator("time")).not.toContainText("UTC");
  await page.locator(".owner-catalog-detail").screenshot({ path: info.outputPath("planned.png"), animations: "disabled" });
  await planned.getByRole("button", { name: "Перенести" }).click();
  const date = planned.locator("input[type=datetime-local]");
  await date.fill("2020-01-01T00:00");
  await expect(planned.getByRole("button", { name: "Сохранить" })).toBeDisabled();
  await date.fill("2031-07-16T14:25");
  const seconds = await date.evaluate((input: HTMLInputElement) => Date.parse(input.value) / 1000);
  await planned.getByRole("switch").check();
  expect(await planned.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await planned.screenshot({ path: info.outputPath("reschedule.png"), animations: "disabled" });
  await planned.getByRole("button", { name: "Сохранить" }).click();
  await expect(planned.locator("time")).toHaveAttribute("datetime", new Date(seconds * 1000).toISOString());
  await planned.getByRole("switch").uncheck();
  await planned.getByRole("button", { name: "Применить сейчас" }).click();
  await expect(planned).toHaveCount(0);
  await expect(summary.locator("td")).toHaveText(["$0,2", "$1", "$0,01", "$0,5", "$1"]);
  expect(writes).toEqual([
    { operation_id: pending.id, model, expected_revision: "1", change: { action: "retime", plan_id: source,
      timing: { mode: "scheduled", effective_at_s: seconds, notify: true } } },
    { operation_id: expect.any(String), model, expected_revision: "1", change: { action: "retime", plan_id: pending.id,
      timing: { mode: "now", notify: false } } },
  ]);
});

test("adding capacity keeps the token acknowledgement inline and never writes a price", async ({ page }) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const writes: unknown[] = [];
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), supply_ready: true, enabled: true, purchase: terms, effective: terms,
    pool_access: { enabled: true, revision: "2" }, account_supply: !!writes.length,
  }] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: true, only: false } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: rule, discounts: {}, accounts: [{ id: source, label: "Studio Plus", supply_configured: true, subscription: "plus",
      available: true, discount_bps: null, rates: {}, supply: { source, revision: rule, terms } }],
  }) }));
  await page.route(`${localAccountsPath}/supply`, route => {
    const body = route.request().postDataJSON();
    writes.push(body);
    return route.fulfill({ json: envelope({ source, operation_id: body.operation_id }) });
  });
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const card = page.locator(".price-quote-card");
  const add = card.getByRole("button", { name: "Добавить аккаунт" });
  await expect(add).toBeDisabled();
  await expectQuoteFooter(card);
  await card.getByRole("checkbox").check();
  await add.hover();
  await expect(page.locator(".owner-current-rates")).not.toHaveAttribute("data-preview");
  expect(writes).toHaveLength(0);
  await add.click();
  await expect(add).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(writes).toEqual([{ operation_id: expect.any(String), account: source, model,
    expected_access: "2", expected_revision: rule, included_capacity: true }]);
});

for (const discounted of [true, false]) {
test(`an unselected API quote cannot replace ${discounted ? "the model discount" : "two accounts after quota recovery"} on first publication`, async ({ page }) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const terms = { input: "2.000000000000", output: "5.000000000000", cached: "0.100000000000" };
  const api = { ...terms, input: "8.000000000000" };
  const discounts = discounted ? { groups: { openai: 5000 } } : {};
  const members = discounted ? 1 : 2;
  let quota = !discounted;
  const apiWrites: unknown[] = [];
  let published = false;
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members, enabled: true, only: false } }],
  }) }));
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    apiWrites.push(route.request().postDataJSON());
    return route.fulfill({ status: 409 });
  });
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), wire: "responses", purchase: terms, supply_ready: true, enabled: published,
    effective: published ? terms : null, pool_access: { enabled: published, revision: published ? "1" : "0" },
    supplier_price: { percent: null, overrides: {}, terms: api, rates: api, selected: false, available: true },
  }] }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route => route.fulfill({ json: envelope({
    revision: source, discounts, accounts: [], bands: { [model]: { account_supply: true,
      inherited: discounted ? {} : { input: 2000000, output: 5000000, cacheRead: 100000 }, minimum: {}, maximum: {},
      catalog: discounted ? { input: 4000000, output: 10000000, cacheRead: 200000 } : undefined } },
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing?model=${model}`, route => route.fulfill({ json: envelope({
    revision: source, discounts, accounts: [source, rule].slice(0, members).map(id => ({
      id, label: "Studio", supply_configured: true, subscription: "plus", available: !quota, discount_bps: discounted ? 5000 : null,
      rates: {}, ...quota ? { supply_block: "quota" } : { supply: { source: id, revision: rule, terms } },
    })),
  }) }));
  await page.route(`${localAccountsPath}/supply`, route => {
    const body = route.request().postDataJSON();
    expect(body.expected_revision).toBe(rule);
    expect(body.expected_access).toBe("0");
    expect(body.peers).toEqual(discounted ? [] : [{ account: rule, expected_revision: rule }]);
    expect(quota).toBe(false);
    published = true;
    return route.fulfill({ json: envelope({ source, operation_id: body.operation_id, members }) });
  });
  await page.goto("/admin/pools?tab=models");
  const row = page.locator(`tr[data-model-id="${model}"]`);
  const prices = row.locator("[data-component] bdi");
  await expect(prices).toHaveText(["$2", "$5", "$0,1"]);
  if (quota) {
    await row.getByRole("switch").click();
    await expect(row.getByRole("button", { name: `Настроить ${model}` })).toHaveAccessibleDescription("Квота или лимит запросов исчерпаны.");
    await expect(row.getByRole("switch")).not.toBeChecked();
    quota = false;
  }
  await row.getByRole("switch").click();
  await expect(row.getByRole("switch")).toBeChecked();
  await expect(prices).toHaveText(["$2", "$5", "$0,1"]);
  await row.getByRole("button", { name: `Настроить ${model}` }).click();
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(["$2", "$5", "$0,1"]);
  expect(published).toBe(true);
  expect(apiWrites).toEqual([]);
});
}

function accountPriceGroup(withOverride = false) {
  const models = ["gpt-6.3-astra", "gpt-6.2-astra", "gpt-6-astra", "gpt-6.2-sol", "gpt-6.1-sol"];
  const bases = [[8, 40, .4, 10], [8, 40, .4, 10], [10, 50, 1, 12.5], [2, 10, .1, 2.5], [2, 10, .1, 2.5]];
  const bands = Object.fromEntries(models.map((model, i) => {
    const [input, output, cacheRead, cacheWrite] = bases[i]!.map(rate => rate * 1_000_000);
    const catalog = { input, output, cacheRead, cacheWrite };
    const fixed = withOverride && i === 1 ? { input: 160_000, output: 800_000, cacheRead: 8_000, cacheWrite: 200_000 } : {};
    return [model, { catalog, inherited: catalog, minimum: fixed, maximum: fixed }];
  }));
  return { models, bases, bands };
}

test("published account models show cache reads and priced write windows inline", async ({ page }, info) => {
  if (info.project.name.startsWith("desktop")) {
    await page.setViewportSize({ width: 950, height: 750 });
    await page.addInitScript(theme => Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru" },
    }), info.project.name.endsWith("dark") ? "dark" : "light");
  }
  await mountHostedPool(page);
  const { models, bases, bands } = accountPriceGroup();
  const items = models.map((model, i) => {
    const [input, output, cached, short] = bases[i]!.map(rate => (rate / 40).toFixed(12));
    const long = ([20, 20, 25, 5, 5][i]! / 40).toFixed(12);
    return { ...modelRule(true), model, id: rule.slice(0, -1) + i, account_supply: true, enabled: true,
      supply_ready: true, effective: { input, output, cached }, pool_access: { enabled: true, revision: "1" },
      wire: "responses", effective_terms: { input, output, cached, short, long } };
  });
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: models.map(model => ({ model, publisher: "openai", local: { model, members: 2, enabled: true, only: false } })),
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route => route.fulfill({ json: envelope({
    revision: source, accounts: [], discounts: { groups: { openai: 9750 } }, bands,
  }) }));
  await page.goto("/admin/pools?tab=models");
  const table = page.getByRole("table", { name: "Модели" });
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Вход", "Выход", "Чтение кэша", "Запись 30 мин", "Запись 12 ч", "Статус"]);
  await expect(table).toHaveAccessibleDescription("USD / 1 млн токенов");
  await expect(table.getByRole("row")).toHaveCount(models.length + 1);
  await expect(page.locator(".owner-catalog-toolbar, .owner-model-drag-handle, .owner-catalog-group")).toHaveCount(0);
  const rows = page.locator("tr[data-model-id]");
  await expect(rows.locator(".owner-catalog-name")).toHaveText(models);
  await expect(rows.getByRole("switch", { checked: true })).toHaveCount(models.length);
  await expect(rows.getByRole("button")).toHaveCount(models.length);
  const prices = ["$0,2", "$1", "$0,01", "$0,25", "$0,5"];
  await expect(rows.first().locator("[data-component] bdi")).toHaveText(prices);
  await expect(rows.locator("[data-component] bdi")).toHaveCount(5 * models.length);
  await expect(rows.locator('[data-component^="cacheWrite"]')).toHaveCount(2 * models.length);
  await expect(rows.locator(".owner-catalog-meta")).toHaveCount(0);
  await page.evaluate(() => document.fonts.ready);
  expect(await rows.evaluateAll(list => list.every(row => row.children.length === 7
    && row.getBoundingClientRect().height <= (row.clientWidth <= 640 ? 200 : 64) && row.getBoundingClientRect().right <= innerWidth
    && [...row.querySelectorAll("th, td, bdi")].every(el => el.scrollWidth <= el.clientWidth + 1
      && el.getClientRects().length === 1)))).toBe(true);
  await page.screenshot({ path: info.outputPath("published-group.png"), animations: "disabled" });
  await rows.first().getByRole("button").click();
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(prices);
  await page.getByRole("button", { name: "Все модели", exact: true }).click();
  const toggle = modelGroups(page);
  await toggle.press("Enter");
  await expect(toggle).toHaveAttribute("aria-expanded", "true");
  await expect(page.locator(".owner-catalog-group")).toHaveCount(1);
  await page.getByRole("searchbox", { name: "Найти модель" }).fill("no-such-model");
  await expect(page.getByText("Модели не найдены.", { exact: true })).toBeVisible();
  await toggle.press("Space");
  await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await expect(rows).toHaveCount(models.length);
  await expect(page.locator(".owner-catalog-group, .owner-catalog-toolbar")).toHaveCount(0);
});

test("published account models keep a paused price and separate mixed write windows", async ({ page }) => {
  await mountHostedPool(page);
  const rates = { input: "2.000000000000", output: "5.000000000000", cached: "0.100000000000" };
  const models = ["paused-model", "short-model", "message-model", "generic-model"];
  const items = models.map((model, index) => ({
    ...modelRule(true), model, id: rule.slice(0, -1) + index, enabled: true, supply_ready: true,
    pool_access: { enabled: index !== 0, revision: "1" }, wire: index === 2 ? "messages" : "responses",
    effective: index ? rates : null, effective_terms: !index ? null : {
      ...rates, ...(index === 1 ? { short: "0.000000000000" } : index === 2 ? { long: "7.000000000000" } : {}),
    },
  }));
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items }) }));
  await page.route("**/admin/pools/model-publications", route => route.fulfill({ json: envelope({
    earliest_effective_at_s: 1_800_000_000, items: [{
      model: models[0], revision: "2", enabled: true, scope_id: rule, rates, protocol: "responses",
      terms: { ...rates, long: "9.000000000000" }, pending: null,
      impact: { workspaces: 0, keys: 0, reserved: 0, holds: 0 },
    }],
  }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false,
    items: models.map(model => ({ model, publisher: "fixture",
      reference: { kind: "catalog", rates: { ...rates, cacheWrite: "77.000000000000" } } })),
  }) }));
  await page.goto("/admin/pools?tab=models");
  const table = page.getByRole("table", { name: "Модели" });
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Вход", "Выход", "Чтение кэша", "Запись кэша", "Статус"]);
  for (const [index, component, label, value] of [
    [0, "cacheWrite12h", "12 ч", "$9"], [1, "cacheWrite30m", "30 мин", "$0"],
    [2, "cacheWrite1h", "1 час", "$7"],
  ] as const) {
    const writes = table.locator(`tr[data-model-id="${models[index]}"] [data-component^="cacheWrite"]`);
    await expect(writes).toHaveCount(1);
    await expect(writes).toHaveAttribute("data-component", component);
    await expect(writes.locator("bdi")).toHaveText(value);
    await expect(writes.locator("small")).toHaveText([label]);
  }
  await expect(table.locator('tr[data-model-id="generic-model"] [data-component^="cacheWrite"]')).toHaveCount(0);
});

test("group switch skips live models and rolls back only rejected account grants", async ({ page }, info) => {
  const embedded = info.project.name === "desktop-light";
  if (embedded) {
    await page.setViewportSize({ width: 950, height: 650 });
    await page.addInitScript(() => Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, theme: "light", locale: "ru", sidebarCollapsed: false },
    }));
  }
  await mountHostedPool(page);
  const models = ["gpt-live", "gpt-new", "gpt-busy", "gpt-missing"];
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const live = new Set(["gpt-live"]);
  const granted = new Set(live);
  const attempts: string[] = [];
  const edits: unknown[] = [];
  const band = { minimum: {}, maximum: {}, inherited: { input: 2_000_000, output: 5_000_000, cacheRead: 100_000 } };
  let revision = rule;
  const liveRule = (model: string) => ({ ...modelRule(true), model, account_supply: true, revision: "5",
    id: model === "gpt-live" ? rule : model === "gpt-new" ? source : "8ae68d96-50b2-4de7-94fd-c44af8a46422",
    enabled: true, supply_ready: true, effective: terms, purchase: terms,
    pool_access: { enabled: true, revision: "1" } });
  await page.route("**/admin/pools/model-rules", route =>
    route.fulfill({ json: envelope({ items: Array.from(live, liveRule) }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: revision, has_custom_order: false,
    items: models.map(model => ({ model, publisher: "openai", local: {
      model, members: 1, enabled: granted.has(model), only: !live.has(model),
    } })),
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route =>
    route.fulfill({ json: envelope({ revision, discounts: {}, accounts: [],
      bands: { "gpt-live": band, "gpt-new": band, "gpt-busy": band } }) }));
  await page.route(`${localAccountsPath}/model-access`, route => {
    const body = route.request().postDataJSON();
    expect(body.expected_revision).toBe(revision);
    edits.push(body);
    for (const model of body.models) {
      if (body.enabled) granted.add(model);
      else granted.delete(model);
    }
    revision = body.enabled ? source : "7a11309a-fd17-4214-a6bc-2886064582ee";
    return route.fulfill({ json: envelope({ revision, enabled: body.enabled }) });
  });
  await page.route(`${localAccountsPath}/sale-pricing?model=*`, route => {
    const model = new URL(route.request().url()).searchParams.get("model")!;
    // Opening an off model still reads its prices, but it has no eligible offer.
    const available = granted.has(model);
    return route.fulfill({ json: envelope({ revision, discounts: {}, accounts: [{
      id: source, label: "Studio Plus", supply_configured: true, available, subscription: "plus", discount_bps: null, rates: {},
      ...!available ? { supply_block: "disabled" } : model === "gpt-missing"
        ? { supply_block: "unpriced" } : { supply: { source, revision: rule, terms } },
    }] }) });
  });
  await page.route(`${localAccountsPath}/supply`, route => {
    const body = route.request().postDataJSON();
    expect(body.expected_access).toBe("0");
    expect(granted.has(body.model)).toBe(true);
    attempts.push(body.model);
    if (body.model === "gpt-busy" && attempts.length === 2)
      return route.fulfill({ status: 409, json: { error: { code: "account_route_unavailable" } } });
    live.add(body.model);
    return route.fulfill({ json: envelope({ source, operation_id: body.operation_id, members: 1 }) });
  });
  await page.goto("/admin/pools?tab=models");
  if (embedded) await expect(page.locator('[data-desktop-pane="true"]')).toBeVisible();
  const access = (id: string) => page.getByLabel(`Доступ: ${id}`, { exact: true });
  const group = page.getByLabel("Доступ для группы OpenAI", { exact: true });
  await expect(access("gpt-live")).toBeChecked();
  await expect(access("gpt-new")).not.toBeChecked();
  expect(edits).toEqual([]);
  await modelGroups(page).click();
  await group.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(access("gpt-new")).toBeChecked();
  const busy = page.getByRole("button", { name: "Настроить gpt-busy" });
  const missing = page.getByRole("button", { name: "Настроить gpt-missing" });
  const unavailable = "Модель сейчас недоступна через этот аккаунт.";
  await expect(busy).toHaveAccessibleDescription(unavailable);
  await expect(missing).toHaveAccessibleDescription(/Для публикации нужны актуальные цены/);
  await expect(access("gpt-busy")).toHaveAccessibleDescription(unavailable);
  await expect(group).toBeEnabled();
  await expect(group).toHaveJSProperty("indeterminate", true);
  await expect(access("gpt-busy")).not.toBeChecked();
  await expect(access("gpt-missing")).not.toBeChecked();
  expect(attempts).toEqual(["gpt-new", "gpt-busy"]);
  expect(edits).toEqual([
    { models: models.slice(1), enabled: true, expected_revision: rule, operation_id: expect.any(String) },
    { models: models.slice(2), enabled: false, expected_revision: source, operation_id: expect.any(String) },
  ]);
  expect([...granted]).toEqual([...live]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
  const rows = page.locator("tr[data-model-id]");
  await expect(rows.locator(".owner-catalog-name[data-error]")).toHaveCount(2);
  await expect(rows.locator(".owner-catalog-meta, .owner-catalog-mixed")).toHaveCount(0);
  const heights = await rows.evaluateAll(items => items.map(row => row.getBoundingClientRect().height));
  expect(Math.max(...heights) - Math.min(...heights)).toBeLessThanOrEqual(1);
  await expect(busy).not.toHaveCSS("color", await rows.first().locator(".owner-catalog-name").evaluate(el => getComputedStyle(el).color));
  await page.mouse.move(0, 0);
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("model-group.png"), animations: "disabled" });
  await busy.hover();
  await expect(hint).toContainText(unavailable);
  expect(await hint.evaluate(el => {
    const box = el.getBoundingClientRect();
    return box.left >= 0 && box.top >= 0 && box.right <= innerWidth && box.bottom <= innerHeight;
  })).toBe(true);
  await page.screenshot({ path: info.outputPath("model-error.png"), animations: "disabled" });
  await page.mouse.move(0, 0);
  await expect(hint).toHaveCount(0);
  await access("gpt-busy").hover();
  await expect(hint).toContainText(unavailable);
  await page.mouse.move(0, 0);
  await access("gpt-missing").focus();
  await page.keyboard.press("Shift+Tab");
  await expect(missing).toBeFocused();
  await expect(hint).toContainText("Для публикации нужны актуальные цены");
  await page.keyboard.press("Escape");
  await expect(hint).toHaveCount(0);
  if (info.project.name.startsWith("mobile")) {
    const session = await page.context().newCDPSession(page);
    await session.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await busy.scrollIntoViewIfNeeded();
    const box = (await busy.boundingBox())!;
    await session.send("Input.dispatchTouchEvent", { type: "touchStart",
      touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
    await expect(hint).toContainText(unavailable);
    await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    await expect(hint).toContainText(unavailable);
    await expect(busy).toBeVisible();
    await session.send("Input.dispatchTouchEvent", { type: "touchStart",
      touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }] });
    await session.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    const back = page.getByRole("button", { name: "Все модели", exact: true });
    await expect(back).toBeVisible();
    await expect(hint).toHaveCount(0);
    await back.click();
    await session.detach();
  }
  await access("gpt-busy").click();
  await expect(access("gpt-busy")).toBeChecked();
  await expect(busy).not.toHaveAttribute("data-error");
  await expect(busy).not.toHaveAttribute("data-relay-tooltip");
  await expect(missing).toHaveAccessibleDescription(/Для публикации нужны актуальные цены/);
  await busy.click();
  await expect(page.getByRole("button", { name: "Все модели", exact: true })).toBeVisible();
});

for (const mixed of [false, true]) {
test(`first API price publishes the only configured supplier terms ${mixed ? "beside private and paused accounts" : "with the switch"}`, async ({ page }) => {
  await mountHostedPool(page, { accounts: mixed });
  const model = "fixture-model";
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const writes: unknown[] = [];
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, ...(mixed && { local_revision: source }),
    items: [{ model, publisher: "openai", ...(mixed && { local: { model, members: 2, enabled: true, only: false } }) }],
  }) }));
  let complete = false;
  if (mixed) {
    const account = { label: "Private", subscription: "plus", discount_bps: null, rates: {} };
    await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
      revision: source, discounts: {}, accounts: route.request().url().includes("?model=") ? [
        { ...account, id: source, available: true, supply_block: "private_only", ...(complete && { supply_configured: false }) },
        { ...account, id: rule, available: false, supply_block: "paused", supply_configured: false },
      ] : [],
    }) }));
    await page.route(`${localAccountsPath}/supply`, () => { throw new Error("No account offer"); });
  }
  await page.route("**/admin/pools/model-rules", route => {
    const enabled = writes.length > 0;
    return route.fulfill({ json: envelope({ items: [{ ...modelRule(true), wire: "responses", supply_ready: true,
      enabled, pool_access: { enabled, revision: enabled ? "1" : "0" }, purchase: terms,
      draft: enabled ? terms : null, effective: enabled ? terms : null,
      supplier_price: { percent: null, overrides: {}, terms, rates: terms, selected: enabled, available: true },
    }] }) });
  });
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    const command = route.request().postDataJSON();
    writes.push(command);
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/pools?tab=models");
  const access = page.getByRole("switch", { name: `Доступ: ${model}` });
  await expect(access).not.toBeChecked();
  if (mixed) {
    await access.click();
    await expect(page.getByRole("button", { name: `Настроить ${model}` }))
      .toHaveAccessibleDescription("Не удалось подтвердить включение. Проверьте статус модели.");
    expect(writes).toEqual([]);
    complete = true;
  }
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const card = page.locator('.price-quote-card[data-source-kind="api"]');
  await expect(card).toBeVisible();
  await expect(card.getByRole("button", { name: "Опубликовать тариф" })).toHaveCount(0);
  expect(writes).toEqual([]);
  await page.getByRole("button", { name: "Все модели" }).click();
  await access.click();
  await expect(access).toBeChecked();
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  await expect(card).toContainText("Выбранный прайс");
  expect(writes).toEqual([{ operation_id: expect.any(String), action: "supplier_publish",
    supplier_terms: terms, expected_revision: "0" }]);
});
}

test("a rejected API switch explains the conflict on the model, not in a page banner", async ({ page }) => {
  await mountHostedPool(page, { accounts: false });
  const terms = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const base = { ...modelRule(true), wire: "responses", purchase: terms, pool_access: { enabled: false, revision: "0" } };
  const price = { percent: null, overrides: {}, rates: terms, selected: false, available: true };
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model: base.model, publisher: "openai" }],
  }) }));
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [
    { ...base, supplier_price: { ...price, terms } },
    { ...base, id: source, source_id: rule, supplier_price: { ...price,
      terms: { output: terms.output, input: terms.input, cached: terms.cached } } },
  ] }) }));
  const writes: string[] = [];
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    writes.push(route.request().postDataJSON().action);
    return route.fulfill({ status: 409, json: { error: { code: "rule_changed" } } });
  });
  await page.goto("/admin/pools?tab=models");
  const access = page.getByRole("switch", { name: `Доступ: ${base.model}` });
  await access.click();
  const name = page.getByRole("button", { name: `Настроить ${base.model}` });
  await expect(name).toHaveAccessibleDescription(/Правило изменилось/);
  await expect(access).not.toBeChecked();
  await expect(page.getByRole("alert")).toHaveCount(0);
  await name.hover();
  await expect(page.getByRole("tooltip")).toContainText("Правило изменилось");
  expect(writes).toEqual(["supplier_publish"]);
});

test("group increases use one local deadline and notification choice for the reviewed batch", async ({ page }) => {
  await mountHostedPool(page, { accounts: false });
  const model = "fixture-model", revision = "c".repeat(64);
  const rates = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const changes: unknown[] = [];
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [{
    ...modelRule(true), enabled: true, supply_ready: true, purchase: rates, effective: rates,
    pool_access: { enabled: true, revision: "1" },
  }] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model, publisher: "openai" }],
  }) }));
  await page.route("**/admin/pools/model-price-drafts/preview", route => route.fulfill({ json: envelope({
    revision, rows: [{ model, rates: { ...rates, input: "4.000000000000" }, replaces_draft: false,
      below_cost: false, keeps_cache_read: false, save_draft: true, publication: "notice_required" }],
  }) }));
  await page.route("**/admin/pools/model-price-drafts", route => {
    changes.push(route.request().postDataJSON());
    return route.fulfill({ json: envelope({ saved: 1 }) });
  });
  await page.goto("/admin/pools?tab=models");
  await modelGroups(page).click();
  await page.getByRole("button", { name: "Тарифы моделей · OpenAI" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox").fill("10");
  await dialog.getByRole("button", { name: "Рассчитать" }).click();
  await dialog.getByRole("button", { name: "Запланировать" }).click();
  const date = dialog.locator("input[type=datetime-local]");
  await date.fill("2031-09-15T08:30");
  const seconds = await date.evaluate((input: HTMLInputElement) => Date.parse(input.value) / 1000);
  expect(changes).toEqual([]);
  await dialog.getByRole("button", { name: "Сохранить цены" }).click();
  await expect(dialog).toHaveCount(0);
  expect(changes).toEqual([expect.objectContaining({ publisher: "openai", expected_revision: revision,
    timing: { mode: "scheduled", effective_at_s: seconds, notify: true } })]);
});

test("model rules show publication state without a second connection picker", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const rates = { input: "2.000000000000", cached: "0.100000000000", output: "5.000000000000" };
  const backup = savedSource(source, "Fixture source", "https://fixture.example.com/v1");
  let verified = false, admitted = false, purchased = false, priced = false, enabled = false;
  const writes: string[] = [];
  await page.route("**/admin/connections?view=api", route => route.fulfill({ json: envelope({
    items: [{ ...backup, observed_catalog: { revision: "1", models: [model, "unrelated"] },
      verified_models: verified ? [model, "unrelated"] : [] }], next_after: null,
  }) }));
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({
    items: !verified ? [] : [
      { ...modelRule(admitted), supply_ready: purchased, purchase: purchased ? rates : null,
        draft: priced ? rates : null, enabled, effective: enabled ? rates : null,
        pool_access: { enabled, revision: enabled ? "1" : "0" } },
      { ...modelRule(false), model: "unrelated", id: "2a11309a-fd17-4214-a6bc-2886064582ee", ready: false },
    ],
  }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: true, only: !verified },
      reference: { kind: "catalog", rates: { input: "80.000000000000", cached: "4.000000000000", output: "200.000000000000" } } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ revision: rule, discounts: { groups: { openai: 9750 } }, accounts: [] }) });
  });
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    const command = route.request().postDataJSON();
    expect(command.action).toBe("admit");
    writes.push(command.action);
    admitted = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  const request = { publisher: "openai", discount_bps: 9750, include_catalog: true };
  const revision = "b".repeat(64);
  await page.route("**/admin/pools/model-price-drafts/preview", route => {
    expect(route.request().postDataJSON()).toEqual(request);
    return route.fulfill({ json: envelope({ revision, rows: [{ model, rates, catalog_base: true, replaces_draft: false,
      below_cost: false, keeps_cache_read: false, save_draft: true, publication: "ready" }] }) });
  });
  await page.route("**/admin/pools/model-price-drafts", route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(route.request().postDataJSON()).toEqual({ ...request, expected_revision: revision });
    writes.push("price");
    priced = true;
    return route.fulfill({ json: envelope({ saved: 1 }) });
  });
  await page.route("**/admin/pools/model-access", route => {
    expect(route.request().postDataJSON()).toEqual({ models: [{ model, expected_revision: "0" }], enabled: true });
    writes.push("enable");
    enabled = true;
    return route.fulfill({ json: envelope({ items: [{ model, enabled, revision: "1" }] }) });
  });
  await page.goto("/admin/pools?tab=models");
  const connect = page.getByRole("button", { name: "Подключить API", exact: true });
  const tariffs = page.getByRole("button", { name: "Тарифы моделей · OpenAI" });
  await expect(page.getByLabel(`Доступ: ${model}`, { exact: true })).not.toBeChecked();
  await expect(page.getByText(/действуют только в личном пуле/)).toHaveCount(0);
  await expect(connect).toHaveCount(0);
  await modelGroups(page).click();
  await expect(tariffs).toHaveCount(0);
  await modelGroups(page).click();
  await page.screenshot({ path: info.outputPath("unpublished-model.png"), animations: "disabled" });
  await page.getByRole("button", { name: `Настроить ${model}`, exact: true }).click();
  await expect(page.getByRole("button", { name: "Все модели" })).toBeVisible();
  await expect(connect).toHaveCount(0);
  await expect(page.getByText(/действуют только в личном пуле/)).toHaveCount(0);
  expect(writes).toEqual([]);
  const picker = await openPicker(page);
  const add = picker.getByRole("button", { name: "Добавить в пул", exact: true });
  await expect(add).toBeDisabled();
  verified = true;
  await openPicker(page);
  await picker.getByRole("checkbox", { name: "Fixture source fixture-model" }).check();
  await add.click();
  await expect(picker).toBeHidden();
  await page.goto("/admin/pools?tab=models");
  const dialog = page.getByRole("dialog");
  await expect(page.getByLabel(`Доступ: ${model}`, { exact: true })).not.toBeChecked();
  await expect(page.locator("tr[data-model-id] .owner-catalog-meta")).toHaveCount(0);
  await page.getByRole("button", { name: `Настроить ${model}`, exact: true }).click();
  await expect(page.getByText("Не опубликована", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Источники API" })).toHaveAttribute("href", "/admin/connections?tab=api");
  // A separate editor saves supplier costs. The customer quote cannot invent them.
  purchased = true;
  await page.reload();
  await page.getByRole("button", { name: `Настроить ${model}`, exact: true }).click();
  await expect(page.getByText("Не опубликована", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Все модели", exact: true }).click();
  await modelGroups(page).click();
  const personal = page.getByRole("button", { name: "Скидка группы · OpenAI" });
  await expect(personal).toContainText("Скидка");
  await expect(personal).toContainText("97,5%");
  await tariffs.click();
  await expect(dialog.getByRole("textbox")).toHaveValue("97.5");
  await dialog.getByRole("button", { name: "Рассчитать", exact: true }).click();
  const save = dialog.getByRole("button", { name: "Сохранить цены" });
  await expect(save).toBeEnabled();
  await expect(dialog.getByText("Справочная цена", { exact: true })).toBeVisible();
  expect(writes).toEqual(["admit"]);
  await save.click();
  await expect(dialog).toHaveCount(0);
  await modelGroups(page).click();
  const row = page.locator(`tr[data-model-id="${model}"]`);
  await expect(row.locator("[data-component] bdi")).toHaveText(["$2", "$5", "$0,1"]);
  const access = row.getByRole("switch", { name: `Доступ: ${model}` });
  await expect(access).not.toBeChecked();
  await access.click();
  await expect(access).toBeChecked();
  await expect(row).not.toContainText("Клиентский API");
  expect(writes).toEqual(["admit", "price", "enable"]);
  await page.screenshot({ path: info.outputPath("api-tariff.png"), animations: "disabled" });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1)).toBe(true);
  await row.getByRole("button", { name: `Настроить ${model}` }).click();
  await expect(page.getByText("Клиентский API доступен")).toBeVisible();
});

test("private group discount previews only its group and saves a scoped change", async ({ page }, info) => {
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  await mountHostedPool(page);
  const model = "gpt-local";
  const band = { minimum: {}, maximum: {}, inherited: { input: 8_000_000, cacheRead: 400_000 } };
  let revision = source;
  let discount = 3000;
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: revision, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: true, only: true } },
      { model: "second", publisher: "anthropic", local: { model: "second", members: 1, enabled: false, only: true } }],
  }) }));
  let writes = 0;
  let reads = 0;
  await page.route(`${localAccountsPath}/sale-pricing`, route => {
    if (route.request().method() === "GET") reads++;
    else {
      writes++;
      expect(route.request().method()).toBe("PUT");
      expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
      if (revision === rule) {
        expect(route.request().postDataJSON()).toEqual({ expected_revision: rule, scope: { group: "openai" }, discount_bps: null, operation_id: expect.any(String) });
        return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
      }
      expect(route.request().postDataJSON()).toEqual({ expected_revision: source, scope: { group: "openai" }, discount_bps: 1250, operation_id: expect.any(String) });
      revision = rule;
      discount = 1250;
    }
    return route.fulfill({ json: envelope({ revision, discounts: { groups: { openai: discount, anthropic: 1000 } },
      accounts: [], bands: { [model]: band, second: band } }) });
  });
  const estimates: unknown[] = [];
  await page.route(`${localAccountsPath}/sale-pricing/estimate`, route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    estimates.push(route.request().postDataJSON());
    return route.fulfill({ json: envelope(estimates.length === 1
      ? { count: 14, previous: "14000000", proposed: "10000000" }
      : { count: 0, previous: "0", proposed: "0" }) });
  });
  await page.goto("/admin/pools?tab=models");
  const trigger = page.getByRole("button", { name: "Скидка группы · OpenAI" });
  const firstPrice = page.locator(`tr[data-model-id="${model}"] [data-component="input"] bdi`);
  const otherPrice = page.locator('tr[data-model-id="second"] [data-component="input"] bdi');
  await modelGroups(page).click();
  await expect(trigger).toHaveText(/30%/);
  await expect(firstPrice).toHaveText("$5,6");
  await expect(otherPrice).toHaveText("$7,2");
  await expect(page.locator(".owner-catalog-toolbar")).not.toContainText("Скидка");
  await expect(page.getByText("Скидка пула")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Скидка группы · Anthropic" })).toHaveText(/10%/);
  expect(reads).toBe(1);
  await page.screenshot({ path: info.outputPath("group-list.png"), animations: "disabled" });
  await trigger.click();
  const form = page.getByRole("dialog", { name: "Скидка группы · OpenAI" });
  const input = form.getByRole("textbox", { name: /Скидка от официальной цены/ });
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("30");
  await input.fill("50");
  await expect(firstPrice).toHaveText("$4");
  await expect(otherPrice).toHaveText("$7,2");
  await expect(form.getByRole("status")).toHaveText("Оценка по запросам (14): $14,00 → $10,00");
  const toolbar = page.locator(".owner-catalog-toolbar");
  expect(await toolbar.evaluate(el => [el, ...el.querySelectorAll(".owner-catalog-tools")]
    .every(node => node.scrollWidth <= node.clientWidth + 1 && node.getBoundingClientRect().right <= innerWidth))).toBe(true);
  expect(await form.evaluate(el => {
    const panel = el.getBoundingClientRect();
    const anchor = el.previousElementSibling!.getBoundingClientRect();
    return el.matches(":popover-open") && panel.left >= 11 && panel.right <= innerWidth - 11
      && panel.bottom < innerHeight && el.scrollWidth <= el.clientWidth + 1
      && Math.min(Math.abs(anchor.bottom - panel.top), Math.abs(anchor.top - panel.bottom)) <= 8
      && Math.abs(el.querySelector("input")!.getBoundingClientRect().top - el.querySelector("button")!.getBoundingClientRect().top) <= 1;
  })).toBe(true);
  expect((await toolbar.getByRole("searchbox").boundingBox())!.width).toBeGreaterThan(105);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1)).toBe(true);
  await page.screenshot({ path: info.outputPath("group-discount.png"), animations: "disabled" });
  const comparison = page.waitForResponse(response => response.url().endsWith("/sale-pricing/estimate"));
  await input.fill("");
  await comparison;
  await expect(firstPrice).toHaveText("$8");
  await expect(form.getByRole("status")).toHaveCount(0);
  await input.fill("30");
  await expect(firstPrice).toHaveText("$5,6");
  await expect(form.getByRole("status")).toHaveCount(0);
  const save = form.getByRole("button", { name: "Сохранить" });
  await expect(save).toBeDisabled();
  expect(estimates).toEqual([5000, null].map(discount_bps => ({ expected_revision: source, scope: { group: "openai" }, discount_bps })));
  expect(writes).toBe(0);
  await input.fill("12,5");
  await input.press("Enter");
  await expect(form).toHaveCount(0);
  await expect(trigger).toContainText("12,5%");
  await expect(firstPrice).toHaveText("$7");
  await expect(trigger).toBeFocused();
  await expect(page.getByRole("button", { name: "Скидка группы · Anthropic" })).toHaveText(/10%/);
  expect(writes).toBe(1);
  await trigger.click();
  await input.fill("");
  await save.click();
  await expect(form.getByRole("alert")).toContainText("Цены изменились");
  await expect(firstPrice).toHaveText("$7");
  await expect(save).toBeDisabled();
  await form.getByRole("button", { name: "Проверить состояние" }).click();
  await expect(trigger).toContainText("12,5%");
  await expect(form).toHaveCount(0);
  expect(writes).toBe(2);
  expect(errors).toEqual([]);
});

test("group discount previews exact sale prices with no history and dismisses without saving", async ({ page }, info) => {
  const embedded = info.project.name.startsWith("desktop");
  if (embedded) {
    await page.setViewportSize({ width: 950, height: 650 });
    await page.addInitScript(theme => Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, theme, locale: "ru", sidebarCollapsed: false },
    }), info.project.name.endsWith("dark") ? "dark" : "light");
  }
  await mountHostedPool(page);
  const { models, bases, bands } = accountPriceGroup(true);
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: models.map((model, i) => ({
      model, publisher: "openai", local: { model, members: i === 1 ? 2 : 1, enabled: i < 4, only: true },
      reference: { kind: "official", rates: { input: String(bases[i]![0]), output: String(bases[i]![1]),
        cached: String(bases[i]![2]), cacheWrite: String(bases[i]![3]) } },
    })),
  }) }));
  const writes: string[] = [];
  await page.route(`${localAccountsPath}/sale-pricing`, route => {
    if (route.request().method() !== "GET") writes.push(route.request().method());
    return route.fulfill({ json: envelope({ revision: source, discounts: {
      groups: { openai: 9700 }, models: { "gpt-6-astra": 0 },
    }, accounts: [], bands }) });
  });
  await page.route(`${localAccountsPath}/sale-pricing/estimate`, route =>
    route.fulfill({ json: envelope({ count: 0, previous: "0", proposed: "0" }) }));
  await page.goto("/admin/pools?tab=models");
  if (embedded) await expect(page.locator('[data-desktop-pane="true"]')).toBeVisible();
  await modelGroups(page).click();
  const group = page.locator(".owner-catalog-group");
  const trigger = group.getByRole("button", { name: "Скидка группы · OpenAI" });
  await expect(trigger).toBeEnabled();
  const prices = (index: number) => page.locator("tr[data-model-id]").nth(index).locator(".owner-catalog-sale bdi");
  const saved = ["$0,24", "$1,2", "$0,012", "$0,3"];
  await expect(prices(0)).toHaveText(saved);
  await expect(prices(1)).toHaveText(saved);
  await expect(prices(2)).toHaveText(["$10", "$50", "$1", "$12,5"]);
  await prices(0).first().hover();
  await expect(page.getByRole("tooltip")).toHaveText("Официальная цена: $8");
  await page.mouse.move(1, 1);
  await expect(page.getByRole("tooltip")).toHaveCount(0);
  // Four private grants and no customer publications: all five switches stay off.
  await expect(group.getByRole("checkbox")).not.toBeChecked();
  await expect(group.getByRole("checkbox")).toHaveJSProperty("indeterminate", false);
  await expect(page.getByRole("switch", { name: /^Доступ: /, checked: false })).toHaveCount(models.length);
  await expect(trigger).not.toHaveAttribute("data-relay-tooltip");
  await page.evaluate(() => document.fonts.ready);
  expect(await trigger.evaluate(el => {
    const count = el.parentElement!.querySelector("small")!.getBoundingClientRect();
    const button = el.getBoundingClientRect();
    return button.left >= count.right && button.left - count.right <= 20 && button.top <= count.top && count.bottom <= button.bottom;
  })).toBe(true);
  await page.screenshot({ path: info.outputPath("discount-row.png"), animations: "disabled" });
  const first = page.locator("tr[data-model-id]").first();
  const before = await first.boundingBox();
  await trigger.press("Enter");
  const field = page.getByRole("dialog").getByRole("textbox");
  await expect(field).toBeFocused();
  await expect(field).toHaveAttribute("placeholder", "0");
  await expect(page.getByRole("button", { name: "Сохранить", exact: true })).toBeDisabled();
  expect(await first.boundingBox()).toEqual(before);
  const comparison = page.waitForResponse(response => response.url().endsWith("/sale-pricing/estimate"));
  await field.fill("98");
  await expect(prices(0)).toHaveText(["$0,16", "$0,8", "$0,008", "$0,2"]);
  await expect(prices(1)).toHaveText(["$0,16", "$0,8", "$0,008", "$0,2"]);
  await expect(prices(2)).toHaveText(["$10", "$50", "$1", "$12,5"]);
  await comparison;
  await expect(page.getByRole("dialog").getByRole("status")).toHaveCount(0);
  expect(await first.evaluate(row =>
    document.querySelector(".local-discount-panel:popover-open")!.getBoundingClientRect().bottom < row.getBoundingClientRect().top)).toBe(true);
  await page.screenshot({ path: info.outputPath("discount-open.png"), animations: "disabled" });
  await field.fill("101");
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(prices(0)).toHaveText(saved);
  await field.fill("100");
  await expect(prices(0)).toHaveText(["$0", "$0", "$0", "$0"]);
  await field.press("Escape");
  await expect(prices(0)).toHaveText(saved);
  await expect(trigger).toBeFocused();
  await trigger.click();
  await expect(field).toHaveValue("97");
  await field.press("Shift+Tab");
  await expect(trigger).toBeFocused();
  await expect(field).toHaveCount(0);
  await trigger.click();
  await expect(field).toBeFocused();
  await field.fill("98");
  await expect(prices(0).first()).toHaveText("$0,16");
  const outside = group.locator(".owner-model-group-toggle");
  await outside.click();
  await expect(field).toHaveCount(0);
  await expect(outside).toBeFocused();
  await expect(first).toBeHidden();
  await outside.click();
  await expect(prices(0)).toHaveText(saved);
  await page.getByRole("combobox", { name: "Единица цены" }).click();
  await page.getByRole("option").last().click();
  await expect(prices(0)).toHaveText(["$0,00024", "$0,0012", "$0,000012", "$0,0003"]);
  await expect(prices(0).first().locator("..")).toHaveAttribute("data-relay-tooltip", "Официальная цена: $0,008");
  expect(await page.locator(".owner-catalog-table").evaluate(table =>
    [table, ...table.querySelectorAll("td, .owner-catalog-sale")].every(el => el.scrollWidth <= el.clientWidth + 1))).toBe(true);
  await modelGroups(page).click();
  await expect(prices(0)).toHaveText(saved);
  await first.getByRole("button", { name: `Настроить ${models[0]}` }).click();
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(saved);
  expect(writes).toEqual([]);
});

test("model account switches allow bulk changes, isolate conflicts and never change prices or global access", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const ids = [source, rule, "e317c118-6478-4782-b70a-0754a52817c5", "b5d789ca-f68a-467a-8489-41194f85a2c8"];
  const rows = ids.map((id, index) => ({
    id, label: `${index < 2 ? "Team" : "Studio"} ${index}`, supply_configured: index !== 0, subscription: "plus",
    available: false, allowed: true, supply_block: "disabled", discount_bps: 9250,
    rates: { input: 200000, output: 1000000, cacheRead: 10000 },
    settings: { revision: id, rules_revision: source, draining: index === 0, purchase_cost_micro_usd: index === 0 ? 20000000 : null },
  }));
  const writes: string[] = [];
  const saving = hold();
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 4, enabled: false, only: true } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: source, discounts: {}, accounts: route.request().url().includes("?model=") ? rows : [],
  }) }));
  for (const row of rows) await page.route(`${localAccountsPath}/${row.id}/settings`, async route => {
    const request = route.request();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.postDataJSON()).toEqual({ ...row.settings, operation_id: expect.any(String), action: "member_rules", changes: [{ model, allowed: !row.allowed }] });
    writes.push(row.label);
    if (writes.length === 1) await saving.wait;
    row.settings.rules_revision = rule;
    if (writes.length === 2) return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
    row.allowed = !row.allowed;
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const accounts = page.getByRole("region", { name: "Источники", exact: true });
  const search = accounts.getByRole("searchbox");
  await search.fill("Team");
  const cards = accounts.locator(".price-quote-card");
  await expect(cards).toHaveCount(2);
  await expect(cards.first().getByRole("switch")).toBeChecked();
  await accounts.getByRole("checkbox", { name: "Выбрать показанные аккаунты" }).check();
  const disable = accounts.getByRole("button", { name: "Отключить", exact: true });
  await accounts.screenshot({ path: info.outputPath("account-bulk.png"), animations: "disabled" });
  await disable.click();
  try {
    await expect(disable).toBeDisabled();
    await expect(cards.first().getByRole("switch")).toBeDisabled();
    await expect(page.getByRole("dialog")).toHaveCount(0);
  } finally { saving.release(); }
  await expect(cards.first().getByRole("switch")).not.toBeChecked();
  await expect(cards.last().getByRole("alert")).toContainText("Правило изменилось");
  await expect(cards.first().getByRole("checkbox")).not.toBeChecked();
  await expect(cards.last().getByRole("checkbox")).toBeChecked();
  await disable.click();
  await expect(cards.last().getByRole("switch")).not.toBeChecked();
  await search.clear();
  await expect(cards).toHaveCount(4);
  await accounts.getByRole("checkbox", { name: "Выбрать: Team 0" }).check();
  await accounts.getByRole("checkbox", { name: "Выбрать: Team 1" }).check();
  await accounts.getByRole("button", { name: "Включить", exact: true }).click();
  const toggle = (name: string) => cards.filter({ hasText: name }).getByRole("switch");
  await expect(toggle("Team 0")).toBeChecked();
  await expect(toggle("Team 1")).toBeChecked();
  await toggle("Studio 2").press("Space");
  await expect(toggle("Studio 2")).not.toBeChecked();
  await expect(toggle("Studio 2")).toBeFocused();
  await expect(toggle("Studio 3")).toBeChecked();
  expect(writes).toEqual(["Team 0", "Team 1", "Team 1", "Team 0", "Team 1", "Studio 2"]);
  expect(await accounts.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
});

test("local model price cards edit just one account and keep unrelated rules on conflict", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "gpt-6-astra";
  const member = "e317c118-6478-4782-b70a-0754a52817c5";
  const discounts = { groups: { openai: 2000 } };
  const reference = { input: 10000000, output: 50000000, cacheRead: 1000000, cacheWrite: 12500000 };
  const pendingQuotes = hold();
  const other = { discountBps: 700 };
  const writes: unknown[] = [];
  let saved = false;
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 2, enabled: true, only: true },
      reference: { kind: "catalog", rates: { input: "10.000000000000", output: "50.000000000000",
        cached: "1.000000000000", cacheWrite: "12.500000000000" } } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing`, route =>
    route.fulfill({ json: envelope({ revision: source, discounts, accounts: [], bands: { [model]: {
      catalog: reference, inherited: saved ? {} : reference,
      minimum: saved ? { input: 0, output: 43750000, cacheRead: 875000, cacheWrite: 10937500 } : reference,
      maximum: reference,
    } } }) }));
  await page.route(`${localAccountsPath}/sale-pricing/estimate`, route =>
    route.fulfill({ json: envelope({ count: 0, previous: "0", proposed: "0" }) }));
  await page.route(`${localAccountsPath}/sale-pricing?model=${model}`, async route => {
    await pendingQuotes.wait;
    return route.fulfill({ json: envelope({
      revision: source, discounts, accounts: [
        { id: member, label: "Studio Plus", subscription: "plus", supply_configured: false, supply_block: "paused", available: false, discount_bps: saved ? 1250 : 2000,
          allowed: false, settings: { revision: rule, rules_revision: source, draining: true, purchase_cost_micro_usd: 20000000 },
          ...(!saved && { inherited: reference }),
          rates: saved ? { input: 0, output: 43750000, cacheRead: 875000, cacheWrite: 10937500 }
            : { input: 8000000, output: 40000000, cacheRead: 800000, cacheWrite: 10000000 } },
        { id: rule, label: "Studio Pro", subscription: "pro", supply_configured: false, available: true, discount_bps: 0, rates: reference,
          supply_block: "private_only",
          allowed: true, settings: { revision: member, rules_revision: rule, draining: false, purchase_cost_micro_usd: null } },
      ],
    }) });
  });
  await page.route(`${localAccountsPath}/${member}/member`, route => route.fulfill({ json: envelope({
    revision: rule, rules_revision: writes.length ? member : source, draining: true, purchase_cost_micro_usd: 20000000,
    sale_pricing: { models: { second: other } }, pool_discounts: discounts,
    items: [{ model, publisher: null, allowed: false, reference: writes.length ? {
      ...reference, priority: { input: 16000000, output: 60000000 }, above128k: { standard: { input: 20000000 } },
    } : reference }, { model: "second", publisher: "openai", allowed: true }],
  }) }));
  await page.route(`${localAccountsPath}/${member}/settings`, route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    writes.push(route.request().postDataJSON());
    if (writes.length === 1) return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
    saved = true;
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/pools?tab=models");
  const listPrices = page.locator(`tr[data-model-id="${model}"] .owner-catalog-sale bdi`);
  await expect(listPrices).toHaveText(["$8", "$40", "$0,8", "$10"]);
  await page.getByRole("button", { name: `Настроить ${model}`, exact: true }).click();
  const action = page.getByRole("button", { name: "Настроить цены: Studio Plus" });
  const cards = page.locator(".price-quote-card");
  const detail = page.getByRole("region", { name: model, exact: true });
  const accounts = detail.getByRole("region", { name: "Источники", exact: true });
  const heading = accounts.getByRole("heading", { name: "Источники 2", exact: true });
  let before: number;
  try {
    await expect(heading).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    before = await heading.evaluate(el => el.getBoundingClientRect().top);
  } finally { pendingQuotes.release(); }
  await expect(cards).toHaveCount(2);
  await expect(action).toBeEnabled();
  expect(await heading.evaluate(el => el.getBoundingClientRect().top)).toBeCloseTo(before, 0);
  await expect(detail.getByRole("heading", { name: model, exact: true })).toBeFocused();
  await expect(detail.locator(".owner-current-rates td")).toHaveText(["$8", "$40", "$0,8", "$10"]);
  await expect(detail.locator(".owner-current-rates td bdi").first()).toHaveAttribute("data-relay-tooltip", "Справочная цена: $10");
  await detail.getByRole("button", { name: `Скидка модели · ${model}` }).click();
  const modelDiscount = page.getByRole("dialog").getByRole("textbox");
  await modelDiscount.fill("50");
  await expect(detail.locator(".owner-current-rates td")).toHaveText(["$5", "$25", "$0,5", "$6,25"]);
  const plusPrices = cards.filter({ hasText: "Studio Plus" }).locator("dd bdi");
  await expect(plusPrices).toHaveText(["$5", "$25", "$0,5", "$6,25"]);
  await expect(cards.filter({ hasText: "Studio Pro" }).locator("dd bdi")).toHaveText(["$10", "$50", "$1", "$12,5"]);
  const pro = cards.filter({ hasText: "Studio Pro" });
  await expect(pro.getByRole("img", { name: "Клиентский API недоступен" })).toHaveAttribute("data-status", "idle");
  await expect(pro).not.toContainText(/SIWC|Codex|Excel/);
  await expect(pro.locator(":scope > small, :scope > footer")).toHaveCount(0);
  await modelDiscount.press("Escape");
  await expect(plusPrices).toHaveText(["$8", "$40", "$0,8", "$10"]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
  expect(await detail.evaluate(root => {
    const box = (selector: string) => root.querySelector(selector)!.getBoundingClientRect();
    const header = box(".owner-catalog-detail-header");
    const rates = box(".owner-current-rates");
    const rows = Array.from(root.querySelectorAll(".owner-current-rates tbody tr"), tr => tr.getBoundingClientRect());
    return header.bottom <= rates.top && rates.bottom <= box(".price-quotes-bar").top
      && box("h2").height <= 32
      && Math.abs(box(".owner-catalog-back").top - box(".local-discount-action").top) < 1
      && rows[0]!.top === rows[1]!.top && rows[2]!.top === rows[3]!.top
      && (rates.width > 480 ? rows[0]!.top === rows[2]!.top : rows[0]!.bottom < rows[2]!.top)
      && [root, ...root.querySelectorAll("header, table, th, td, .price-quotes-bar")].every(el =>
        el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth + 1);
  })).toBe(true);
  await page.screenshot({ path: info.outputPath("account-price-cards.png"), animations: "disabled" });
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", {
    configurable: true, value: { writeText: async (text: string) => sessionStorage.setItem("copied-id", text) },
  }));
  await detail.getByRole("button", { name: `Скопировать ID модели ${model}` }).click();
  expect(await page.evaluate(() => sessionStorage.getItem("copied-id"))).toBe(model);
  const sort = accounts.getByRole("combobox", { name: "Сортировать по компоненту цены" });
  await sort.press("Enter");
  await sort.press("ArrowDown");
  await sort.press("Enter");
  await expect(sort).toBeFocused();
  await expect(sort).toHaveText("Выход");
  await sort.press("End");
  await sort.press("Enter");
  await expect(sort).toHaveText("Запись кэша");
  expect(await accounts.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.getByRole("button", { name: `Скидка модели · ${model}` }).click();
  await expect(page.getByRole("dialog").getByRole("textbox")).toHaveAttribute("placeholder", "20");
  await page.keyboard.press("Escape");
  const access = cards.filter({ hasText: "Studio Plus" }).getByRole("switch");
  await expect(access).not.toBeChecked();
  const quick = cards.filter({ hasText: "Studio Plus" });
  const quickDiscount = quick.getByRole("button", { name: "Изменить скидку: Studio Plus" });
  await quickDiscount.click();
  const percent = quick.getByRole("textbox", { name: "Изменить скидку: Studio Plus" });
  await expect(percent).toHaveAttribute("placeholder", "20");
  await expect(percent).toHaveValue("");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await percent.fill("101");
  await expect(quick.getByRole("button", { name: "Сохранить" })).toBeDisabled();
  await percent.press("Escape");
  await expect(quickDiscount).toBeFocused();
  expect(writes).toHaveLength(0);
  await action.click();
  const dialog = page.getByRole("dialog", { name: "Цены аккаунта" });
  const input = dialog.getByRole("textbox", { name: `Вход · ${model}`, exact: true });
  const discount = dialog.getByLabel(`Скидка от официальной цены · ${model}`);
  await expect(dialog.getByText("second")).toHaveCount(0);
  await expect(input).toHaveAttribute("placeholder", "8");
  await expect(discount).toHaveAttribute("placeholder", "20");
  await expect(dialog.getByRole("switch")).toHaveCount(0);
  await expect(dialog.locator(".account-pricing-cells input")).toHaveCount(4);
  await expect(dialog.locator("select, summary, input[type=range], input[type=number]")).toHaveCount(0);
  await dialog.screenshot({ path: info.outputPath("account-price-base.png"), animations: "disabled" });
  await input.fill("0");
  await dialog.getByRole("button", { name: "Сбросить цены модели" }).click();
  await expect(input).toHaveValue("");
  await expect(dialog.getByRole("button", { name: "Сохранить" })).toBeDisabled();
  for (const attempt of [0, 1]) {
    await discount.fill("12,5");
    await expect(input).toHaveAttribute("placeholder", "8,75");
    await input.fill("0");
    if (attempt) {
      const bands = dialog.getByRole("group", { name: "Диапазон контекста" });
      const tier = dialog.getByRole("combobox", { name: "Тариф" });
      await expect(bands.getByRole("button")).toHaveCount(2);
      await bands.getByRole("button", { name: /> 128\s000/ }).click();
      await expect(input).toHaveValue("");
      await expect(input).toHaveAttribute("placeholder", "17,5");
      await expect(dialog.getByRole("textbox", { name: `Выход · ${model}` })).toHaveAttribute("placeholder", "43,75");
      await expect(dialog.locator("summary, input[type=range], input[type=number]")).toHaveCount(0);
      await dialog.screenshot({ path: info.outputPath("account-price-long.png"), animations: "disabled" });
      await tier.click();
      await dialog.getByRole("option", { name: "Priority" }).click();
      await expect(bands).toHaveCount(0);
      await expect(input).toHaveAttribute("placeholder", "14");
      await tier.click();
      await dialog.getByRole("option", { name: "Базовый" }).click();
      await expect(bands.getByRole("button").first()).toHaveAttribute("aria-pressed", "true");
      await expect(input).toHaveValue("0");
    }
    expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    if (!attempt) await page.screenshot({ path: info.outputPath("account-price-editor.png"), animations: "disabled" });
    await dialog.getByRole("button", { name: "Сохранить" }).click();
    if (!attempt) {
      await expect(dialog.getByRole("alert")).toHaveText(/Цены изменились/);
      await dialog.getByRole("button", { name: "Повторить" }).click();
    }
  }
  await expect(dialog).toHaveCount(0);
  await expect(action).toBeFocused();
  await expect(cards.filter({ hasText: "Studio Plus" })).toContainText("12,5%");
  await expect(pro.locator(":scope > small, :scope > footer")).toHaveCount(0);
  await expect(pro.getByRole("button", { name: "Изменить скидку: Studio Pro" })).toBeEnabled();
  await expect(access).not.toBeChecked();
  expect(writes).toEqual([source, member].map(rules_revision => ({
    action: "member_rules", operation_id: expect.any(String), revision: rule, rules_revision, changes: [],
    draining: true, purchase_cost_micro_usd: 20000000,
    sale_pricing: { models: { second: other, [model]: { discountBps: 1250, tiers: { standard: { 0: { input: 0 } } } } } },
  })));
  const tiers = { standard: { 0: { input: 0 }, 128000: { output: 12000000 } }, priority: { 0: { input: 10000000 } } };
  await page.route(`${localAccountsPath}/${member}/member`, route => route.fulfill({ json: envelope({
    revision: rule, rules_revision: member, draining: true, purchase_cost_micro_usd: 20000000,
    sale_pricing: { models: { second: other, [model]: { discountBps: 1250, tiers } } }, pool_discounts: discounts,
    items: [{ model, publisher: "openai", allowed: false, reference }],
  }) }));
  await quickDiscount.click();
  await expect(percent).toHaveValue("12.5");
  await percent.fill("17,25");
  await detail.screenshot({ path: info.outputPath("account-inline.png"), animations: "disabled" });
  await percent.press("Enter");
  await expect(quickDiscount).toBeEnabled();
  expect(writes[2]).toEqual({ action: "member_rules", operation_id: expect.any(String), revision: rule, rules_revision: member, changes: [],
    draining: true, purchase_cost_micro_usd: 20000000,
    sale_pricing: { models: { second: other, [model]: { discountBps: 1725, tiers } } } });
  await page.route(`${localAccountsPath}/${member}/settings`, route => route.fulfill({
    status: 409, json: { error: { code: "local_account_changed" } },
  }), { times: 1 });
  await quickDiscount.click();
  await percent.clear();
  await quick.getByRole("button", { name: "Сохранить" }).click();
  await expect(quick.getByRole("alert")).toContainText("Цены изменились");
  await quick.getByRole("button", { name: "Повторить" }).click();
  await expect(percent).toHaveValue("12.5");
  await percent.clear();
  await percent.press("Enter");
  await expect(quickDiscount).toBeFocused();
  expect(writes[3]).toMatchObject({ sale_pricing: { models: { second: other, [model]: { tiers } } } });
  expect(writes[3]).not.toHaveProperty(["sale_pricing", "models", model, "discountBps"]);
  await detail.getByRole("button", { name: "Все модели", exact: true }).click();
  await expect(listPrices).toHaveText(["$8", "$40", "$0,8", "$10"]);
});

test("model detail keeps a long ID, cache tiers and manual copy inside the workspace", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-vendor-model-with-a-long-revision-2026-12-13";
  const discounts = { models: { [model]: 1250 } };
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: [{ model, publisher: "anthropic", local: { model, members: 1, enabled: true, only: true },
      reference: { kind: "cached_catalog", rates: { input: "1.25", output: "6.25", cached: "0",
        cacheWrite5m: "1.5625", cacheWrite1h: "2.50" } } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing*`, route =>
    route.fulfill({ json: envelope({ revision: source, discounts, accounts: [] }) }));
  await page.goto("/admin/pools?tab=models");
  const open = page.getByRole("button", { name: `Настроить ${model}`, exact: true });
  await open.click();
  const detail = page.getByRole("region", { name: model, exact: true });
  await expect(detail.getByRole("button", { name: `Скидка модели · ${model}` })).toContainText("12,5%");
  await expect(detail.getByRole("columnheader", { name: "Справочная цена из кэша" })).toBeVisible();
  await expect(detail.locator(".owner-current-rates td")).toHaveText(["$1,25", "$6,25", "$0", "$1,5625", "$2,5"]);
  await expect(detail.getByText("Нет доступных источников", { exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  const heading = detail.getByRole("heading", { name: model, exact: true });
  expect(await heading.evaluate(el => el.clientHeight <= 2 * parseFloat(getComputedStyle(el).lineHeight))).toBe(true);
  expect(await detail.locator(".owner-current-rates td bdi").evaluateAll(prices =>
    prices.every(price => price.getClientRects().length === 1))).toBe(true);
  const fits = () => detail.evaluate(root =>
    [root, ...root.querySelectorAll("header, h2, table, th, td, .copy-control")].every(el =>
      el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth + 1));
  expect(await fits()).toBe(true);
  await page.screenshot({ path: info.outputPath("model-cache-tiers.png"), animations: "disabled" });
  if (await heading.evaluate(el => el.scrollHeight > el.clientHeight + 1)) {
    await heading.click();
    await expect(page.getByRole("tooltip")).toHaveText(model);
  }
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined }));
  await detail.getByRole("button", { name: `Скопировать ID модели ${model}` }).click();
  await expect(detail.getByRole("textbox", { name: `Скопировать ID модели ${model}` })).toHaveValue(model);
  expect(await fits()).toBe(true);
  await detail.getByRole("button", { name: "Все модели" }).click();
  await expect(open).toBeFocused();
});

for (const inPool of [false, true]) test(`member prices inherit one discount and keep manual rates scoped to a tier and context (${inPool ? "pool" : "connections"})`, async ({ page }, info) => {
  await mountHostedPool(page);
  const account = { ...savedAccount(true), label: "Studio Plus", in_pool: inPool };
  const model = "model-pro";
  const items = [
    { model, publisher: "openai", allowed: true, reference: {
      input: 4000000, output: 8000000, cacheRead: 200000, priority: { input: 6000000, output: 12000000 },
      above128k: { priority: { input: 10000000 } },
    } },
    { model: "model-fast", publisher: "openai", allowed: true, reference: {
      input: 1000000, output: 2000000, cacheRead: 500000, cacheWrite5m: 1250000, cacheWrite1h: 2000000,
    } },
  ];
  const writes: unknown[] = [];
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ member_rules: true, items: [account] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: source, has_custom_order: false,
    items: inPool ? items.map(({ model, publisher }) => ({ model, publisher, local: { model, members: 1, enabled: true, only: true } })) : [],
  }) }));
  await page.route(`${localAccountsPath}/${account.id}/member`, route => route.fulfill({ json: envelope({
    revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: 20000000,
    sale_pricing: {}, pool_discounts: { groups: { openai: 1000 }, models: { [model]: 2500 } }, items,
  }) }));
  await page.route(`${localAccountsPath}/${account.id}/settings`, route => {
    writes.push(route.request().postDataJSON());
    return route.fulfill({ status: 204 });
  });
  await page.goto(inPool ? "/admin/pools" : "/admin/connections?tab=accounts");
  await page.getByRole("button", { name: `Редактировать ${account.label}` }).click();
  const editor = page.getByRole("dialog", { name: "Настройки участника" });
  await editor.getByRole("tab", { name: "Цены", exact: true }).click();
  const input = editor.locator(".account-pricing-value").first();
  await expect(input).toHaveText("3");
  await expect(input).toHaveAttribute("data-relay-tooltip", /Скидка модели: 25% → 3/);
  await editor.getByLabel("Скидка аккаунта", { exact: true }).fill("50");
  await expect(input).toHaveText("2");
  await editor.getByLabel(`Скидка от официальной цены · ${model}`).fill("0");
  await expect(input).toHaveText("4");
  await editor.getByRole("button", { name: `${model} · Подробно` }).click();
  const tier = editor.getByRole("combobox", { name: "Тариф" });
  const bands = editor.getByRole("group", { name: "Диапазон контекста" });
  await expect(bands).toHaveCount(0);
  await tier.click();
  await expect(editor.getByRole("option")).toHaveText(["Базовый", "Priority"]);
  await editor.getByRole("option", { name: "Priority" }).click();
  await bands.getByRole("button").last().click();
  const manual = editor.getByRole("textbox", { name: `Вход · ${model}`, exact: true });
  await expect(manual).toHaveAttribute("placeholder", "10");
  await expect(editor.getByRole("textbox", { name: `Чтение кэша · ${model}` })).toHaveCount(0);
  await manual.fill("7,25");
  await expect(input).toHaveText("4");
  expect(await editor.evaluate(el => [el, ...el.querySelectorAll(".account-pricing-list, .account-pricing-row, .account-pricing-detail")]
    .every(node => node.scrollWidth <= node.clientWidth + 1))).toBe(true);
  await page.mouse.move(0, 0);
  await editor.screenshot({ path: info.outputPath("account-pricing.png"), animations: "disabled" });
  await expect(editor.locator(".account-pricing .price-threshold")).toHaveCount(0);
  await expect(editor.getByRole("button", { name: "Добавить диапазон" })).toHaveCount(0);
  await bands.getByRole("button").first().click();
  await expect(manual).toHaveValue("");
  await bands.getByRole("button").last().click();
  await expect(manual).toHaveValue("7,25");
  await editor.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect(editor).toBeHidden();
  expect(writes).toEqual([{ action: "member_rules", operation_id: expect.any(String), revision: rule, rules_revision: source, changes: [],
    draining: false, purchase_cost_micro_usd: 20000000,
    sale_pricing: { discountBps: 5000, models: { [model]: { discountBps: 0, tiers: { priority: { 128000: { input: 7250000 } } } } } } }]);
});

test("local models keep company and row order in the pool and member editor after reload", async ({ page }, info) => {
  const account = { ...savedAccount(true), label: "Account fixture", in_pool: true };
  const large = "gpt-local-large";
  const small = "gpt-local-small";
  const gpt = [large, small, "gpt-local-medium", "gpt-local-fast", "gpt-local-lite"];
  const claude = ["claude-local", "claude-backup"];
  const memberId = (model: string) => model === claude[0] ? model.toUpperCase() : model;
  const initial = [
    ...gpt.map(model => ({ model, publisher: "openai", members: model === large ? 2 : 1, enabled: true })),
    ...claude.map(model => ({ model, publisher: "anthropic", members: 1, enabled: true })),
  ];
  const excluded = new Set([small]);
  let catalog = initial;
  let custom = false;
  let revision = "1".repeat(64);
  let rulesRevision = source;
  const writes: string[][] = [];
  const policyWrites: { model: string; allowed: boolean }[][] = [];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ member_rules: true, items: [account] }) }));
  await page.route(modelOrderPath, route => {
    if (route.request().method() === "PUT") {
      expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
      const command = route.request().postDataJSON();
      expect(command.expected_revision).toBe(revision);
      writes.push(command.model_display_order);
      custom = command.model_display_order.length > 0;
      catalog = custom ? command.model_display_order.map((id: string) => initial.find(item => item.model === id)!) : initial;
      revision = revision === "1".repeat(64) ? "2".repeat(64) : "1".repeat(64);
    }
    return route.fulfill({ json: envelope({ revision, local_revision: source, has_custom_order: custom,
      items: catalog.map(({ model, publisher, members, enabled }) => ({
        model, publisher, local: { model, members, enabled, only: true },
      })),
    }) });
  });
  await page.route(`${localAccountsPath}/${account.id}/member`, route => route.fulfill({ json: envelope({
    revision: rule, rules_revision: rulesRevision, draining: false, purchase_cost_micro_usd: null,
    items: initial.map(({ model, publisher }) => ({
      model: memberId(model), publisher: model === claude[0] ? null : publisher, allowed: !excluded.has(model),
    })),
  }) }));
  await page.route(`${localAccountsPath}/${account.id}/settings`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ action: "member_rules", operation_id: expect.any(String), revision: rule, rules_revision: rulesRevision,
      draining: false, purchase_cost_micro_usd: null, changes: expect.any(Array) });
    policyWrites.push(command.changes);
    for (const { model, allowed } of command.changes) {
      if (allowed) excluded.delete(model);
      else excluded.add(model);
    }
    rulesRevision = rulesRevision === source ? rule : source;
    return route.fulfill({ status: 204 });
  });

  await page.goto("/admin/pools?tab=models");
  const models = page.getByRole("region", { name: "Модели", exact: true });
  const reset = models.getByRole("button", { name: "Сбросить порядок", exact: true });
  const rowOrder = () => models.locator("[data-model-id]").evaluateAll(elements => elements.map(el => el.getAttribute("data-model-id")));
  await modelGroups(page).click();
  await expect(reset).toBeDisabled();
  await expect.poll(rowOrder).toEqual(initial.map(item => item.model));
  await models.getByRole("button", { name: "Переместить компанию OpenAI", exact: true }).press("End");
  const companyOrder = [...claude, ...gpt];
  await expect.poll(rowOrder).toEqual(companyOrder);
  await expect(reset).toBeEnabled();
  await models.getByRole("button", { name: "Переместить модель gpt-local-small", exact: true }).press("Home");
  const desired = [...claude, small, ...gpt.filter(model => model !== small)];
  await expect.poll(rowOrder).toEqual(desired);
  await page.reload();
  await expect.poll(rowOrder).toEqual(desired);
  expect(await models.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("local-model-order.png"), animations: "disabled" });

  await page.getByRole("button", { name: "Участники", exact: true }).click();
  const card = page.getByRole("article", { name: account.label, exact: true });
  const edit = card.getByRole("button", { name: `Редактировать ${account.label}`, exact: true });
  await edit.click();
  const editor = page.getByRole("dialog", { name: "Настройки участника", exact: true });
  const order = () => editor.locator("[data-member-model-id]").evaluateAll(rows => rows.map(el => el.getAttribute("data-member-model-id")));
  const group = editor.locator('[data-model-provider="openai"]');
  const all = group.getByRole("checkbox", { name: "Разрешить все модели группы OpenAI", exact: true });
  const summary = group.getByRole("button", { name: /^OpenAI/ });
  const other = editor.getByRole("checkbox", { name: "Разрешить все модели группы Anthropic", exact: true });
  const search = editor.getByRole("searchbox");
  const save = editor.getByRole("button", { name: "Сохранить", exact: true });
  await expect(all).toHaveJSProperty("indeterminate", true);
  const switchStyle = (control: Locator) => control.evaluate(el => {
    const { width, height, backgroundColor, borderTopColor } = getComputedStyle(el);
    const thumb = getComputedStyle(el, "::after");
    return { width, height, backgroundColor, borderTopColor, thumbHeight: thumb.height, thumbColor: thumb.backgroundColor };
  });
  expect(await switchStyle(all)).toEqual(await switchStyle(group.getByRole("switch", { checked: false })));
  await expect.poll(order).toEqual(desired.map(memberId));
  expect(await group.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth)).toBe(true);
  await editor.screenshot({ path: info.outputPath("hosted-member-model-group.png"), animations: "disabled" });

  await all.press("Shift+Tab");
  await expect(summary).toBeFocused();
  await expect(summary).toHaveCSS("outline-style", "solid");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  await expect(all).toBeFocused();
  await expect(all).toHaveCSS("outline-style", "solid");
  await expect(page.getByRole("tooltip")).toHaveText("Разрешить все модели группы OpenAI");
  await page.keyboard.press("Space");
  await expect(all).toBeChecked();
  await expect(summary).toHaveAttribute("aria-expanded", "false");
  await expect(group.getByRole("switch")).toHaveCount(0);
  await search.fill("small");
  await expect(summary).toContainText("5 / 5");
  await expect(group.getByRole("switch")).toHaveCount(1);
  await all.uncheck();
  await expect(summary).toHaveAttribute("aria-expanded", "true");
  await search.clear();
  await expect(group.getByRole("switch", { checked: false })).toHaveCount(gpt.length);
  await expect(other).toBeChecked();
  await editor.getByRole("button", { name: "Отмена", exact: true }).click();
  expect(policyWrites).toEqual([]);

  await edit.click();
  await expect(all).toHaveJSProperty("indeterminate", true);
  await search.fill("large");
  await all.check();
  await all.uncheck();
  await save.click();
  await expect(editor).toBeHidden();
  expect(policyWrites).toEqual([gpt.filter(model => model !== small).map(model => ({ model, allowed: false }))]);
  await page.reload();
  await edit.click();
  await expect(group.getByRole("switch", { checked: false })).toHaveCount(gpt.length);
  await expect(other).toBeChecked();
  await expect.poll(order).toEqual(desired.map(memberId));
  await all.check();
  await save.click();
  await expect(editor).toBeHidden();
  expect(policyWrites[1]).toEqual(desired.filter(model => gpt.includes(model)).map(model => ({ model, allowed: true })));
  await edit.click();
  await expect(all).toBeChecked();
  await uncheckMatchingModel(editor, search, large, "Модели не найдены", expect);
  await checkHiddenModels(editor, search, desired.length, expect);

  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Правила моделей", exact: true }).click();
  await modelGroups(page).click();
  await reset.click();
  await expect.poll(rowOrder).toEqual(initial.map(item => item.model));
  expect(writes).toEqual([companyOrder, desired, []]);
});

test("a local publisher moves between paid publishers in one saved catalog order", async ({ page }, info) => {
  await mountHostedPool(page);
  const outside = "fixture-outside";
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [
    modelRule(true),
    { ...modelRule(true), id: source, model: "gemini-fixture" },
    { ...modelRule(false), id: "c19e516a-9a68-4e90-a2d5-01ca6fc31880", model: outside },
  ] }) }));
  const initial = [
    { model: "fixture-model", publisher: "openai" },
    { model: "gemini-fixture", publisher: "google" },
    { model: outside, publisher: "xai" },
    ...["local-sonnet", "local-haiku"].map(model => ({
      model, publisher: "anthropic", local: { model, members: 1, enabled: true, only: true },
    })),
  ];
  const writes: string[][] = [];
  let catalog = initial;
  const revision = () => writes.length.toString(16).padStart(64, "0");
  await page.route(modelOrderPath, route => {
    if (route.request().method() === "PUT") {
      expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
      const command = route.request().postDataJSON();
      expect(command.expected_revision).toBe(revision());
      writes.push(command.model_display_order);
      catalog = command.model_display_order.length ? command.model_display_order.map((id: string) =>
        initial.find(item => item.model === id)!) : initial;
    }
    return route.fulfill({ json: envelope({
      revision: revision(), local_revision: source, has_custom_order: catalog !== initial, items: catalog,
    }) });
  });
  await page.goto("/admin/pools?tab=models");
  const models = page.getByRole("region", { name: "Модели", exact: true });
  const groupOrder = () => models.locator("tbody[data-group-id]").evaluateAll(groups => groups.map(group => (group as HTMLElement).dataset.groupId));
  const modelOrder = () => models.locator("[data-model-id]").evaluateAll(rows => rows.map(row => (row as HTMLElement).dataset.modelId));
  await expect.poll(groupOrder).toEqual(["catalog-openai", "catalog-google", "catalog-anthropic"]);
  await modelGroups(page).click();
  const localGrip = models.getByRole("button", { name: "Переместить компанию Anthropic", exact: true });
  await localGrip.press("ArrowUp");
  await expect.poll(groupOrder).toEqual(["catalog-openai", "catalog-anthropic", "catalog-google"]);
  await expect(localGrip).toBeFocused();
  await models.getByRole("button", { name: "Переместить модель local-haiku", exact: true }).press("Home");
  const reordered = ["fixture-model", "local-haiku", "local-sonnet", "gemini-fixture"];
  await expect.poll(modelOrder).toEqual(reordered);
  await page.reload();
  await expect.poll(modelOrder).toEqual(reordered);
  expect(await models.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  await page.screenshot({ path: info.outputPath("mixed-model-order.png"), animations: "disabled" });
  await modelGroups(page).click();
  for (const publisher of ["OpenAI", "Anthropic", "Google"])
    await models.locator(".owner-catalog-group").getByRole("button", { name: new RegExp(`^Свернуть.*${publisher}`) }).click();
  const target = models.getByRole("button", { name: "Переместить компанию Google", exact: true });
  await localGrip.scrollIntoViewIfNeeded();
  await target.scrollIntoViewIfNeeded();
  const from = (await localGrip.boundingBox())!, to = (await target.boundingBox())!;
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2, { steps: 8 });
  await page.mouse.up();
  await expect.poll(groupOrder).toEqual(["catalog-openai", "catalog-google", "catalog-anthropic"]);
  await models.getByRole("button", { name: "Сбросить порядок", exact: true }).click();
  await expect.poll(modelOrder).toEqual(initial.filter(item => item.model !== outside).map(item => item.model));
  expect(writes).toEqual([
    ["fixture-model", "local-sonnet", "local-haiku", "gemini-fixture", outside], [...reordered, outside],
    ["fixture-model", "gemini-fixture", "local-haiku", "local-sonnet", outside], [],
  ]);
});

async function mountLinkedQuota(page: Page, remaining: number) {
  const account = { ...savedAccount(true), label: "Account fixture", in_pool: true, methods: ["siwc", "excel_bps"] };
  const reader = "d43f8ed2-3514-40f0-aa88-3efd654cf2eb";
  const now = Date.now();
  const window = (kind: "primary" | "secondary", windowMinutes: number, availableBasisPoints: number) => ({
    kind, windowMinutes, availableBasisPoints, observedAtMs: now, resetAtMs: now + 300_000,
  });
  let cap = 10_000;
  let fresh = true;
  const writes: unknown[] = [];
  await page.clock.install({ time: now + 10 });
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [{
    ...account,
    ...(fresh ? {
      linked_quota_readers: [{ method: "excel_bps", access_only_expires_at_ms: null, subscription_until_ms: null,
        display_eligible: true, quota: { ...account.quota, updatedAtMs: now,
          primary: window("primary", 300, 6000), secondary: window("secondary", 10080, remaining) } }],
      quota_limit_source: { id: reader, method: "excel_bps" },
      quota_limit_controls: [
        { window: "five_hours", slot: "primary", basisPoints: 10_000, confirmedUntilMs: now + 180_000 },
        { window: "week", slot: "secondary", basisPoints: cap, confirmedUntilMs: now + 180_000 },
      ],
    } : { quota_limit_controls: cap < 10_000 ? [{ window: "week", basisPoints: cap }] : [] }),
  }] }) }));
  await page.route(`${localAccountsPath}/${account.id}/settings`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(command.expected_basis_points).toBe(cap);
    cap = command.basis_points;
    writes.push(command);
    return route.fulfill({ status: 204 });
  });

  await page.goto("/admin/pools");
  const card = page.getByRole("article", { name: account.label, exact: true });
  const week = card.getByRole("slider", { name: "Лимит расхода: Неделя", exact: true });
  return { week, card, writes, reader, now, expire: () => { fresh = false; } };
}

test("shared quota shortcuts and dragging persist through the owner API", async ({ page }) => {
  const { week, writes } = await mountLinkedQuota(page, 10_000);
  await week.scrollIntoViewIfNeeded();
  await checkPassiveWheel(week, expect);
  await checkQuotaKeyboard(week, "10000", { atZero: /Лимит достигнут/, onePercent: /1\s*%/ }, expect);
  await dragQuotaToMaximum(week, /Без лимита/, expect);
  await expect.poll(() => writes.at(-1)).toMatchObject({ action: "quota_limit", basis_points: 10_000 });
});

test("quota edits use the linked reader, persist between cards, and can be removed without fresh data", async ({ page }, info) => {
  const { week, card, writes, reader, now, expire } = await mountLinkedQuota(page, 2800);
  await expect(card.getByRole("slider", { name: "Лимит расхода: 5 часов", exact: true })).toHaveValue("10000");
  await expect(week).toHaveValue("10000");
  await week.scrollIntoViewIfNeeded();
  const bounds = (await week.boundingBox())!;
  await page.clock.pauseAt(now + 10_000);
  const x = bounds.x + bounds.width / 2;
  const y = bounds.y + bounds.height / 2;
  await page.mouse.click(x, y);
  await expect(week).toHaveValue("10000");
  expect(writes).toHaveLength(0);
  await page.clock.runFor(360);
  await expect(week).toHaveAttribute("data-hover-ready", "");
  await page.clock.resume();
  await week.press("Home");
  await expect.poll(() => writes.length).toBe(1);
  await expect(week).toHaveValue("0");
  await expect(card.getByRole("meter", { name: /^Остаток квоты: Неделя/ })).toHaveAttribute("aria-valuenow", "28");
  await card.screenshot({ path: info.outputPath("local-quota-limit.png"), animations: "disabled" });

  await page.goto("/admin/connections?tab=accounts");
  await expect(week).toHaveValue("0");
  expire();
  await page.reload();
  await expect(week).toHaveCount(0);
  const remove = card.getByRole("button", { name: "Снять лимит: Неделя", exact: true });
  await remove.click();
  await expect(remove).toHaveCount(0);
  expect(writes).toEqual([
    { action: "quota_limit", revision: rule, window: "week", basis_points: 0, expected_basis_points: 10_000, expected_quota_source: reader },
    { action: "quota_limit", revision: rule, window: "week", basis_points: 10_000, expected_basis_points: 0 },
  ]);
});

test("Hosted pool states stay visible while the account estimates use measured data", async ({ page }, info) => {
  const at = Date.now() - 2_000;
  const day = 86_400_000;
  const ledger = "a".repeat(64);
  const weekly = { kind: "secondary", availableBasisPoints: 8_000, windowMinutes: 10_080,
    observedAtMs: at, windowStartMs: at - day, resetAtMs: at + 6 * day };
  const calibration = { profileId: "fixture-v1", workload: "text", cacheBand: null, outputBand: null,
    medianMicroUsd: 25_000_000, lowMicroUsd: 25_000_000, highMicroUsd: 25_000_000, accountCount: 1,
    profileCount: 1, pricingCoverageBasisPoints: 10_000, observedAtMs: at, validUntilMs: at + day };
  const accountValue = (used: number | null, cost: number, shared = false) => ({
    api_equivalent: used == null ? null : { microUsd: used, pricedTokens: 100, unpricedTokens: 0 },
    purchase_cost_micro_usd: cost, usage_incomplete: false, ledger_key: shared ? ledger : null,
    quota_window_usage: shared ? { ...weekly, ledgerKey: ledger, calibration } : null,
  });
  const base = { ...savedAccount(true), in_pool: true };
  const items = [
    { ...base, label: "Linked account", card_id: rule, plan: null, methods: ["siwc", "excel_bps"],
      pool_status: "rotation", economics: { ...accountValue(30_000_000, 10_000_000, true), methods: [
        { clientKind: "siwc", apiEquivalent: accountValue(10_000_000, 0).api_equivalent, incomplete: false },
        { clientKind: "excel_bps", apiEquivalent: accountValue(20_000_000, 0).api_equivalent, incomplete: false },
      ] },
      linked_subscriptions: [{ method: "excel_bps", plan: "plus", active_until_ms: at + 9 * day,
        observed_at_ms: at, access_only_expires_at_ms: null }],
      linked_quota_readers: [{ method: "excel_bps", access_only_expires_at_ms: null,
        subscription_until_ms: null, display_eligible: true, quota: { ...base.quota, updatedAtMs: at, secondary: weekly } }] },
    { ...base, id: "d43f8ed2-3514-40f0-aa88-3efd654cf2eb", label: "Waiting account",
      pool_status: "waiting", economics: accountValue(10_000_000, 20_000_000, true) },
    { ...base, id: "a52dd170-52c9-4650-866b-d56f0a44ce88", label: "Account needs sign-in",
      state: "sign_in_required", pool_status: "error", economics: accountValue(null, 10_000_000) },
    { ...base, id: "dea53b17-67b6-44bc-a249-87c1ff212cc3", label: "Paused account", enabled: false,
      pool_status: "disabled", economics: accountValue(5_000_000, 0),
      quota: { ...base.quota, updatedAtMs: at, directBalanceMicroUsd: 5_000_000 } },
    { ...base, id: "e9c86ab9-124a-4d67-8ede-89c22b3c619f", label: "Outside the pool", in_pool: false,
      economics: accountValue(965_000_000, 1_000_000) },
  ];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items, member_rules: true }) }));
  await page.addInitScript(() => localStorage.setItem("relay-hosted-account-values-visible", "false"));
  await page.goto("/admin/pools");
  const band = page.locator(".owner-resource-summary-band:visible");
  const states = band.locator(".owner-resource-summary");
  const amounts = band.locator(".owner-resource-economics");
  const toggle = page.getByRole("button", { name: "Показать расчёты аккаунтов", exact: true });
  const card = page.getByRole("article", { name: "Linked account", exact: true });
  const cardValues = card.locator(".owner-account-values");
  await expect(states.locator("dt")).toHaveText(["В ротации", "Ожидают", "Ошибки", "На паузе"]);
  await expect(states.locator("dd")).toHaveText(["1", "1", "1", "1"]);
  const waiting = page.getByRole("article", { name: "Waiting account", exact: true });
  await expect(waiting).toHaveAttribute("data-status", "warning");
  await expect(waiting.getByRole("img", { name: "Ожидает", exact: true })).toBeVisible();
  await expect(page.getByRole("article", { name: "Outside the pool" })).toHaveCount(0);
  await expect(amounts).toHaveCount(0);
  await expect(cardValues).toHaveCount(0);
  await expect(card.getByRole("meter")).toHaveCount(1);
  await expect(card.locator(".owner-account-plan")).toHaveText("Plus");
  await expect(card.locator(".owner-account-subscription time")).toHaveAttribute("datetime", new Date(at + 9 * day).toISOString());

  await toggle.press("Enter");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(states.locator("dd")).toHaveText(["1", "1", "1", "1"]);
  await expect(amounts.locator("dt")).toHaveText(["API-экв. использ.", "API-экв. остаток", "Окупаемость"]);
  await expect(amounts.locator("dt").first().locator("svg")).toHaveAttribute("data-icon", "requests");
  await expect(amounts.locator("dd")).toHaveText(["≈45 $", "≈25 $", "≈113%"]);
  await expect(cardValues.locator("dd")).toHaveText(["30 $", "≈20 $", "300%"]);
  await expect(cardValues.locator("div").first()).toHaveAttribute("data-relay-tooltip", /SIWC: 10\s\$ · Excel: 20\s\$/);
  await expect(page.getByRole("article", { name: "Account needs sign-in" }).locator(".owner-account-values dd")).toHaveText(["—", "—"]);
  await expect(waiting.locator(".owner-account-values dd").nth(1)).toHaveText("—");
  expect(await band.evaluate(el => el.getBoundingClientRect().right <= innerWidth && el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await toggle.blur();
  await page.screenshot({ path: info.outputPath("hosted-pool-economics.png"), animations: "disabled" });

  await toggle.press("Enter");
  await expect(amounts).toHaveCount(0);
  await expect(states.locator("dd")).toHaveText(["1", "1", "1", "1"]);
  await expect(cardValues).toHaveCount(0);
});

test("Hosted Connections search text starts after the search icon", async ({ page }, info) => {
  await mountHostedPool(page);
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [savedAccount(true)] }) }));
  await page.route("**/api/hosted/v1/admin/proxies", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: [], next_after: null }) }));
  for (const tab of ["accounts", "api", "proxies", "trash"]) {
    await page.goto(`/admin/connections?tab=${tab}`);
    const controls = page.locator(".owner-connection-controls");
    const search = controls.getByRole("searchbox");
    await expect(search).toBeVisible();
    const textGap = () => search.evaluate(input => {
      const icon = input.parentElement!.querySelector("svg")!;
      const style = getComputedStyle(input);
      return input.getBoundingClientRect().left + parseFloat(style.borderInlineStartWidth)
        + parseFloat(style.paddingInlineStart) - icon.getBoundingClientRect().right;
    });
    if (tab === "accounts")
      await controls.screenshot({ path: info.outputPath("hosted-account-search.png"), animations: "disabled" });
    expect(await textGap(), `${tab}: placeholder overlaps the icon`).toBeGreaterThanOrEqual(4);
    await search.fill("Fixture");
    await expect(search).toHaveValue("Fixture");
    expect(await textGap(), `${tab}: typed text overlaps the icon`).toBeGreaterThanOrEqual(4);
  }
});

for (const { tab, path, name, data } of [
  { tab: "api", path: "connections?view=api", name: "Fixture API",
    data: { items: [savedSource(source, "Fixture API", "https://fixture.test/v1")], next_after: null } },
  { tab: "accounts", path: "local-accounts", name: "Fixture account", data: { items: [savedAccount(true)] } },
  { tab: "automations", path: "local-accounts/automations", name: "Запустить отсчёт квоты",
    data: { accounts: [], rules: [{ id: rule, revision: 1, enabled: true, kind: "quota_full",
      accounts: null, model: null, thresholdBasisPoints: null }] } },
]) {
  test(`${tab} retains its last snapshot only during temporary read failures`, async ({ page }) => {
    await mountHostedPool(page);
    const endpoint = `/api/hosted/v1/admin/${path}`;
    const matches = (url: URL) => url.pathname + url.search === endpoint;
    let status = 200;
    await page.route(matches, route =>
      status === 200 ? route.fulfill({ json: envelope(data) }) : route.fulfill({ status }));
    await page.goto(`/admin/connections?tab=${tab}`);
    const card = page.getByRole("article", { name, exact: true });
    const refresh = page.getByRole("button", { name: "Обновить подключения", exact: true });
    const alert = page.getByRole("alert").filter({ hasText: /Сервер не смог вернуть данные|Слишком много запросов|Нет доступа к данным/ });
    await expect(card).toBeVisible();
    for (const next of [503, 429, 403, 200]) {
      status = next;
      const response = page.waitForResponse(read => matches(new URL(read.url())) && read.status() === next);
      await refresh.click();
      await response;
      await expect(refresh).toBeEnabled();
      const retained = next === 503 || next === 429;
      const feedback = page.getByRole("button", { name: "Показать ошибку" });
      if (retained) {
        await expect(alert).toHaveCount(0);
        await feedback.click();
      } else await expect(feedback).toHaveCount(0);
      await expect(alert).toHaveCount(next === 200 ? 0 : 1);
      if (next !== 200) await expect(alert).toContainText(next === 503 ? "Сервер не смог вернуть данные"
        : next === 429 ? "Слишком много запросов" : "Нет доступа к данным");
      if (retained) await page.keyboard.press("Escape");
      if (next === 403) await expect(card).toHaveCount(0);
      else await expect(card).toBeVisible();
    }
  });
}

test("account identities share one eye across Connections and Pool, independently of estimates", async ({ page }, info) => {
  const excel = "1fc51bab-d684-432a-8439-6d97e87008f1";
  const email = "relay-siwc@example.test";
  const providerId = "fixture-excel-account";
  const waitForExcel = hold();
  let account = { ...identityFixture, methods: ["siwc", "excel_bps"] };
  const reads: string[][] = [];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ member_rules: true,
    sign_in_methods: account.methods, items: [account] }) }));
  await page.route(`${localAccountsPath}/${source}/route`, route => {
    expect(route.request().postDataJSON()).toEqual({ method: "excel_bps", revision: rule });
    account = { ...account, id: excel, method: "excel_bps", revision: excel };
    return route.fulfill({ status: 204 });
  });
  await page.route(`${localAccountsPath}/identities`, async route => {
    const request = route.request();
    const { id, revision } = account;
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const { ids } = request.postDataJSON();
    expect(ids).toEqual([id]);
    reads.push(ids);
    if (id === excel) await waitForExcel.wait;
    await route.fulfill({ json: envelope({ items: [{ id, revision, identity: id === excel ? providerId : email }] }) });
  });

  const masked = page.getByRole("article", { name: account.label, exact: true });
  const full = page.getByRole("article", { name: email, exact: true });
  const active = page.getByRole("article", { name: providerId, exact: true });
  const eye = page.getByRole("button", { name: identityButtonLabel, exact: true });
  const estimates = page.getByRole("button", { name: "Показать расчёты аккаунтов", exact: true });
  async function checkFits() {
    expect(await eye.evaluate(button => {
      const rect = button.getBoundingClientRect();
      const toolbar = button.closest(".connection-command-bar, .owner-pool-toolbar")!.getBoundingClientRect();
      return rect.width === rect.height && rect.left >= toolbar.left && rect.right <= toolbar.right
        && rect.right <= innerWidth && (innerWidth > 639 || rect.width >= 44);
    })).toBe(true);
  }
  async function checkCardControls() {
    const size = await page.evaluate(() => matchMedia("(max-width: 639px), (pointer: coarse)").matches ? "44px" : "40px");
    await expect(full.locator(".connection-card-indicator")).toHaveCSS("width", "46px");
    await expect(full.locator(".connection-card-identity > h2")).toHaveCSS("font-size", "13px");
    await expect(full.getByRole("checkbox")).toHaveCSS("width", size);
    await expect(full.locator(".resource-menu-trigger")).toHaveCSS("width", size);
  }

  await page.goto("/admin/connections");
  await expect(masked.getByRole("heading", { name: account.label })).toHaveAttribute("data-relay-tooltip", account.label);
  await expect(eye).toHaveAttribute("aria-pressed", "false");
  await expect(full).toHaveCount(0);
  expect(reads).toEqual([]);
  await checkFits();
  const filters = await openConnectionFilters(page.locator(".connection-controls"), expect);
  expect(await page.locator(".connection-command-filters .option-value").evaluateAll(labels => labels.every(label => {
    const text = label.querySelector("span")!.firstChild!;
    const range = document.createRange();
    range.setStart(text, 0);
    range.setEnd(text, (text.textContent?.indexOf(":") ?? -1) + 1);
    return range.getClientRects().length === 1 && label.scrollHeight <= label.clientHeight + 1;
  }))).toBe(true);
  if (await filters.isVisible()) await filters.click();
  await eye.press("Enter");
  await expect(full.getByRole("heading", { name: email })).toHaveAttribute("data-relay-tooltip", email);
  await expect(full.getByRole("checkbox")).toHaveAccessibleName(new RegExp(email.replace(".", "\\.")));
  await expect(eye).toBeFocused();
  await checkCardControls();
  await page.screenshot({ path: info.outputPath("identity-connections.png"), animations: "disabled" });
  await estimates.click();
  await expect(full).toBeVisible();
  await expect(estimates).toHaveAttribute("aria-pressed", "false");
  expect(await page.evaluate(() => JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)]))).not.toContain(email);

  await openOwnerSection(page, "Пул");
  await expect(full).toBeVisible();
  await expect(eye).toHaveAttribute("aria-pressed", "true");
  await expect(estimates).toHaveAttribute("aria-pressed", "false");
  expect(reads).toEqual([[source]]);
  await checkFits();
  await checkCardControls();
  await page.screenshot({ path: info.outputPath("identity-pool.png"), animations: "disabled" });
  try {
    await full.getByRole("combobox", { name: "Авторизация" }).click();
    await page.getByRole("option", { name: "Excel", exact: true }).click();
    await expect(masked).toBeVisible();
    await expect(eye).toHaveAttribute("aria-busy", "true");
    await expect(full).toHaveCount(0);
  } finally {
    waitForExcel.release();
  }
  await expect(active).toBeVisible();
  expect(reads).toEqual([[source], [excel]]);
  await eye.click();
  await expect(masked).toBeVisible();
  await expect(active).toHaveCount(0);
  await openOwnerSection(page, "Подключения");
  await expect(eye).toHaveAttribute("aria-pressed", "false");
  await expect(masked).toBeVisible();
  await eye.click();
  await expect(active).toBeVisible();
  await page.reload();
  await expect(eye).toHaveAttribute("aria-pressed", "false");
  await expect(masked).toBeVisible();
  expect(reads).toEqual([[source], [excel], [excel]]);
});

test("failed and canceled identity reads leave the account masked and can be retried", async ({ page }) => {
  const pending = hold();
  const email = "relay-fixture@example.test";
  const path = `${localAccountsPath}/identities`;
  let reads = 0;
  await mountHostedPool(page);
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [identityFixture] }) }));
  await page.route(path, async route => {
    if (++reads === 1) return route.fulfill({ status: 503 });
    if (reads === 2) {
      await pending.wait;
      return route.fulfill({ json: envelope({ items: [{ id: source, revision: rule, identity: email }] }) }).catch(() => {});
    }
    await route.fulfill({ json: envelope({ items: [{ id: source, revision: rule, identity: email }] }) });
  });
  await page.goto("/admin/connections");
  const eye = page.getByRole("button", { name: identityButtonLabel, exact: true });
  const masked = page.getByRole("article", { name: identityFixture.label, exact: true });
  const full = page.getByRole("article", { name: email, exact: true });
  await eye.click();
  const error = page.locator(".global-feedback.error");
  await expect(error).toBeVisible();
  await expect(eye).toHaveAttribute("aria-pressed", "false");
  await expect(masked).toBeVisible();
  await error.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("Не удалось показать идентификаторы.");
  await page.keyboard.press("Escape");
  const requesting = page.waitForRequest(path);
  try {
    await eye.click();
    await requesting;
    await expect(error).toHaveCount(0);
    await expect(eye).toHaveAttribute("aria-busy", "true");
    const canceled = page.waitForEvent("requestfailed", request => request.url().endsWith("/local-accounts/identities"));
    await eye.click();
    await canceled;
    await expect(eye).toHaveAttribute("aria-pressed", "false");
  } finally {
    pending.release();
  }
  await expect(full).toHaveCount(0);
  await expect(masked).toBeVisible();
  await eye.click();
  await expect(full).toBeVisible();
  expect(reads).toBe(3);
});

test("a refused catalog check identifies the permission without requiring another sign-in", async ({ page }) => {
  await mountHostedPool(page);
  const account = { ...savedAccount(true), label: "Catalog fixture", last_error_code: "models_forbidden" };
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ member_rules: true, items: [account] }) }));
  await page.goto("/admin/connections");
  await checkModelListRefusal(page.getByRole("article", { name: account.label }), expect,
    "Нет доступа к списку моделей", "Проверьте права аккаунта у провайдера.");
});

test("exhausted quota only shows a hint while provider failures open details", async ({ page, context }, info) => {
  const now = Date.now();
  const reset = now + 30_000;
  const code = "upstream_account_disabled";
  const endpoint = `${localAccountsPath}/${source}/settings`;
  let reads = 0;
  let writes = 0;
  let recovered = false;
  const account = {
    ...savedAccount(true), label: "Quota fixture", in_pool: true, methods: ["siwc", "excel_bps"],
  };
  const failed = {
    ...savedAccount(true), id: "82a14d1d-c093-4028-9a20-3bc6f9422cf8", label: "Failure fixture",
    method: "excel_bps", in_pool: true, health: "blocked", last_error_code: code,
  };
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: "http://127.0.0.1:1442" });
  await page.clock.install({ time: new Date(now + 100) });
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(endpoint, route => { writes++; return route.fulfill({ status: 204 }); });
  await page.route(localAccountsPath, route => {
    reads++;
    return route.fulfill({ json: envelope({ member_rules: true, items: [failed, {
      ...account, linked_quota_readers: [{
        method: "excel_bps", access_only_expires_at_ms: null, subscription_until_ms: null, display_eligible: true,
        quota: { ...account.quota, updatedAtMs: recovered ? reset : now, primary: {
          kind: "primary", windowMinutes: 300, availableBasisPoints: recovered ? 6200 : 0,
          observedAtMs: recovered ? reset : now, resetAtMs: recovered ? reset + 3_600_000 : reset,
        } },
      }],
    }] }) });
  });

  const quotaCard = page.getByRole("article", { name: account.label });
  const waiting = quotaCard.getByRole("img", { name: "Общая квота за 5 ч исчерпана", exact: true });
  const meter = quotaCard.getByRole("meter", { name: "Остаток квоты: 5 часов" });
  async function checkQuotaHint(view: "connections" | "pool") {
    await expect(quotaCard).toHaveAttribute("data-status", "warning");
    await expect(meter).toHaveAttribute("aria-valuenow", "0");
    await expect(waiting).toBeVisible();
    await waiting.scrollIntoViewIfNeeded();
    await waiting.hover();
    await expect(page.getByRole("tooltip")).toHaveText("Общая квота за 5 ч исчерпана");
    await page.screenshot({ path: info.outputPath(`account-quota-${view}.png`), animations: "disabled" });
    await waiting.click();
    await waiting.press("Enter");
    await expect(page.getByRole("dialog")).toHaveCount(0);
  }

  await page.goto("/admin/connections");
  await checkQuotaHint("connections");
  await openOwnerSection(page, "Пул");
  await checkQuotaHint("pool");
  const failure = page.getByRole("article", { name: failed.label });
  const problem = failure.getByRole("button", { name: "Провайдер отключил аккаунт: подробности", exact: true });
  await expect(failure).toHaveAttribute("data-status", "error");
  await problem.press("Enter");
  const errorDialog = page.getByRole("dialog", { name: "Провайдер отключил аккаунт" });
  await expect(errorDialog.getByRole("alert")).toContainText("Проверьте статус аккаунта у провайдера");
  await expect(errorDialog.getByText(code, { exact: true })).not.toBeVisible();
  await expect(errorDialog.locator(".dialog-footer").getByRole("button", { name: "Закрыть" })).toBeFocused();
  await errorDialog.getByText("Технические детали", { exact: true }).press("Enter");
  await expect(errorDialog.locator("dd")).toHaveText([code, "Excel"]);
  await expect(errorDialog.locator("code, pre, textarea")).toHaveCount(0);
  await errorDialog.getByRole("button", { name: "Скопировать диагностику" }).click();
  expect(JSON.parse(await page.evaluate(() => navigator.clipboard.readText()))).toEqual({
    code, message: "Провайдер отключил аккаунт", connection_kind: "excel_bps", observed_at: null,
  });
  await errorDialog.screenshot({ path: info.outputPath("account-failure.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(problem).toBeFocused();

  await page.clock.fastForward(31_000);
  await expect(quotaCard.getByRole("img", { name: "Ожидает обновления", exact: true })).toBeVisible();
  const previousReads = reads;
  recovered = true;
  await page.clock.fastForward(11_000);
  await expect(meter).toHaveAttribute("aria-valuenow", "62");
  await expect(quotaCard).toHaveAttribute("data-status", "ready");
  expect(reads).toBeGreaterThan(previousReads);
  expect(writes).toBe(0);
});

test("Excel quota and member rules are shared by Connections and Pool when the server permits editing", async ({ page }, info) => {
  const account = { ...savedAccount(true), method: "excel_bps", label: "Fixture Excel", in_pool: true };
  const path = "**/api/hosted/v1/admin/local-accounts";
  const now = Date.now();
  const window = (kind: "primary" | "secondary", windowMinutes: number, availableBasisPoints: number) => ({
    kind, windowMinutes, availableBasisPoints, observedAtMs: now, resetAtMs: now + 60_000,
  });
  let observed = false;
  let rejected = false;
  let memberRules = false;
  let member = { revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: null as number | null,
    items: [{ model: "gpt-fixture", allowed: true }, { model: "gpt-other", allowed: true }] };
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(path, route => route.fulfill({ json: envelope({ member_rules: memberRules, items: [{
    ...account, draining: member.draining,
    economics: { api_equivalent: null, purchase_cost_micro_usd: member.purchase_cost_micro_usd,
      usage_incomplete: false, ledger_key: null, quota_window_usage: null },
    quota: observed ? { ...account.quota, updatedAtMs: now, primary: window("primary", 300, 6000),
      secondary: window("secondary", 10080, 3100) } : account.quota,
  }] }) }));
  await page.route(`${path}/${account.id}/member`, route => route.fulfill({ json: envelope(member) }));
  const writes: unknown[] = [];
  await page.route(`${path}/${account.id}/settings`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    writes.push(command);
    if (command.action === "refresh") {
      observed = true;
    } else if (!rejected) {
      rejected = true;
      member = { ...member, rules_revision: rule };
      return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
    } else {
      expect(command.rules_revision).toBe(member.rules_revision);
      member = { ...member, draining: command.draining, purchase_cost_micro_usd: command.purchase_cost_micro_usd,
        items: member.items.map(model => model.model === "gpt-fixture" ? { ...model, allowed: false } : model) };
    }
    return route.fulfill({ status: 204 });
  });
  const card = page.getByRole("article", { name: account.label, exact: true });
  const pencil = card.getByRole("button", { name: `Редактировать ${account.label}`, exact: true });
  const quota = () => Promise.all([
    expect(card.getByRole("meter", { name: "Остаток квоты: 5 часов" })).toHaveAttribute("aria-valuenow", "60"),
    expect(card.getByRole("meter", { name: "Остаток квоты: Неделя" })).toHaveAttribute("aria-valuenow", "31"),
  ]);
  await page.goto("/admin/connections?tab=accounts");
  await expect(card.getByText("Квоты ещё не получены")).toBeVisible();
  await expect(card.getByRole("meter")).toHaveCount(0);
  await expect(pencil).toHaveCount(0);
  memberRules = true;
  await page.reload();
  await expect(pencil).toBeEnabled();
  await pencil.click();
  const dialog = page.getByRole("dialog", { name: "Настройки участника", exact: true });
  await expect(dialog.getByRole("switch", { name: "Разрешить gpt-fixture", exact: true })).toBeChecked();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(pencil).toBeFocused();
  expect(writes).toEqual([]);
  await card.getByRole("button", { name: "Обновить", exact: true }).click();
  await quota();

  await page.goto("/admin/pools");
  await quota();
  await expect(card.locator("footer").getByRole("button").last()).toHaveAccessibleName(`Редактировать ${account.label}`);
  await card.screenshot({ path: info.outputPath("excel-pool-card.png"), animations: "disabled" });
  await card.locator(".account-cost-entry").click();
  await expect(dialog.getByRole("textbox", { name: "Стоимость подписки", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await pencil.press("Enter");
  const models = dialog.getByRole("tab", { name: "Модели", exact: true });
  const settings = dialog.getByRole("tab", { name: "Настройки", exact: true });
  const allowModel = dialog.getByRole("switch", { name: "Разрешить gpt-fixture", exact: true });
  const assign = dialog.getByRole("switch", { name: "Назначать новые запросы", exact: true });
  const cost = dialog.getByRole("textbox", { name: "Стоимость подписки", exact: true });
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  await expect(models).toBeFocused();
  const compact = (page.viewportSize()?.width ?? 0) <= 680;
  await expect(dialog.getByRole("tablist")).toHaveAttribute("aria-orientation", compact ? "horizontal" : "vertical");
  await models.press(compact ? "ArrowRight" : "ArrowDown");
  await expect(settings).toBeFocused();
  await expect(settings).toHaveAttribute("aria-selected", "true");
  await settings.press(compact ? "ArrowLeft" : "ArrowUp");
  await expect(models).toBeFocused();
  await dialog.screenshot({ path: info.outputPath("excel-member-models.png"), animations: "disabled" });
  const edit = async () => {
    await expect(allowModel).toBeChecked();
    await allowModel.uncheck();
    await settings.click();
    await expect(assign).toBeChecked();
    await assign.uncheck();
    await cost.fill("1 000 001");
    await expect(save).toBeDisabled();
    await cost.fill("12,5");
    await expect(save).toBeEnabled();
  };
  await edit();
  await save.click();
  await expect(dialog.getByRole("alert")).toContainText("Аккаунт изменился");
  await dialog.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(cost).toHaveValue("");
  await models.click();
  await edit();
  await dialog.screenshot({ path: info.outputPath("excel-member-settings.png"), animations: "disabled" });
  expect(await dialog.evaluate(el => {
    const bounds = el.getBoundingClientRect();
    return bounds.left >= 0 && bounds.right <= innerWidth && bounds.top >= 0 && bounds.bottom <= innerHeight &&
      [...el.querySelectorAll(".dialog-body, .source-sheet-panel, .owner-member-footer")]
        .every(node => node.scrollWidth <= node.clientWidth + 1);
  })).toBe(true);
  await save.click();
  await expect(dialog).toHaveCount(0);
  await expect(pencil).toBeFocused();
  await quota();
  await expect(card.getByRole("img", { name: "Завершаются принятые запросы" })).toBeVisible();
  await pencil.click();
  await expect(allowModel).not.toBeChecked();
  await expect(dialog.getByRole("switch", { name: "Разрешить gpt-other", exact: true })).toBeChecked();
  await settings.click();
  await expect(assign).not.toBeChecked();
  await expect(cost).toHaveValue("12.5");
  await expect(save).toBeDisabled();
  expect(writes).toEqual([
    { action: "refresh", revision: rule },
    ...[source, rule].map(rules_revision => ({
      action: "member_rules", operation_id: expect.any(String), revision: rule, rules_revision, draining: true, purchase_cost_micro_usd: 12_500_000,
      changes: [{ model: "gpt-fixture", allowed: false }],
    })),
  ]);
});

test("the pool does not report an empty inventory before both reads settle", async ({ page }) => {
  await mountHostedPool(page);
  const accounts = hold();
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", async route => { await accounts.wait; await route.fallback(); });
  const requested = page.waitForResponse("**/api/hosted/v1/admin/pools/activity");
  const empty = page.getByText("В пуле пока нет участников", { exact: true });
  try {
    await page.goto("/admin/pools");
    await requested;
    await expect(empty).toHaveCount(0);
  } finally { accounts.release(); }
  await expect(empty).toBeVisible();
});

test("a short tab switch preserves live rotation; the next poll changes only the active source", async ({ page }) => {
  await page.clock.install();
  await mountHostedPool(page, { accounts: false });
  const items = [modelRule(true), { ...modelRule(true), source_id: rule, id: source, source: "Other source" }];
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items }) }));
  let calls = 0;
  const resumed = hold();
  await page.route("**/admin/pools/activity", async route => {
    const requests = ++calls;
    if (requests === 3) await resumed.wait;
    await route.fulfill({ json: envelope({
      strategy: "round_robin", member_order: [rule, source],
      items: [{ source_id: source, source: "Fixture source", model: "fixture-model", requests }],
    }) });
  });
  await page.goto("/admin/pools");
  const cards = page.locator(".live-pool-card");
  const current = page.locator(`[data-source-id="${source}"]`);
  await expect(cards).toHaveCount(2);
  await expect(cards.first()).toHaveAttribute("data-source-id", rule);
  await expect(current).toHaveAttribute("data-active-requests", "1");
  const visibility = (hidden: boolean) => page.evaluate(hidden => {
    Object.defineProperty(document, "hidden", { configurable: true, value: hidden });
    Object.defineProperty(document, "visibilityState", { configurable: true, value: hidden ? "hidden" : "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
  const fields = ".live-pool-card .relay-selection-control input";
  expect(await changedPoolFields(page, fields, async () => {
    await visibility(true);
    await page.clock.fastForward(250);
    await visibility(false);
    await expect(current).toHaveAttribute("data-active-requests", "1");
    await expect(cards.first()).toHaveAttribute("data-source-id", rule);
  })).toEqual([]);
  expect(calls).toBe(1);
  const changed = await changedPoolFields(page, fields, async () => {
    await page.clock.fastForward(2_000);
    await expect(current).toHaveAttribute("data-active-requests", "2");
  });
  expect(changed).toEqual([1]);
  await visibility(true);
  await page.clock.fastForward(20_000);
  expect(calls).toBe(2);
  try {
    await visibility(false);
    await expect.poll(() => calls).toBe(3);
    await expect(current).not.toHaveAttribute("data-active-requests");
    await expect(page.locator(".owner-pool-active-models")).toHaveCount(0);
    expect(await cards.first().getAttribute("data-source-id")).toBe(rule);
  } finally { resumed.release(); }
  await expect(current).toHaveAttribute("data-active-requests", "3");
  await expect(cards.first()).toHaveAttribute("data-source-id", rule);
});

test("the live pool card pauses and resumes through revisioned source serving", async ({ page }) => {
  let paused = false;
  let revision = 0;
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [
    modelRule(true, paused, revision),
  ] }) }));
  await page.route(`**/api/hosted/v1/admin/connections/${source}/serving`, route => {
    const request = route.request();
    const command = request.postDataJSON();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ action: paused ? "resume" : "pause", expected_revision: String(revision), operation_id: expect.any(String) });
    paused = !paused;
    revision++;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/pools");
  const card = page.getByRole("article", { name: "Fixture source", exact: true });
  const menu = card.getByRole("button", { name: /^Действия.*Fixture source/ });
  await menu.click();
  await expect(page.getByRole("menuitem", { name: "Приостановить", exact: true }).locator('[data-icon="pause"]')).toBeVisible();
  await page.getByRole("menuitem", { name: "Приостановить", exact: true }).click();
  await expect(card).toContainText("На паузе");
  await menu.click();
  await expect(page.getByRole("menuitem", { name: "Возобновить", exact: true }).locator('[data-icon="play"]')).toBeVisible();
  await page.getByRole("menuitem", { name: "Возобновить", exact: true }).click();
  await expect(card).not.toContainText("На паузе");
  expect(revision).toBe(2);
});

test("the live pool can select accounts and API cards together and act on just those cards", async ({ page }, info) => {
  const account = { ...savedAccount(true), in_pool: true, identity_available: true };
  const other = { ...account, id: source.replace(/b$/, "c"), label: "Unselected account" };
  let sourceInPool = true;
  let sourcePaused = false;
  let sourceRevision = 0;
  const writes: string[] = [];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({
    items: [modelRule(sourceInPool, sourcePaused, sourceRevision)],
  }) }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [account, other] }) }));
  await page.route(`${localAccountsPath}/${source}/settings`, route => {
    expect(route.request().postDataJSON()).toEqual({ action: "enabled", enabled: false, revision: rule });
    writes.push("account-pause");
    account.enabled = false;
    account.revision = source;
    return route.fulfill({ status: 204 });
  });
  await page.route(`${localAccountsPath}/membership`, route => {
    expect(route.request().postDataJSON()).toEqual({ accounts: [{ id: account.id, revision: account.revision }], in_pool: false });
    writes.push("account-park");
    account.in_pool = false;
    return route.fulfill({ status: 204 });
  });
  await page.route(`**/api/hosted/v1/admin/connections/${source}/serving`, route => {
    const command = route.request().postDataJSON();
    expect(command).toEqual({ action: sourcePaused ? "park" : "pause", expected_revision: String(sourceRevision), operation_id: expect.any(String) });
    writes.push(`source-${command.action}`);
    if (command.action === "park") sourceInPool = false;
    else sourcePaused = true;
    sourceRevision++;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });

  await page.goto("/admin/pools");
  const grid = page.locator(".owner-pool-grid");
  const sourceCard = grid.getByRole("article", { name: "Fixture source", exact: true });
  const accountCard = grid.getByRole("article", { name: account.label, exact: true });
  const controls = page.locator(".owner-resource-controls");
  const selectAll = controls.getByRole("checkbox", { name: "Выбрать все показанные подключения", exact: true });
  const actions = controls.getByRole("group", { name: "Действия с выбранными подключениями", exact: true });
  const clear = actions.getByRole("button", { name: "Снять выделение", exact: true });
  await expect(grid.getByRole("article")).toHaveCount(3);
  const runtime = controls.locator(".owner-pool-runtime");
  await expect(runtime).toHaveText("Ожидание запросов");
  await expect(runtime.getByRole("heading")).toHaveCount(0);
  const poolActions = controls.locator(".owner-pool-actions");
  await expect(poolActions.getByRole("button")).toHaveCount(4);
  const checkboxBox = (await selectAll.boundingBox())!;
  const runtimeBox = (await runtime.boundingBox())!;
  const actionsBox = (await poolActions.boundingBox())!;
  expect(checkboxBox.x + checkboxBox.width).toBeLessThanOrEqual(actionsBox.x);
  expect(checkboxBox.y + checkboxBox.height / 2).toBeCloseTo(actionsBox.y + actionsBox.height / 2, 1);
  expect(runtimeBox.x >= checkboxBox.x + checkboxBox.width || runtimeBox.y + runtimeBox.height <= checkboxBox.y).toBe(true);
  await controls.screenshot({ path: info.outputPath("live-pool-toolbar.png"), animations: "disabled" });
  const top = await grid.evaluate(el => (el as HTMLElement).offsetTop);
  await accountCard.getByRole("checkbox").press("Space");
  await expect(sourceCard.getByRole("checkbox")).not.toBeChecked();
  await sourceCard.getByRole("checkbox").check();
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 2");
  await expect(selectAll).toHaveJSProperty("indeterminate", true);
  await expect(grid.locator('[data-selected="true"]')).toHaveCount(2);
  await expect(grid.getByRole("article", { name: other.label }).getByRole("checkbox")).not.toBeChecked();
  expect(await grid.evaluate(el => (el as HTMLElement).offsetTop)).toBe(top);
  expect(await actions.evaluate(el => [...el.querySelectorAll("button")].every(button => {
    const rect = button.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && (innerWidth > 639 || rect.width >= 44);
  }))).toBe(true);
  await controls.scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath("live-pool-selection.png"), animations: "disabled" });
  await selectAll.check();
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 3");
  await expect(grid.locator('[data-selected="true"]')).toHaveCount(3);
  await clear.click();
  await expect(actions).toHaveCount(0);
  await expect(selectAll).toBeFocused();

  const selectPair = async () => {
    await accountCard.getByRole("checkbox").check();
    await sourceCard.getByRole("checkbox").check();
    await expect(controls.getByRole("status")).toHaveText("Выбрано: 2");
  };
  await selectPair();
  await actions.getByRole("button", { name: "Приостановить", exact: true }).click();
  await expect(sourceCard).toContainText("На паузе");
  await expect(accountCard).toHaveAttribute("data-status", "disabled");
  await expect(page.locator(".global-feedback.success")).toHaveText("Сохранено");
  await expect(actions).toHaveCount(0);
  expect(writes).toEqual(["account-pause", "source-pause"]);

  await selectPair();
  const remove = actions.getByRole("button", { name: "Убрать из пула", exact: true });
  const dialog = page.getByRole("dialog", { name: "Убрать из пула", exact: true });
  await remove.click();
  await expect(dialog).toHaveAccessibleDescription(/Выбрано: 2/);
  await page.keyboard.press("Escape");
  await expect(remove).toBeFocused();
  expect(writes).toHaveLength(2);
  await remove.click();
  await dialog.getByRole("button", { name: "Да, убрать из пула", exact: true }).click();
  await expect(grid.getByRole("article")).toHaveCount(1);
  await expect(grid.getByRole("article", { name: other.label, exact: true })).toBeVisible();
  await expect(actions).toHaveCount(0);
  expect(writes).toEqual(["account-pause", "source-pause", "account-park", "source-park"]);
});

test("a lost bulk source reply keeps the unconfirmed card selected and checks its original receipt", async ({ page }) => {
  const secondId = source.replace(/b$/, "c");
  const secondRule = rule.replace(/0$/, "1");
  let firstPaused = false;
  let secondPaused = false;
  const operations: string[] = [];
  await mountHostedPool(page, { accounts: false });
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [
    modelRule(true, firstPaused, firstPaused ? 1 : 0),
    { ...modelRule(true, secondPaused, secondPaused ? 1 : 0), id: secondRule, source_id: secondId, source: "Second source" },
  ] }) }));
  await page.route(`**/api/hosted/v1/admin/connections/${source}/serving`, route => {
    const { operation_id } = route.request().postDataJSON();
    operations.push(operation_id);
    firstPaused = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id }) });
  });
  const secondPath = `**/api/hosted/v1/admin/connections/${secondId}/serving`;
  await page.route(secondPath, route => {
    const { operation_id } = route.request().postDataJSON();
    operations.push(operation_id);
    secondPaused = true;
    return route.abort();
  });
  await page.route(`${secondPath}/receipt`, route => {
    const command = route.request().postDataJSON();
    expect(command).toEqual({ action: "pause", expected_revision: "0", operation_id: operations[1] });
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/pools");
  const first = page.getByRole("article", { name: "Fixture source", exact: true });
  const second = page.getByRole("article", { name: "Second source", exact: true });
  const controls = page.locator(".owner-resource-controls");
  await expect(second).toBeVisible();
  await controls.getByRole("checkbox", { name: "Выбрать все показанные подключения" }).check();
  const actions = controls.getByRole("group", { name: "Действия с выбранными подключениями" });
  await actions.getByRole("button", { name: "Приостановить", exact: true }).click();
  await expect(page.locator(".global-feedback.error")).toHaveText("Применено частично");
  await expect(first.getByRole("checkbox")).not.toBeChecked();
  await expect(second.getByRole("checkbox")).toBeChecked();
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 1");
  expect(new Set(operations).size).toBe(2);
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Проверить результат", exact: true }).click();
  await expect(actions).toHaveCount(0);
  await expect(second).toContainText("На паузе");
  expect(operations).toHaveLength(2);
});

test("source lifecycle recovery survives navigation from API sources to Trash", async ({ page }) => {
  const item = savedSource(source, "Fixture source", "https://fixture.example/v1");
  const reply = hold();
  const reread = hold();
  const endpoint = `**/api/hosted/v1/admin/connections/${source}/serving`;
  let command: { action: string; operation_id: string; expected_revision: string } | undefined;
  let writes = 0;
  let checks = 0;
  let trashReadsAfterCheck = 0;
  await mountHostedPool(page, { accounts: false });
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route =>
    route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: command ? [] : [item], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/connections?view=trash", async route => {
    if (checks) {
      trashReadsAfterCheck++;
      await reread.wait;
    }
    await route.fulfill({ json: envelope({ items: command ? [{
      ...item, serving: { revision: "1", state: "trashed", in_pool: false, draining: false },
    }] : [], next_after: null }) });
  });
  await page.route(endpoint, async route => {
    writes++;
    command = route.request().postDataJSON();
    expect(command).toEqual({ action: "trash", operation_id: expect.any(String), expected_revision: "0" });
    await reply.wait;
    await route.abort();
  });
  await page.route(`${endpoint}/receipt`, route => {
    checks++;
    expect(route.request().postDataJSON()).toEqual(command);
    return route.fulfill({ json: envelope({ applied: true, operation_id: command!.operation_id }) });
  });

  try {
    await page.goto("/admin/connections?tab=api");
    const card = page.getByRole("article", { name: item.label, exact: true });
    const actions = card.getByRole("button", { name: `Действия: ${item.label}`, exact: true });
    await actions.click();
    await page.getByRole("menuitem", { name: "В корзину", exact: true }).click();
    await page.getByRole("button", { name: "Да, в корзину", exact: true }).click();
    await expect.poll(() => writes).toBe(1);

    const trash = page.getByRole("button", { name: "Корзина", exact: true });
    await trash.click();
    const restore = card.getByRole("button", { name: "Восстановить вне пула", exact: true });
    await expect(restore).toBeDisabled();
    await expect(card.getByRole("button", { name: "Удалить навсегда", exact: true })).toBeDisabled();
    reply.release();

    const feedback = page.getByRole("button", { name: "Показать ошибку" });
    const check = page.getByRole("dialog").getByRole("button", { name: "Проверить результат", exact: true });
    await feedback.click();
    await expect(check).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(feedback).toBeVisible();
    await openOwnerSection(page, "Пул");
    await expect(feedback).toBeVisible();
    await openOwnerSection(page, "Подключения");
    await trash.click();
    await expect(feedback).toBeVisible();
    await expect(restore).toBeDisabled();
    expect(checks).toBe(0);
    await feedback.click();
    await check.click();
    await expect.poll(() => trashReadsAfterCheck).toBeGreaterThan(0);
    await expect(check).toHaveCount(0);
    await expect(restore).toBeDisabled();
    await expect(page.locator("#hosted-content")).toBeFocused();
    reread.release();
    await expect(restore).toBeEnabled();
    expect({ writes, checks }).toEqual({ writes: 1, checks: 1 });
  } finally {
    reply.release();
    reread.release();
  }
});

for (const scenario of ["applied", "not applied", "session replaced"]) {
  test(`source removal recovery after reload (${scenario})`, async ({ page }) => {
    const item = {
      ...savedSource(source, "Trashed source", "https://fixture.example/v1"),
      serving: { revision: "3", state: "trashed", in_pool: false, draining: false },
    };
    const reply = hold();
    const writes: ServingChange[] = [], checks: ServingChange[] = [];
    let removed = false;
    let token = csrf;
    const endpoint = `**/api/hosted/v1/admin/connections/${source}/serving`;
    await mountHostedPool(page, { accounts: false, ownerCsrf: () => token });
    await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
      route.fulfill({ json: envelope({ items: removed ? [] : [item], next_after: null }) }));
    await page.route(endpoint, async route => {
      const command: ServingChange = route.request().postDataJSON();
      writes.push(command);
      if (writes.length === 1) {
        removed = scenario === "applied";
        await reply.wait;
        await route.abort().catch(() => undefined);
      } else {
        removed = true;
        await route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
      }
    });
    await page.route(`${endpoint}/receipt`, route => {
      const command: ServingChange = route.request().postDataJSON();
      checks.push(command);
      return route.fulfill(removed
        ? { json: envelope({ applied: true, operation_id: command.operation_id }) }
        : { status: 409, json: { error: { code: "source_serving_not_applied" } } });
    });

    try {
      await page.goto("/admin/connections?tab=trash");
      const card = page.getByRole("article", { name: item.label, exact: true });
      const remove = card.getByRole("button", { name: "Удалить навсегда", exact: true });
      await remove.click();
      await page.getByRole("button", { name: "Да, удалить", exact: true }).click();
      await expect.poll(() => writes.length).toBe(1);
      expect(await page.evaluate(credential => Object.values(sessionStorage).some(value => value.includes(credential)), token)).toBe(false);
      if (scenario === "session replaced") token = "b".repeat(64);
      await page.reload();
      reply.release();

      const feedback = page.locator(".global-feedback.error");
      if (scenario === "session replaced") {
        await expect(remove).toBeEnabled();
        await expect(feedback).toHaveCount(0);
        expect(writes).toHaveLength(1);
        expect(checks).toHaveLength(0);
        return;
      }
      const open = feedback.getByRole("button", { name: "Показать ошибку" });
      await expect(open).toBeVisible();
      if (scenario === "applied") await expect(card).toHaveCount(0);
      else await expect(remove).toBeDisabled();
      expect(writes).toHaveLength(1);
      expect(checks).toHaveLength(0);
      await open.click();
      await page.getByRole("dialog").getByRole("button", { name: "Проверить результат", exact: true }).click();
      if (scenario === "not applied") {
        await expect(feedback).toHaveText("Изменение не применено");
        await open.click();
        const retry = page.getByRole("dialog").getByRole("button", { name: "Удалить навсегда", exact: true });
        await expect(retry).toBeVisible();
        expect(writes).toHaveLength(1);
        await retry.click();
      }
      await expect(feedback).toHaveCount(0);
      await expect(page.getByText("Корзина пуста", { exact: true })).toBeVisible();
      const command = { action: "remove", expected_revision: "3", operation_id: expect.any(String) };
      expect(writes[0]).toEqual(command);
      expect(checks).toEqual([writes[0]]);
      expect(writes).toEqual(scenario === "applied" ? [writes[0]] : [writes[0], writes[0]]);
      await page.reload();
      await expect(page.getByText("Корзина пуста", { exact: true })).toBeVisible();
      await expect(feedback).toHaveCount(0);
    } finally {
      reply.release();
    }
  });
}

test("permanent source removal needs only the trash confirmation", async ({ page }) => {
  await mountHostedPool(page, { accounts: false });
  const trashed = {
    ...savedSource(source, "Trashed source", "https://fixture.example/v1"),
    serving: { revision: "3", state: "trashed", in_pool: false, draining: false },
  };
  let removed = false;
  const writes: string[] = [];
  page.on("request", request => {
    if (request.method() === "POST") writes.push(new URL(request.url()).pathname);
  });
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: removed ? [] : [trashed], next_after: null }) }));
  const endpoint = `/api/hosted/v1/admin/connections/${source}/serving`;
  await page.route(`**${endpoint}`, route => {
    const request = route.request();
    const command = request.postDataJSON();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ action: "remove", expected_revision: "3", operation_id: expect.any(String) });
    removed = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/connections?tab=trash");
  const card = page.getByRole("article", { name: "Trashed source", exact: true });
  const remove = card.getByRole("button", { name: "Удалить навсегда", exact: true });
  await remove.click();
  const dialog = page.getByRole("dialog", { name: "Удалить навсегда", exact: true });
  await expect(dialog.getByRole("button", { name: "Отмена", exact: true })).toBeFocused();
  await expect(dialog).toHaveAccessibleDescription(/История запросов останется/);
  expect(writes.filter(path => path.startsWith(endpoint))).toEqual([]);
  await dialog.getByRole("button", { name: "Да, удалить", exact: true }).click();
  await expect(card).toHaveCount(0);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByText("Корзина пуста", { exact: true })).toBeVisible();
  expect(writes.filter(path => path.startsWith(endpoint) || /\/(confirmations|sign-in)\//.test(path))).toEqual([endpoint]);
});

// A failed account write also checks its receipt. Do not let Vite answer that
// API read with index.html, which would simulate a malformed reply instead.
async function missingAccountReceipt(page: Page) {
  await page.route(`${localAccountsPath}/operations/*`, route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ status: 404, json: {} });
  });
}

test("mixed trash cards keep fixed seams and share the destructive confirmation", async ({ page }, info) => {
  await missingAccountReceipt(page);
  const deletedAt = Date.UTC(2026, 11, 4, 17, 30);
  const account = { id: rule, label: "Тестовый аккаунт", trash_id: source, trashed_at_ms: deletedAt };
  const trashed = {
    ...savedSource(source, "Тестовый API", "https://fixture.example/v1"),
    serving: { revision: "3", state: "trashed", in_pool: false, draining: false },
    trashed_at_ms: deletedAt,
  };
  let accountWrites = 0;
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: [trashed], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [], trashed: [account] }) }));
  await page.route(`**/api/hosted/v1/admin/local-accounts/${account.id}/disposition`, route => {
    expect(route.request().postDataJSON()).toEqual({ action: "purge", trash_id: account.trash_id, operation_id: expect.any(String) });
    accountWrites++;
    return route.fulfill({ status: 500, json: {} });
  });

  await page.goto("/admin/connections?tab=trash");
  const cards = page.locator(".owner-trash-card");
  await expect(cards).toHaveCount(2);
  const gaps = await cards.locator("footer").evaluateAll(rows => rows.map(row =>
    row.getBoundingClientRect().top - row.previousElementSibling!.getBoundingClientRect().bottom));
  expect(gaps).toEqual([0, 0]);
  const titleOffsets = await cards.evaluateAll(items => items.map(item =>
    item.querySelector("h2")!.getBoundingClientRect().top - item.getBoundingClientRect().top));
  expect(titleOffsets[0]).toBeCloseTo(titleOffsets[1]!, 1);

  const remove = cards.first().getByRole("button", { name: "Удалить навсегда", exact: true });
  await remove.hover();
  const readDivider = () => remove.evaluate(button => {
    const line = getComputedStyle(button, "::before");
    return [line.borderInlineStartWidth, line.borderInlineStartColor, line.insetBlockStart, line.insetBlockEnd];
  });
  const horizontalSeam = await cards.first().locator("footer").evaluate(row => getComputedStyle(row).borderBlockStartColor);
  expect(await readDivider()).toEqual(["1px", horizontalSeam, "0px", "0px"]);
  await expect(remove).toHaveCSS("border-inline-start-width", "0px");
  await page.screenshot({ path: info.outputPath("trash-hover.png") });
  await page.mouse.down();
  await remove.evaluate(async button => { await Promise.all(button.getAnimations().map(animation => animation.finished)); });
  await expect(remove).toHaveCSS("transform", "none");
  expect(await readDivider()).toEqual(["1px", horizontalSeam, "0px", "0px"]);
  await page.mouse.up();

  const dialog = page.getByRole("dialog", { name: "Удалить навсегда", exact: true });
  const cancel = dialog.getByRole("button", { name: "Отмена", exact: true });
  const confirm = dialog.getByRole("button", { name: "Да, удалить", exact: true });
  await expect(cancel).toBeFocused();
  await expect(dialog).toHaveAccessibleDescription(/Тестовый API.*История запросов останется/);
  await expect(confirm).not.toHaveCSS("background-color", await cancel.evaluate(el => getComputedStyle(el).backgroundColor));
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("trash-confirmation.png") });
  await page.keyboard.press("Escape");
  await expect(remove).toBeFocused();
  await expect(remove).toHaveCSS("outline-style", "solid");

  await cards.last().getByRole("button", { name: "Удалить навсегда", exact: true }).press("Enter");
  await expect(cancel).toBeFocused();
  await expect(dialog).toHaveAccessibleDescription(/Тестовый аккаунт.*нельзя будет восстановить/);
  await expect(dialog.locator("footer").getByRole("button")).toHaveText(["Отмена", "Да, удалить"]);
  expect(accountWrites).toBe(0);
  await confirm.click();
  await expect(dialog.getByRole("alert")).toContainText("Изменения аккаунтов не подтверждены");
  await expect(confirm).toBeEnabled();
  await cancel.click();
  await expect(cards).toHaveCount(2);
  expect(accountWrites).toBe(1);
});

test("confirmed account deletion keeps focus in Trash while the inventory reloads", async ({ page }) => {
  const account = { id: rule, label: "Account fixture", trash_id: source, trashed_at_ms: Date.UTC(2026, 11, 4) };
  const refresh = hold();
  let deleted = false;
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: [], next_after: null }) }));
  await page.route(localAccountsPath, async route => {
    if (deleted) await refresh.wait;
    return route.fulfill({ json: envelope({ items: [], trashed: deleted ? [] : [account] }) });
  });
  await page.route(`${localAccountsPath}/${account.id}/disposition`, route => {
    expect(route.request().postDataJSON()).toEqual({ action: "purge", trash_id: account.trash_id, operation_id: expect.any(String) });
    deleted = true;
    return route.fulfill({ status: 204 });
  });
  try {
    await page.goto("/admin/connections?tab=trash");
    const card = page.getByRole("article", { name: account.label, exact: true });
    const search = page.getByRole("region", { name: "Корзина", exact: true }).getByRole("searchbox");
    await card.getByRole("button", { name: "Удалить навсегда", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Удалить навсегда", exact: true });
    await dialog.getByRole("button", { name: "Да, удалить", exact: true }).press("Enter");
    await expect(dialog).toBeHidden();
    await expect(card).toBeVisible();
    await expect(search).toBeFocused();
    refresh.release();
    await expect(card).toHaveCount(0);
    await expect(search).toBeFocused();
  } finally {
    refresh.release();
  }
});

test("live trash selects visible cards and retries only the remaining restoration", async ({ page }, info) => {
  await missingAccountReceipt(page);
  const account = { id: rule, label: "Тестовый аккаунт", trash_id: source, trashed_at_ms: Date.UTC(2026, 11, 4, 17, 30) };
  const state = { revision: "3", state: "trashed", in_pool: false, draining: false };
  const item = { ...savedSource(source, "Тестовый API", "https://fixture.example/v1"), serving: state };
  const draining = {
    ...savedSource(rule, "Остановленный источник", "https://draining.example/v1"), serving: { ...state, draining: true },
  };
  const calls: string[] = [];
  let sourceRestored = false, accountRestored = false;
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: sourceRestored ? [draining] : [item, draining], next_after: null }) }));
  await page.route(localAccountsPath, route =>
    route.fulfill({ json: envelope({ items: [], trashed: accountRestored ? [] : [account] }) }));
  await page.route(`**/api/hosted/v1/admin/connections/${item.id}/serving`, route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    const command = route.request().postDataJSON();
    expect(command).toEqual({ action: "restore", expected_revision: "3", operation_id: expect.any(String) });
    calls.push("source");
    sourceRestored = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.route(`${localAccountsPath}/${account.id}/disposition`, route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(route.request().postDataJSON()).toEqual({ action: "restore", trash_id: account.trash_id, operation_id: expect.any(String) });
    calls.push("account");
    if (calls.length === 2) return route.fulfill({ status: 500, json: {} });
    accountRestored = true;
    return route.fulfill({ status: 204 });
  });

  await page.goto("/admin/connections?tab=trash");
  const toolbar = page.getByRole("region", { name: "Корзина", exact: true });
  const all = toolbar.getByRole("checkbox", { name: "Выбрать все показанные подключения", exact: true });
  const search = toolbar.getByRole("searchbox");
  const actions = toolbar.getByRole("group", { name: "Действия с выбранными подключениями" });
  const restore = actions.getByRole("button", { name: "Восстановить", exact: true });
  const cards = page.locator(".owner-trash-card");
  await expect(cards).toHaveCount(3);
  expect((await all.boundingBox())!.x).toBeLessThan((await search.boundingBox())!.x);
  expect(await toolbar.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.screenshot({ path: info.outputPath("trash-selection.png"), animations: "disabled" });
  await search.fill("Тестовый аккаунт");
  await expect(cards).toHaveCount(1);
  await all.press("Space");
  await expect(cards.getByRole("checkbox")).toBeChecked();
  await actions.getByRole("button", { name: "Снять выделение" }).press("Enter");
  await expect(search).toBeFocused();
  await search.clear();
  await expect(page.getByRole("checkbox", { name: "Выбрать: Остановленный источник" })).toBeDisabled();
  await page.getByRole("checkbox", { name: "Выбрать: Тестовый аккаунт" }).press("Space");
  await expect(all).toBeChecked({ indeterminate: true });
  await all.press("Space");
  await expect(toolbar.getByText("Выбрано: 2")).toBeVisible();
  await expect(all).toBeChecked();
  await page.screenshot({ path: info.outputPath("trash-bulk.png"), animations: "disabled" });
  await actions.getByRole("button", { name: "Удалить навсегда" }).click();
  const purge = page.getByRole("dialog", { name: "Удалить навсегда", exact: true });
  await expect(purge.getByText("Выбрано: 2")).toBeVisible();
  await expect(purge.getByRole("button", { name: "Отмена" })).toBeFocused();
  expect(calls).toEqual([]);
  await purge.getByRole("button", { name: "Отмена" }).click();
  await expect(all).toBeChecked();
  await restore.click();
  const dialog = page.getByRole("dialog", { name: "Восстановить вне пула", exact: true });
  expect(calls).toEqual([]);
  await dialog.getByRole("button", { name: "Да, восстановить" }).click();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("alert").filter({ hasText: "Изменения аккаунтов не подтверждены" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(toolbar.getByText("Выбрано: 1")).toBeVisible();
  await restore.click();
  await expect(cards).toHaveCount(1);
  await expect(search).toBeVisible();
  expect(calls).toEqual(["source", "account", "account"]);
});

test("automatic model selection without any usable model warns in both list and editor", async ({ page }) => {
  await mountHostedPool(page);
  await page.route("**/admin/local-accounts/automations", route => route.fulfill({ json: envelope({
    accounts: [{ id: source, name: "Тестовый аккаунт", weekly: true, models: [] }],
    rules: [{ id: rule, revision: 1, enabled: true, kind: "quota_full", accounts: null, model: null, thresholdBasisPoints: null }],
  }) }));
  await page.goto("/admin/connections?tab=automations");
  await checkUnavailableAutomation(page.getByRole("article", { name: "Запустить отсчёт квоты" }), {
    edit: "Редактировать автоматизацию", save: "Сохранить", warning: "Нет доступной модели для выбранных аккаунтов.",
  }, expect);
});

test("live automations use owner writes, current revisions and a server read after reload", async ({ page }, info) => {
  const endpoint = "/api/hosted/v1/admin/local-accounts/automations";
  const accounts = [{ id: source, name: "Тестовый аккаунт", weekly: true, models: ["gpt-fixture-mini"] }];
  const calls: string[] = [];
  let rules: object[] = [];
  let revision = Date.UTC(2026, 11, 4, 17, 30);
  const countdown = { enabled: true, kind: "quota_full", accounts: null, model: null, thresholdBasisPoints: null };
  const weekly = { enabled: false, kind: "weekly", accounts: [source], model: null, thresholdBasisPoints: 1500 };
  await mountHostedPool(page);
  await page.route(url => url.pathname === endpoint || url.pathname === `${endpoint}/${rule}`, route => {
    const request = route.request();
    if (request.method() !== "GET") {
      expect(request.headers()["x-relay-csrf"]).toBe(csrf);
      const body = request.postDataJSON();
      switch (request.method()) {
        case "POST":
          expect(body).toEqual(countdown);
          calls.push("create");
          rules = [{ ...countdown, id: rule, revision }];
          break;
        case "PUT":
          if (body.action === "enable") {
            expect(body).toEqual({ revision, action: "enable", enabled: false });
            calls.push("disable");
            rules = [{ ...countdown, enabled: false, id: rule, revision: ++revision }];
          } else {
            expect(body).toEqual({ revision, action: "edit", settings: weekly });
            calls.push("edit");
            rules = [{ ...weekly, id: rule, revision: ++revision }];
          }
          break;
        case "DELETE":
          expect(body).toEqual({ revision });
          calls.push("delete");
          rules = [];
          break;
      }
    }
    return route.fulfill({ json: envelope({ accounts, rules }) });
  });
  await page.goto("/admin/connections?tab=trash");
  await expect(page.getByRole("searchbox")).toBeVisible();
  await page.getByRole("button", { name: "Автоматизация", exact: true }).click();
  await expect(page).toHaveURL(/tab=automations$/);
  await expect(page.getByRole("heading", { name: "Нет автоматизаций" })).toBeVisible();
  await expect(page.getByRole("searchbox")).toHaveCount(0);
  await expect(page.locator(".owner-automations .connection-controls")).toHaveCount(0);
  const header = page.locator(".owner-section-header");
  const add = header.getByRole("button", { name: "Добавить", exact: true });
  const refreshed = page.waitForResponse(response => new URL(response.url()).pathname === endpoint && response.request().method() === "GET");
  await header.getByRole("button", { name: "Обновить подключения", exact: true }).click();
  expect((await refreshed).ok()).toBe(true);
  await add.click();
  const dialog = page.getByRole("dialog");
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  const model = dialog.getByRole("combobox", { name: "Модель", exact: true });
  await expect(dialog.getByRole("radio", { name: "Запустить отсчёт квоты", exact: true })).toBeChecked();
  await expect(model).toContainText("Лёгкая модель из пула");
  await expect(model).toHaveCSS("background-color", await dialog.locator(".automation-action-picker > div")
    .evaluate(element => getComputedStyle(element).backgroundColor));
  await expect(dialog.getByRole("textbox", { name: "Имя", exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Отмена", exact: true })).toBeVisible();
  expect((await dialog.boundingBox())!.width).toBeLessThanOrEqual(580);
  await dialog.screenshot({ path: info.outputPath("automation-add.png"), animations: "disabled" });
  await save.click();
  const card = page.getByRole("article", { name: "Запустить отсчёт квоты", exact: true });
  await expect(card.getByRole("switch")).toBeChecked();
  await page.screenshot({ path: info.outputPath("automations.png"), animations: "disabled" });
  await card.getByRole("switch").uncheck();
  await expect(card.getByRole("switch")).not.toBeChecked();
  await card.getByRole("button", { name: "Редактировать автоматизацию" }).click();
  await dialog.getByText("Сбросить недельную квоту", { exact: true }).click();
  await dialog.getByRole("combobox", { name: "Аккаунты", exact: true }).click();
  await page.getByRole("option", { name: "Выбранные аккаунты", exact: true }).click();
  await dialog.getByRole("checkbox", { name: accounts[0]!.name }).check();
  await dialog.getByRole("combobox", { name: "Когда сбрасывать", exact: true }).click();
  await page.getByRole("option", { name: "При достижении порога квоты", exact: true }).click();
  await dialog.getByRole("spinbutton").fill("101");
  await expect(save).toBeDisabled();
  await dialog.getByRole("spinbutton").fill("15");
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.screenshot({ path: info.outputPath("automation-settings.png"), animations: "disabled" });
  await save.click();
  const saved = page.getByRole("article", { name: "Сбросить недельную квоту", exact: true });
  await expect(saved).toContainText("15% или меньше");
  const read = page.waitForResponse(response => new URL(response.url()).pathname === endpoint && response.request().method() === "GET");
  await page.reload();
  expect((await read).ok()).toBe(true);
  await expect(saved).toContainText(accounts[0]!.name);
  await expect(saved.getByRole("switch")).not.toBeChecked();
  await saved.getByRole("button", { name: "Действия: Сбросить недельную квоту" }).press("ArrowDown");
  const remove = page.getByRole("menuitem", { name: "Удалить автоматизацию", exact: true });
  await expect(remove).toBeFocused();
  await remove.press("Enter");
  await expect(dialog.getByRole("button", { name: "Отмена" })).toBeFocused();
  expect(calls).toEqual(["create", "disable", "edit"]);
  await dialog.getByRole("button", { name: "Удалить автоматизацию", exact: true }).click();
  await expect(saved).toHaveCount(0);
  await expect(add).toBeFocused();
  expect(calls).toEqual(["create", "disable", "edit", "delete"]);
});

async function openPicker(page: Page) {
  await page.goto("/admin/pools");
  const trigger = page.getByRole("button", { name: "Добавить участника", exact: true });
  await trigger.click();
  const picker = page.getByRole("dialog", { name: "Добавить подключения в пул", exact: true });
  await expect(picker).toBeVisible();
  return picker;
}

test("an empty live inventory keeps the Desktop picker and opens the real source editor from it", async ({ page }, info) => {
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/proxies", route => route.fulfill({ json: envelope({ items: [] }) }));
  const picker = await openPicker(page);
  const header = page.locator(".owner-section-header");
  const add = header.getByRole("button", { name: "Добавить участника", exact: true, includeHidden: true });
  await expect(add).toHaveText("Добавить");
  expect(await header.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await expect(picker.getByRole("button", { name: "Все подключения", exact: true })).toBeFocused();
  await expect(picker.getByRole("link", { name: "Учётные записи", exact: true })).toHaveAttribute("href", "/admin/connections?tab=accounts");
  await expect(picker.getByRole("link", { name: "Источники API", exact: true })).toHaveAttribute("href", "/admin/connections?tab=api");
  await expect(picker.getByRole("searchbox")).toHaveCount(0);
  await expect(picker.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
  const empty = (await picker.locator(".owner-pool-picker-empty").boundingBox())!;
  const links = (await picker.locator(".owner-pool-picker-links").boundingBox())!;
  expect(empty.x + empty.width / 2).toBeCloseTo(links.x + links.width / 2, 1);
  await page.screenshot({ path: info.outputPath("live-picker-empty.png"), animations: "disabled" });
  const create = picker.getByRole("button", { name: "Новый провайдер", exact: true });
  await create.click();
  await expect(page.locator(".owner-pool-add-dialog")).toHaveCount(0);
  const editor = page.getByRole("dialog", { name: "Добавить источник", exact: true });
  await expect(editor.getByLabel("API-ключ провайдера", { exact: true })).toBeVisible();
  const endpoint = editor.getByLabel("Адрес API", { exact: true });
  await editor.getByRole("radio", { name: "Anthropic", exact: true }).click();
  await expect(endpoint).toHaveValue("https://api.anthropic.com/v1/messages");
  await expect(endpoint).not.toBeEditable();
  await expect(editor).not.toContainText("Протокол подключения");
  await editor.screenshot({ path: info.outputPath("live-source-anthropic.png"), animations: "disabled" });
  await editor.getByRole("radio", { name: "Свой API", exact: true }).click();
  await expect(endpoint).toBeEditable();
  await endpoint.fill("https://api.example.com/v1/messages");
  await endpoint.blur();
  await expect(endpoint).not.toHaveAttribute("aria-invalid");
  await expect(editor).not.toContainText("Протокол подключения");
  await page.keyboard.press("Escape");
  await expect(editor).toBeHidden();
  await expect(create).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(picker).toBeHidden();
  await expect(add).toBeFocused();
});

test("the live source form keeps the Desktop layout and submits through Hosted intake", async ({ page }, info) => {
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/proxies", route => route.fulfill({ json: envelope({ items: [] }) }));
  const endpoint = "https://provider.example.test/v1";
  const label = "Fixture API";
  const secret = "synthetic-provider-key";
  const proxy = "http://127.0.0.1:12345";
  let operation: string | undefined;
  let created = false;
  await page.route("**/api/hosted/v1/admin/connections?view=api", route => route.fulfill({ json: envelope({
    items: created ? [savedSource(source, label, endpoint)] : [], next_after: null,
  }) }));
  await page.route("**/api/hosted/v1/admin/connections/intake", route => {
    const request = route.request();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const draft = request.postDataJSON();
    expect(draft).toEqual({ operation_id: expect.any(String), label, endpoint, declared_models: [], proxied: true,
      verifier_digest: expect.stringMatching(/^[0-9a-f]{64}$/), payload_mac: expect.stringMatching(/^[0-9a-f]{64}$/) });
    operation = draft.operation_id;
    return route.fulfill({ json: envelope({ state: "approved", operation_id: operation }) });
  });
  await page.route("**/api/hosted/v1/transfer/intake/*", route => {
    expect(new URL(route.request().url()).pathname).toMatch(new RegExp(`/intake/${operation}$`));
    expect(route.request().postData()).toBe(`${secret}\n${proxy}`);
    created = true;
    return route.fulfill({ json: envelope({ state: "saved", operation_id: operation, source_id: source }) });
  });

  await page.goto("/admin/connections?tab=api");
  const opener = page.getByRole("button", { name: "Добавить источник", exact: true });
  await opener.press("Enter");
  const editor = page.getByRole("dialog", { name: "Добавить источник", exact: true });
  const name = editor.getByLabel("Имя", { exact: true });
  const address = editor.getByLabel("Адрес API", { exact: true });
  const credential = editor.getByLabel("API-ключ провайдера", { exact: true });
  const submit = editor.getByRole("button", { name: "Добавить источник", exact: true });
  const custom = editor.getByRole("radio", { name: "Свой API", exact: true });
  await expect(name).toBeFocused();
  await expect(editor.getByRole("radiogroup", { name: "Провайдер API" }).getByRole("radio")).toHaveCount(4);
  await expect(editor.getByRole("region", { name: "Свой API" })).toBeVisible();
  await expect(submit).toBeDisabled();
  await custom.press("ArrowRight");
  const openai = editor.getByRole("radio", { name: "OpenAI", exact: true });
  await expect(openai).toBeChecked();
  await expect(openai).toBeFocused();
  await expect(address).toHaveValue("https://api.openai.com/v1");
  await expect(address).not.toBeEditable();
  await expect(editor.getByRole("link", { name: "Получить API-ключ" })).toHaveAttribute("href", "https://platform.openai.com/api-keys");
  await credential.fill(secret);
  await editor.getByRole("button", { name: "Показать API-ключ", exact: true }).click();
  await expect(credential).toHaveAttribute("type", "text");
  await openai.press("End");
  await expect(custom).toBeChecked();
  await expect(credential).toHaveValue("");
  await expect(credential).toHaveAttribute("type", "password");
  await expect(address).toBeEditable();
  const [choices, fields, actions] = await Promise.all([
    editor.getByRole("radiogroup").boundingBox(), name.boundingBox(), submit.boundingBox(),
  ]);
  if (page.viewportSize()!.width <= 640) expect(fields!.y).toBeGreaterThan(choices!.y + choices!.height);
  else expect(fields!.x).toBeGreaterThan(choices!.x + choices!.width);
  expect(actions!.y + actions!.height).toBeLessThanOrEqual(page.viewportSize()!.height);
  expect(await editor.locator(".dialog-body").evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath("live-source-custom.png"), animations: "disabled" });

  await name.fill(label);
  await address.fill(`${endpoint}?bad=value`);
  await credential.fill(secret);
  await expect(address).toHaveAttribute("aria-invalid", "true");
  await expect(submit).toBeDisabled();
  await address.fill(endpoint);
  await editor.getByRole("combobox", { name: "Маршрут", exact: true }).click();
  await editor.getByRole("option", { name: "Указать адрес прокси", exact: true }).click();
  const proxyField = editor.getByLabel("Адрес прокси", { exact: true });
  await expect(proxyField).toHaveAttribute("type", "password");
  await expect(submit).toBeDisabled();
  await proxyField.fill(proxy);
  await expect(submit).toBeEnabled();
  await proxyField.press("Enter");
  await expect(editor).toBeHidden();
  await expect(opener).toBeFocused();
  await expect(page.getByRole("article", { name: label, exact: true })).toBeVisible();
});

test("without API-key intake the same picker opens saved sources but does not offer creation", async ({ page }) => {
  await mountHostedPool(page, { canAddSource: false });
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const picker = await openPicker(page);
  await picker.getByRole("button", { name: "Источники API", exact: true }).click();
  await expect(picker.getByRole("button", { name: "Новый провайдер", exact: true })).toHaveCount(0);
  await picker.getByRole("link", { name: "Источники API", exact: true }).click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=api$/);
  await expect(picker).toBeHidden();
});

test("API intake selects a saved or manual proxy in one route menu", async ({ page }, info) => {
  const endpoint = "http://proxy.example.test:3128";
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/proxies", route => route.fulfill({ json: envelope({
    items: [{ id: rule, endpoint, label: "Тестовый прокси", source_count: 0 }],
  }) }));
  await page.goto("/admin/connections?tab=api");
  const trigger = page.getByRole("button", { name: "Добавить источник", exact: true });
  await Promise.all([
    page.waitForResponse(reply => reply.url().endsWith("/admin/proxies") && reply.ok()),
    trigger.click(),
  ]);
  const editor = page.getByRole("dialog", { name: "Добавить источник", exact: true });
  const route = editor.getByRole("combobox", { name: "Маршрут", exact: true });
  const menu = editor.getByRole("listbox", { name: "Маршрут", exact: true });
  const saved = menu.getByRole("option", { name: `Тестовый прокси ${endpoint}`, exact: true });
  const input = editor.getByLabel("Адрес прокси", { exact: true });
  const save = editor.getByRole("button", { name: "Добавить источник", exact: true });
  await editor.getByLabel("Имя", { exact: true }).fill("Тестовый источник");
  await editor.getByLabel("Адрес API", { exact: true }).fill("https://fixture.example.test/v1");
  await editor.getByLabel("API-ключ провайдера", { exact: true }).fill("synthetic-source-key");
  await route.press("End");
  await expect(menu.getByRole("option", { name: "Напрямую", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(saved).toHaveAttribute("data-active", "true");
  expect(await menu.evaluate(node => {
    const { left, right, top, bottom } = node.getBoundingClientRect();
    return left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight && node.scrollWidth <= node.clientWidth;
  })).toBe(true);
  await route.press("Enter");
  await expect(route).toHaveText("Тестовый прокси");
  await expect(editor.getByRole("combobox")).toHaveCount(1);
  await expect(input).toHaveCount(0);
  await expect(save).toBeEnabled();
  await route.click();
  await expect(saved).toHaveAttribute("aria-selected", "true");
  await page.screenshot({ path: info.outputPath("source-route-menu.png"), animations: "disabled" });

  const manual = menu.getByRole("option", { name: "Указать адрес прокси", exact: true });
  await manual.click();
  await expect(input).toHaveAttribute("type", "password");
  await expect(save).toBeDisabled();
  await input.fill("http://user:synthetic@proxy.example.test:3128");
  await expect(save).toBeEnabled();
  await route.click();
  await manual.click();
  await expect(save).toBeEnabled();
  await route.click();
  await saved.click();
  await route.click();
  await manual.click();
  await expect(input).toHaveValue("");
  await expect(save).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
});

test("the API-only workspace never opens or links to local accounts", async ({ page }, info) => {
  await mountHostedPool(page, { accounts: false });
  const accountReads: string[] = [];
  page.on("request", request => {
    if (new URL(request.url()).pathname.startsWith("/api/hosted/v1/admin/local-accounts")) accountReads.push(request.url());
  });
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.goto("/admin/connections?tab=accounts&other=kept");
  await expect(page).toHaveURL(/\/admin\/connections\?other=kept$/);
  await expect(page.locator(".owner-section-header .relay-tabs button[aria-pressed=true]")).toHaveText("Источники API");
  await expect(page.getByRole("button", { name: "Учётные записи", exact: true })).toHaveCount(0);

  const picker = await openPicker(page);
  await expect(picker.getByRole("button", { name: "Источники API", exact: true })).toBeFocused();
  await expect(picker.getByRole("button", { name: "Учётные записи", exact: true })).toHaveCount(0);
  await expect(picker.getByRole("link", { name: "Учётные записи", exact: true })).toHaveCount(0);
  await picker.screenshot({ path: info.outputPath("api-only-picker.png"), animations: "disabled" });
  await picker.getByRole("link", { name: "Источники API", exact: true }).click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=api$/);
  await expect(picker).toBeHidden();
  expect(accountReads).toEqual([]);
});

test("selection stays below the workspace header in Connections and Pool", async ({ page }) => {
  await mountHostedPool(page);
  const items = Array.from({ length: 12 }, (_, i) => ({
    ...savedAccount(true), id: source.slice(0, -3) + i.toString(16).padStart(3, "0"), label: `Demo ${i}`, in_pool: true,
  }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items, trashed: [] }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.setViewportSize({ width: Math.min(page.viewportSize()!.width, 840), height: 640 });
  for (const path of ["/admin/connections?tab=accounts", "/admin/pools"]) {
    await page.goto(path);
    const boxes = page.locator(".owner-resource-grid .local-account-card").getByRole("checkbox");
    await expect(boxes).toHaveCount(items.length);
    await checkPinnedSelection(boxes, expect);
  }
});

test("shared picker resets an empty status filter without admitting unavailable accounts", async ({ page }, info) => {
  await page.clock.install();
  await mountHostedPool(page);
  const first = { ...savedAccount(true), plan: null, linked_subscriptions: [{ method: "excel_bps", plan: "chatgpt_plus",
    active_until_ms: null, observed_at_ms: Date.now(), access_only_expires_at_ms: null }] };
  const other = { ...savedAccount(false), id: "11234567-89ab-4cde-8abc-0123456789ab", label: "Other account", plan: "free" };
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [first, other] }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const dialog = await openPicker(page);
  await dialog.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await checkPickerHealth(dialog, {
    group: "Состояние", working: /^Рабочие/, all: /^Все/, ready: first.label, other: other.label, selectShown: "Выбрать показанные",
  }, expect);
  await expect(dialog.getByRole("checkbox", { name: other.label, exact: true })).toBeDisabled();
  await expect(dialog.getByRole("navigation").locator("small")).toHaveText("1");
  await dialog.screenshot({ path: info.outputPath("owner-picker-health.png"), animations: "disabled" });
  await dialog.getByRole("searchbox").fill("Plus");
  await expect(dialog.getByRole("checkbox", { name: first.label, exact: true })).toBeChecked();
  await expect(dialog.locator(".pool-picker-option")).toHaveCount(1);
  first.revision = "631beffa-fc56-4403-9ae1-50e150174547";
  await page.clock.fastForward(11_000);
  await expect(dialog.getByRole("checkbox", { name: first.label, exact: true })).not.toBeChecked();
  await expect(dialog.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
});

test("shared picker preserves filtered account choices in the owner workspace", async ({ page }, info) => {
  await mountHostedPool(page);
  const first = savedAccount(true);
  const second = { ...first, id: "11234567-89ab-4cde-8abc-0123456789ab", label: "Other account" };
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [first, second] }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const dialog = await openPicker(page);
  await expect(dialog.getByRole("checkbox", { name: second.label, exact: true })).toBeVisible();
  await dialog.screenshot({ path: info.outputPath("owner-picker.png"), animations: "disabled" });
  await checkPickerSelection(dialog, {
    first: first.label, second: second.label, selectShown: "Выбрать показанные", selected: /^Выбранные/,
  }, expect);
  await page.goto("/admin/connections?tab=accounts");
  await openConnectionFilters(page.locator(".connection-controls"), expect);
  const pool = page.getByRole("combobox", { name: "Пул", exact: true });
  await pool.click();
  await checkConnectionFilter(pool, page.getByRole("listbox", { name: "Пул" }), expect);
});

test("the Accounts tab shows accounts that still need sign-in without allowing admission", async ({ page }) => {
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route =>
    route.fulfill({ json: envelope({ items: [modelRule(false)] }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route => route.fulfill({ json: envelope({ items: [
    savedAccount(false),
  ] }) }));
  const picker = await openPicker(page);
  await picker.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await expect(picker.getByRole("checkbox", { name: "Fixture account", exact: true })).toBeDisabled();
  await expect(picker.getByRole("checkbox", { name: "Выбрать показанные", exact: true })).toBeDisabled();
  await expect(picker.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
  await expect(picker.getByRole("link", { name: "Учётные записи", exact: true })).toHaveCount(0);
  await picker.getByRole("searchbox").fill("missing");
  await expect(picker.getByText("Подключения не найдены", { exact: true })).toBeVisible();
});

test("live account sign-in help uses the available methods and leaves reauthentication locked", async ({ page }, info) => {
  const account = savedAccount(true);
  await useEmbeddedOwner(page);
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [account], sign_in_methods: ["siwc", "excel_bps"] }) }));
  const starts: object[] = [];
  await page.route("**/api/hosted/v1/admin/local-accounts/sign-in", route => {
    starts.push(route.request().postDataJSON());
    return route.fulfill({ status: 503 });
  });
  await page.goto("/admin/connections?tab=accounts");
  const card = page.getByRole("article", { name: account.label, exact: true });
  await expect(card).toBeVisible();
  const opener = page.getByRole("button", { name: "Войти", exact: true });
  await opener.press("Enter");
  const signIn = page.getByRole("dialog", { name: "Войти", exact: true });
  const question = signIn.getByRole("button", { name: "Способы входа", exact: true });
  await expect(signIn.getByRole("radio", { name: "SIWC", exact: true })).toBeFocused();
  const tabs = signIn.locator(".oauth-client-options");
  const last = (await tabs.locator("label").last().boundingBox())!;
  const row = (await tabs.boundingBox())!;
  expect(row.x + row.width - last.x - last.width).toBeCloseTo(4);
  await question.click();
  const help = page.getByRole("dialog", { name: "Способы входа", exact: true });
  await expect(help.locator("dt")).toHaveText(["SIWC", "Excel"]);
  await expect(page.locator("body")).toHaveCSS("overflow", "hidden");
  await help.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect(question).toBeFocused();
  await expect(page.locator("body")).toHaveCSS("overflow", "hidden");
  await signIn.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await signIn.screenshot({ path: info.outputPath("live-sign-in-notes.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(opener).toBeFocused();
  await expect(page.locator("body")).not.toHaveCSS("overflow", "hidden");
  expect(starts).toEqual([]);

  await card.getByRole("button", { name: /^Действия.*Fixture account/ }).click();
  await page.getByRole("menuitem", { name: "Войти заново", exact: true }).click();
  const reauth = page.getByRole("dialog", { name: "Войти заново", exact: true });
  await expect.poll(() => starts).toEqual([{ method: "siwc", target: account.id }]);
  await expect(reauth.getByRole("button", { name: /^Войти через SIWC/ })).toBeEnabled();
  await expect(reauth.getByRole("radio")).toHaveCount(0);
  await expect(reauth.getByRole("button", { name: "Способы входа", exact: true })).toHaveCount(0);
});

test("Excel reauthentication opens once and pasting the return link submits it", async ({ page, context }, info) => {
  await useEmbeddedOwner(page);
  const account = { ...savedAccount(false), method: "excel_bps", label: "Fixture Excel" };
  const root = "**/api/hosted/v1/admin/local-accounts";
  const authUrl = "https://auth.openai.com/api/accounts/authorize?state=fixture-state";
  const callback = "https://bps.openai.com/fixture/auth/callback?code=fixture-code&state=fixture-state";
  const starts: object[] = [];
  const callbacks: object[] = [];
  let status = "pending";
  let canceled = false;
  await mountHostedPool(page);
  await context.route(authUrl, route => route.fulfill({ body: "Provider fixture" }));
  await page.route(root, route => route.fulfill({ json: envelope({ items: [account], sign_in_methods: ["excel_bps"] }) }));
  await page.route(`${root}/sign-in`, route => {
    expect(route.request().headers()["x-relay-client"]).toBe("desktop");
    starts.push(route.request().postDataJSON());
    status = "pending";
    return route.fulfill({ json: envelope({ id: rule, url: authUrl, expires_at_ms: Date.now() + 900_000 }) });
  });
  await page.route(`${root}/sign-in/${rule}`, route => {
    if (route.request().method() === "DELETE") {
      canceled = true;
      return route.fulfill({ status: 204 });
    }
    return route.fulfill({ json: envelope({ status, account_id: account.id }) });
  });
  await page.route(`${root}/sign-in/${rule}/callback`, route => {
    const body = route.request().postDataJSON();
    callbacks.push(body);
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    if (body.url !== callback) return route.fulfill({ status: 400 });
    status = "callback_received";
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/connections?tab=accounts");
  const card = page.getByRole("article", { name: account.label, exact: true });
  const signIn = await checkRequiredSignIn(card, "Войти заново", expect);
  await expect(card.getByRole("button", { name: "Требуется вход: подробности" })).toHaveCount(0);
  const dialog = page.getByRole("dialog", { name: "Войти заново", exact: true });
  const returnLink = dialog.getByLabel("Ссылка после входа", { exact: true });
  const paste = (text: string) => returnLink.evaluate((input, value) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", value);
    input.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData }));
  }, text);
  const finish = dialog.getByRole("button", { name: "Завершить вход", exact: true });
  const reopens = dialog.getByRole("link", { name: /^Открыть вход повторно/ });
  const copy = dialog.getByRole("button", { name: "Копировать ссылку для входа", exact: true });
  const popup = context.waitForEvent("page");
  await signIn.press("Enter");
  const provider = await popup;
  await expect(provider.getByText("Provider fixture")).toBeVisible();
  expect(await provider.evaluate(() => window.opener === null)).toBe(true);
  await provider.close();
  await expect(reopens).toBeVisible();
  await expect(returnLink).toBeFocused();
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /^Войти через Excel/ })).toHaveCount(0);
  await expect(copy).toHaveCount(0);
  await expect(finish).toHaveCount(0);
  expect(starts).toEqual([{ method: "excel_bps", target: account.id }]);
  expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await dialog.screenshot({ path: info.outputPath("excel-return-link.png"), animations: "disabled" });

  const wrongLink = "https://example.test/callback";
  await paste(wrongLink);
  await expect(returnLink).toHaveAttribute("aria-invalid", "true");
  expect(callbacks).toEqual([{ url: wrongLink }]);
  await paste(`  ${callback}  `);
  await expect.poll(() => callbacks).toEqual([{ url: wrongLink }, { url: callback }]);
  await expect(returnLink).toHaveCount(0);
  status = "completed";
  await expect(dialog).toHaveCount(0);

  await page.evaluate(() => {
    const open = window.open;
    window.open = () => { window.open = open; return null; };
  });
  await signIn.click();
  const fallback = dialog.getByRole("link", { name: /^Открыть ссылку/ });
  await expect(fallback).toBeFocused();
  await expect(reopens).toHaveCount(0);
  await expect(copy).toBeVisible();
  const reopened = context.waitForEvent("page");
  await fallback.press("Enter");
  const fallbackTab = await reopened;
  await expect(fallbackTab.getByText("Provider fixture")).toBeVisible();
  await fallbackTab.close();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => canceled).toBe(true);
  await expect(signIn).toBeFocused();
});

test("launcher sign-in waits for the provider link and marks only Relay requests", async ({ page, context }) => {
  const account = { ...savedAccount(false), method: "excel_bps" };
  const authUrl = "https://auth.openai.com/api/accounts/authorize?state=fixture-state";
  const start = hold();
  await page.addInitScript(() => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, externalAccountBrowser: true, locale: "ru" } });
  });
  await mountHostedPool(page);
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({
    items: [account], sign_in_methods: ["excel_bps"],
  }) }));
  await page.route(`${localAccountsPath}/sign-in`, async route => {
    await start.wait;
    await route.fulfill({ json: envelope({ id: rule, url: authUrl, expires_at_ms: Date.now() + 900_000 }) });
  });
  await page.route(`${localAccountsPath}/sign-in/${rule}`, route => route.fulfill({ json: envelope({ status: "pending" }) }));
  await context.route(authUrl, route => route.fulfill({ body: "Provider fixture" }));

  await page.goto("/admin/connections?tab=accounts");
  const requested = page.waitForRequest(request => request.url().endsWith("/local-accounts/sign-in"));
  await page.getByRole("button", { name: "Войти заново", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти заново", exact: true });
  const link = dialog.getByRole("link", { name: /^Открыть ссылку/ });
  try {
    expect((await requested).headers()["x-relay-client"]).toBe("desktop");
    await expect(link).toHaveCount(0);
    expect(context.pages()).toEqual([page]);
  } finally {
    start.release();
  }
  await expect(link).toBeFocused();
  await expect(link).toHaveAttribute("href", authUrl);
  // Chromium follows the link here; the Windows launcher hands it off natively.
  const providerRequest = context.waitForEvent("request", request => request.url() === authUrl);
  const popup = context.waitForEvent("page");
  await link.press("Enter");
  expect((await providerRequest).headers()["x-relay-client"]).toBeUndefined();
  const provider = await popup;
  await expect(provider.getByText("Provider fixture")).toBeVisible();
  await provider.close();
});

async function nativeSignInFixture(page: Page) {
  await page.addInitScript(() => {
    const commands: unknown[] = [];
    const webview = Object.assign(new EventTarget(), { postMessage: (command: unknown) => commands.push(command) });
    const desktopWindow = window as Window & { chrome?: { webview?: typeof webview } };
    desktopWindow.chrome ??= {};
    desktopWindow.chrome.webview = webview;
    Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated: true, externalAccountBrowser: true, nativeAccountSignIn: 1, locale: "ru" },
      nativeSignInFixture: {
        commands,
        reply: (data: unknown) => webview.dispatchEvent(new MessageEvent("message", { data })),
      },
    });
  });
  type Fixture = { commands: { kind: string; id: string; bounds?: object | null }[]; reply(data: unknown): void };
  return {
    commands: (kind: string) => page.evaluate(type => (window as unknown as { nativeSignInFixture: Fixture })
      .nativeSignInFixture.commands.filter(command => command.kind === `account-sign-in-${type}`), kind),
    reply: (status: string, id = rule, url?: string) => page.evaluate(data =>
      (window as unknown as { nativeSignInFixture: Fixture }).nativeSignInFixture.reply(data),
    { kind: "account-sign-in", id, status, url }),
  };
}

test("local imports without a compatible method need sign-in, not an authorization error", async ({ page }) => {
  await useEmbeddedOwner(page);
  await mountHostedPool(page);
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({
    items: [savedAccount(false)], sign_in_methods: ["codex"],
  }) }));
  await page.goto("/admin/connections?tab=accounts");
  const card = page.getByRole("article", { name: "Fixture account" });
  await expect(card.getByRole("status")).toHaveText("Требуется вход");
  await expect(card.locator(".owner-account-quota button")).toHaveCount(0);
});

for (const path of ["/admin/connections?tab=accounts", "/admin/pools"]) {
  for (const embedded of [false, true]) {
    test(`server account reauthentication in ${embedded ? "Embedded" : "Hosted"} on ${path}`, async ({ page }, info) => {
      const native = embedded ? await nativeSignInFixture(page) : undefined;
      await mountHostedPool(page, { serverAccountSupply: true });
      await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
      const now = Date.now();
      const saved = savedAccount(true);
      const account = { ...saved, method: "codex", in_pool: true, expires_at_ms: now + 60_000,
        quota: { ...saved.quota, updatedAtMs: now, availableCreditsMicroUnits: 3_000_000,
          primary: { kind: "primary", observedAtMs: now, resetAtMs: now + 60_000, windowMinutes: 300, availableBasisPoints: 6400 } },
        quota_limit_controls: [{ window: "five_hours", slot: "primary", basisPoints: 7000, confirmedUntilMs: now + 60_000 }] };
      const expired = { ...account, id: rule, label: "Expired", state: "sign_in_required", pool_eligible: false };
      const rejected = { ...account, health: "unhealthy", last_error_code: "upstream_unauthorized", pool_status: "error" };
      let completed = false;
      const starts: object[] = [];
      await page.route(localAccountsPath, route => route.fulfill({ json: envelope({
        items: [completed ? account : rejected, expired], account_connectors: accountConnectorCases[2].catalog,
      }) }));
      await page.route(`${localAccountsPath}/sign-in`, route => {
        starts.push(route.request().postDataJSON());
        return route.fulfill({ json: envelope({ id: rule, connector_id: "openai.codex", native_callback: true,
          url: "https://auth.openai.com/oauth/authorize?state=fixture", expires_at_ms: now + 600_000 }) });
      });
      await page.route(`${localAccountsPath}/sign-in/${rule}`, route => route.fulfill({ json: envelope(
        completed ? { status: "completed", account_id: account.id } : { status: "pending" }) }));
      await page.goto(path);
      const card = page.getByRole("article", { name: account.label, exact: true });
      await expect(page.locator("[data-desktop-pane]")).toHaveCount(embedded ? 1 : 0);
      for (const item of [card, page.getByRole("article", { name: expired.label, exact: true })]) {
        if (embedded) await checkRequiredSignIn(item, "Войти заново", expect);
        else {
          await expect(item.getByRole("status")).toHaveText("Ошибка авторизации");
          await expect(item.getByRole("status")).toHaveAttribute("data-state", "requires_reauth");
          await expect(item.locator(".owner-account-quota button")).toHaveCount(0);
        }
        await expect(item.locator(".owner-quota-meter, .owner-provider-credits, .owner-account-token")).toHaveCount(0);
      }
      const area = card.locator(".owner-account-quota");
      const message = area.getByRole(embedded ? "button" : "status");
      const box = (await area.boundingBox())!, content = (await message.boundingBox())!;
      expect(Math.abs(content.y + content.height / 2 - box.y - box.height / 2)).toBeLessThan(2);
      expect(content.width).toBeLessThanOrEqual(box.width);
      if (embedded) expect(content.height).toBeGreaterThanOrEqual(44);
      await card.screenshot({ path: info.outputPath("reauth-card.png"), animations: "disabled" });
      await card.getByRole("button", { name: /^Действия.*Fixture account/ }).click();
      await expect(page.getByRole("menu")).toBeVisible();
      await expect(page.getByRole("menuitem", { name: "Войти заново", exact: true })).toHaveCount(0);
      if (!embedded) await expect(page.getByRole("button", { name: /^Войти/ })).toHaveCount(0);
      await page.keyboard.press("Escape");
      expect(starts).toEqual([]);
      if (!native) return;
      await card.getByRole("button", { name: "Войти заново", exact: true }).press("Enter");
      await expect.poll(() => native.commands("open")).toMatchObject([{ id: rule, method: "codex" }]);
      expect(starts).toEqual([{ connector_id: "openai.codex", target: account.id }]);
      completed = true;
      await expect(page.getByRole("dialog")).toHaveCount(0);
      await expect(card.getByRole("meter")).toBeVisible();
      await expect(card.getByRole("button", { name: "Войти заново", exact: true })).toHaveCount(0);
      await checkRequiredSignIn(page.getByRole("article", { name: expired.label }), "Войти заново", expect);
    });
  }
}

for (const [method, label] of [["codex", "Codex"], ["siwc", "SIWC"], ["excel_bps", "Excel"]] as const) {
  test(`launcher uses the private pane and completes ${label} on the server`, async ({ page, context }, info) => {
    const native = await nativeSignInFixture(page);
    const authUrl = `https://auth.openai.com${method === "codex" ? "/oauth/authorize" : "/api/accounts/authorize"}?state=fixture`;
    const returnUrl = "https://callback.example.test/auth/callback?state=fixture&code=synthetic";
    let status = "pending";
    const starts: object[] = [];
    const callbacks: object[] = [];
    const notes: object[] = [];
    const emailLink = "https://mail.example.test/order/123";
    await mountHostedPool(page);
    await page.route(`${localAccountsPath}/${source}/notes`, route => {
      expect(route.request().method()).toBe("PATCH");
      notes.push(route.request().postDataJSON());
      return route.fulfill({ status: 204 });
    });
    await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [], sign_in_methods: ["codex", "siwc", "excel_bps"] }) }));
    await page.route(`${localAccountsPath}/sign-in`, route => {
      starts.push(route.request().postDataJSON());
      return route.fulfill({ json: envelope({ id: rule, url: authUrl, expires_at_ms: Date.now() + 600_000, native_callback: true }) });
    });
    await page.route(`${localAccountsPath}/sign-in/${rule}`, route => route.fulfill({ json: envelope({ status, account_id: source }) }));
    await page.route(`${localAccountsPath}/sign-in/${rule}/callback`, route => {
      expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
      callbacks.push(route.request().postDataJSON());
      status = "callback_received";
      return route.fulfill({ status: 204 });
    });
    await page.goto("/admin/connections?tab=accounts");
    await page.getByRole("button", { name: "Войти", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
    await dialog.getByText(label, { exact: true }).click();
    await expect(dialog.getByRole("timer")).toHaveCount(0);
    expect(starts).toEqual([]);
    const open = dialog.getByRole("button", { name: `Войти через ${label}`, exact: true });
    if (method === "siwc") {
      await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
      const link = dialog.getByLabel("Ссылка почты", { exact: true });
      await link.fill(emailLink);
      await checkNotesAcrossSignInPage(dialog, open, expect);
      await expect(link).toHaveValue(emailLink);
      await expect(dialog.locator(".account-login-fields")).toHaveCount(1);
    } else await open.click();
    const pane = dialog.getByRole("region", { name: "Страница входа", exact: true });
    await expect(pane).toBeVisible();
    await expect.poll(() => native.commands("open")).toMatchObject([{ id: rule, method, url: authUrl }]);
    expect(starts).toEqual([{ method }]);
    expect(context.pages()).toEqual([page]);
    await expect(dialog.getByLabel("Ссылка после входа")).toHaveCount(0);
    expect(await dialog.evaluate(el => {
      const leftColumn = el.querySelector(".oauth-waiting")!;
      const controls = leftColumn.getBoundingClientRect();
      const page = el.querySelector(".oauth-page-slot")!.getBoundingClientRect();
      const methods = el.querySelector(".oauth-client-choice")!.getBoundingClientRect();
      const timer = el.querySelector("[role=timer]")!.getBoundingClientRect();
      return leftColumn.scrollWidth <= leftColumn.clientWidth + 1 && methods.bottom < timer.top
        && page.height >= 130 && (innerWidth > 700 ? controls.right < page.left : controls.bottom <= page.top);
    })).toBe(true);
    if (method === "codex") {
      await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
      await dialog.screenshot({ path: info.outputPath("native-sign-in-layout.png"), animations: "disabled" });
      await dialog.getByRole("button", { name: "Способы входа", exact: true }).click();
      await expect.poll(async () => (await native.commands("place")).at(-1)?.bounds).toBeNull();
      const help = page.getByRole("dialog", { name: "Способы входа", exact: true });
      await help.getByRole("button", { name: "Закрыть", exact: true }).click();
      await expect.poll(async () => (await native.commands("place")).at(-1)?.bounds).toMatchObject({ width: expect.any(Number) });
    }
    await native.reply("ready");
    await dialog.getByRole("button", { name: "Перейти к форме", exact: true }).click();
    await expect.poll(() => native.commands("focus")).toHaveLength(1);
    await native.reply("callback", source, returnUrl);
    expect(callbacks).toEqual([]);
    await native.reply("callback", rule, returnUrl);
    await native.reply("callback", rule, returnUrl);
    await expect.poll(() => callbacks).toEqual([{ url: returnUrl }]);
    await expect.poll(() => native.commands("close")).toHaveLength(1);
    await expect(pane).toHaveCount(0);
    expect(notes).toEqual([]);
    status = "completed";
    await expect(dialog).toHaveCount(0);
    expect(notes).toEqual(method === "siwc" ? [{ emailLink }] : []);
  });
}

test("launcher reauthentication keeps its method and cancels after the browser fallback", async ({ page, context }) => {
  const native = await nativeSignInFixture(page);
  const account = { ...savedAccount(false), method: "excel_bps" };
  const authUrl = "https://auth.openai.com/api/accounts/authorize?state=fixture";
  let canceled = false;
  let callbacks = 0;
  await mountHostedPool(page);
  await context.route(authUrl, route => route.fulfill({ body: "Provider fixture" }));
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items: [account], sign_in_methods: ["codex", "siwc", "excel_bps"] }) }));
  await page.route(`${localAccountsPath}/sign-in`, route => {
    expect(route.request().postDataJSON()).toEqual({ method: "excel_bps", target: account.id });
    return route.fulfill({ json: envelope({ id: rule, url: authUrl, expires_at_ms: Date.now() + 600_000, native_callback: true }) });
  });
  await page.route(`${localAccountsPath}/sign-in/${rule}`, route => {
    if (route.request().method() !== "DELETE") return route.fulfill({ json: envelope({ status: "pending" }) });
    canceled = true;
    return route.fulfill({ status: 204 });
  });
  await page.route(`${localAccountsPath}/sign-in/${rule}/callback`, route => {
    callbacks++;
    return route.fulfill({ status: 400 });
  });
  await page.goto("/admin/connections?tab=accounts");
  await page.getByRole("button", { name: "Войти заново", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти заново", exact: true });
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await expect.poll(() => native.commands("open")).toHaveLength(1);
  await native.reply("failed");
  await expect(dialog.getByRole("alert")).toContainText("Не удалось открыть форму");
  const popup = context.waitForEvent("page");
  await dialog.getByRole("link", { name: "Открыть в браузере", exact: true }).click();
  const browser = await popup;
  await expect(browser.getByText("Provider fixture")).toBeVisible();
  await browser.close();
  await expect(dialog.getByLabel("Ссылка после входа", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect.poll(() => canceled).toBe(true);
  await expect.poll(() => native.commands("close")).toHaveLength(1);
  await native.reply("callback", rule, "https://callback.example.test/?code=late");
  await expect(dialog).toHaveCount(0);
  expect(callbacks).toBe(0);
});

test("the account card and pool picker edit the same membership", async ({ page }, info) => {
  const account = { ...savedAccount(true), rules_revision: crypto.randomUUID() };
  const model = "gpt-local-fixture";
  const changes: boolean[] = [];
  const operations = new Set<string>();
  const receipts: string[] = [];
  const access = { enabled: true, revision: source };
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [account], trashed: [], sign_in_methods: ["siwc"] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: access.revision, has_custom_order: false, items: account.in_pool
      ? [{ model, publisher: "openai", local: { model, members: 1, enabled: access.enabled, only: true },
        reference: { kind: "catalog", rates: { input: "2.500000000000", output: "0.000000000000" } } }] : [],
  }) }));
  await page.route(`${localAccountsPath}/model-access`, () => { throw new Error("Admission must not change access"); });
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: source, discounts: {}, accounts: route.request().url().includes("?model=") ? [{
      id: account.id, label: account.label, subscription: "plus", available: true, discount_bps: null, rates: {},
      supply_configured: false, supply_block: "private_only",
    }] : [],
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts/membership", async route => {
    const request = route.request();
    const change = request.postDataJSON();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(change).toEqual({ accounts: [{ id: account.id, revision: account.revision, rules_revision: account.rules_revision }],
      operation_id: expect.any(String), in_pool: !account.in_pool });
    expect(operations.has(change.operation_id)).toBe(false);
    operations.add(change.operation_id);
    account.rules_revision = crypto.randomUUID();
    account.in_pool = change.in_pool;
    changes.push(account.in_pool);
    if (changes.length === 1) return route.abort("failed");
    return route.fulfill({ status: 204 });
  });
  await page.route(`${localAccountsPath}/operations/*`, route => {
    const operation_id = route.request().url().split("/").at(-1)!;
    expect(route.request().method()).toBe("GET");
    expect(operations.has(operation_id)).toBe(true);
    receipts.push(operation_id);
    return route.fulfill({ json: envelope({ operation_id, status: receipts.length === 1 ? "pending" : "applied" }) });
  });
  await page.goto("/admin/connections?tab=accounts");
  const card = page.getByRole("article", { name: account.label, exact: true });
  const trigger = card.getByRole("button", { name: /^Действия.*Fixture account/ });
  await trigger.press("ArrowDown");
  const menu = page.getByRole("menu", { name: /^Действия.*Fixture account/ });
  await expect(menu.getByRole("menuitem")).toHaveText([
    "Заметки", "Прокси: Напрямую", "Экспорт", "Отключить", "В корзину",
  ]);
  await expect(menu.getByRole("menuitem").first()).toBeFocused();
  await page.screenshot({ path: info.outputPath("live-account-menu.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  const footer = card.locator("footer");
  const add = footer.getByRole("button", { name: "Добавить в пул", exact: true });
  const refresh = footer.getByRole("button", { name: "Обновить", exact: true });
  await expect(refresh).toBeEnabled();
  expect((await add.boundingBox())!.x).toBeLessThan((await refresh.boundingBox())!.x);
  await card.screenshot({ path: info.outputPath("live-account-card.png"), animations: "disabled" });
  await add.click();
  await expect(card).toHaveAttribute("data-in-pool", "true");

  await page.goto("/admin/pools");
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await card.getByRole("button", { name: "Убрать из пула", exact: true }).click();
  await expect(card).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Участники", exact: true })).toBeFocused();
  const models = page.getByRole("button", { name: "Правила моделей", exact: true });
  await models.click();
  await expect(page.getByText("В пуле пока нет моделей", { exact: true })).toBeVisible();

  const picker = await openPicker(page);
  await picker.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await picker.getByRole("checkbox", { name: account.label, exact: true }).check();
  await picker.getByRole("button", { name: "Добавить в пул", exact: true }).click();
  await expect(picker).toBeHidden();
  await expect(card).toHaveAttribute("data-in-pool", "true");
  await models.click();
  const row = page.locator(`tr[data-model-id="${model}"]`);
  const open = row.getByRole("button", { name: `Настроить ${model}`, exact: true });
  const requests = row.getByRole("switch", { name: `Доступ: ${model}`, exact: true });
  const detail = page.getByRole("region", { name: model, exact: true });
  await expect(row.locator(".owner-catalog-state")).toHaveCount(0);
  await expect(row.locator(".owner-catalog-reference")).toHaveText(["Справочная цена: $2,5", "Справочная цена: $0"]);
  await expect(row.locator('[data-component="cached"]')).toHaveCount(0);
  await row.locator(".owner-catalog-reference").first().hover();
  await expect(page.getByRole("tooltip")).toHaveText("Справочная цена");
  await expect(row).not.toContainText("Подключить API");
  await expect(requests).not.toBeChecked();
  await expect(detail).toHaveCount(0);
  await page.reload();
  await expect(requests).toBeVisible();
  await expect(requests).not.toBeChecked();
  await row.screenshot({ path: info.outputPath("local-pool-model.png"), animations: "disabled" });
  await open.click();
  await expect(detail.getByRole("heading", { name: "Источники 1", exact: true })).toBeVisible();
  await expect(detail.getByText(account.label, { exact: true })).toBeVisible();
  await expect(detail.getByRole("alert")).toHaveCount(0);
  await expect(detail.getByRole("switch")).toHaveCount(0);
  await expect(detail.getByRole("columnheader", { name: "Справочная цена" })).toBeVisible();
  await expect(detail.locator('.owner-current-rates [data-component="cached"] td')).toHaveText("—");
  await expect(detail.locator(".owner-catalog-state")).toHaveCount(0);
  await expect(detail.getByRole("tab", { name: "Цены" })).toHaveCount(0);
  await detail.getByRole("button", { name: "Все модели", exact: true }).click();
  await expect(open).toBeFocused();
  expect(changes).toEqual([true, false, true]);
  const [first] = operations;
  expect(receipts).toEqual([first, first]);
});

const accountSelection = "Действия с выбранными подключениями";
const selectAllAccounts = "Выбрать все показанные подключения";

test("selected Excel account without sign-in can be moved to trash and restored", async ({ page }) => {
  const account = { ...savedAccount(false), method: "excel_bps", label: "Fixture Excel" };
  const trashEntry = { id: account.id, label: account.label, trash_id: rule, trashed_at_ms: Date.now() };
  let trashed = false;
  const writes: string[] = [];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/connections?view=trash", route =>
    route.fulfill({ json: envelope({ items: [], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route => route.fulfill({ json: envelope({
    items: trashed ? [] : [account], trashed: trashed ? [trashEntry] : [], sign_in_methods: ["excel_bps", "siwc"],
  }) }));
  await page.route(`**/api/hosted/v1/admin/local-accounts/${account.id}/disposition`, route => {
    const request = route.request();
    const action = request.postDataJSON();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(action).toEqual({ operation_id: expect.any(String),
      ...(trashed ? { action: "restore", trash_id: rule } : { action: "trash", revision: account.revision }) });
    writes.push(action.action);
    trashed = !trashed;
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/connections?tab=accounts");
  const card = page.getByRole("article", { name: account.label, exact: true });
  await card.getByRole("checkbox").check();
  await expect(card.getByRole("status")).toHaveText("Требуется вход");
  await expect(card.locator(".owner-account-quota button")).toHaveCount(0);
  const actions = page.getByRole("group", { name: accountSelection });
  const exportButton = actions.getByRole("button", { name: "Экспорт", exact: true });
  const trash = actions.getByRole("button", { name: "В корзину", exact: true });
  await expect(actions.getByRole("button", { name: /пул/ })).toHaveCount(0);
  await expect(exportButton).toBeDisabled();
  await expect(exportButton).toHaveAccessibleDescription("Среди выбранных нет аккаунтов SIWC, доступных для экспорта.");
  await expect(trash).toBeEnabled();
  await exportButton.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(writes).toEqual([]);

  await trash.press("Enter");
  await expect(card).toHaveCount(0);
  await expect(page.getByRole("searchbox", { name: "Поиск подключений" })).toBeFocused();
  await page.getByRole("button", { name: "Корзина", exact: true }).click();
  await card.getByRole("button", { name: "Восстановить", exact: true }).click();
  await expect(card).toHaveCount(0);
  await page.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await expect(card.getByRole("status")).toHaveText("Требуется вход");
  await expect(card.locator(".owner-account-quota button")).toHaveCount(0);
  await expect(card.getByRole("checkbox")).not.toBeChecked();
  expect(writes).toEqual(["trash", "restore"]);
});

test("mixed account selection keeps Desktop action order and targets only eligible cards", async ({ page }, info) => {
  const inPool = { ...savedAccount(true), card_id: rule, in_pool: true, methods: ["siwc", "excel_bps"] };
  const outside = { ...savedAccount(true), id: source.replace(/b$/, "c"), label: "Fixture ready Excel",
    method: "excel_bps", exportable: false };
  const unverified = { ...savedAccount(false), id: source.replace(/b$/, "d"), label: "Fixture Excel without sign-in",
    method: "excel_bps" };
  const changes: boolean[] = [];
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/local-accounts", route => route.fulfill({ json: envelope({
    items: [inPool, outside, unverified], trashed: [], sign_in_methods: ["siwc", "excel_bps"],
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts/membership", route => {
    const request = route.request();
    const target = changes.length === 0 ? inPool : outside;
    const next = !target.in_pool;
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.postDataJSON()).toEqual({ accounts: [{ id: target.id, revision: target.revision }], in_pool: next });
    target.in_pool = next;
    changes.push(next);
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/connections?tab=accounts");
  const controls = page.locator(".owner-connection-controls");
  const selectionToggle = controls.getByRole("checkbox", { name: selectAllAccounts, exact: true });
  const grid = page.locator(".owner-resource-grid");
  await expect(grid.getByRole("article")).toHaveCount(3);
  const top = await grid.evaluate(el => (el as HTMLElement).offsetTop);
  await selectionToggle.check();
  const actions = controls.getByRole("group", { name: accountSelection });
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 3");
  expect(await actions.getByRole("button").evaluateAll(buttons => buttons.map(button => button.getAttribute("aria-label")))).toEqual([
    "Добавить в пул", "Убрать из пула", "Экспорт", "В корзину", "Снять выделение",
  ]);
  expect(await grid.evaluate(el => (el as HTMLElement).offsetTop)).toBe(top);
  expect(await actions.evaluate(el => {
    const bounds = el.closest(".owner-connection-controls")!.getBoundingClientRect();
    const buttons = [...el.querySelectorAll("button")].map(button => button.getBoundingClientRect());
    return buttons.every(rect => rect.left >= bounds.left && rect.right <= bounds.right
      && rect.top === buttons[0]!.top && rect.top >= bounds.top && rect.bottom <= bounds.bottom);
  })).toBe(true);
  await page.mouse.move(0, 0);
  await controls.screenshot({ path: info.outputPath("hosted-account-selection.png"), animations: "disabled" });

  const exportButton = actions.getByRole("button", { name: "Экспорт", exact: true });
  await exportButton.click();
  const dialog = page.getByRole("dialog", { name: "Экспорт аккаунтов" });
  await expect(dialog.getByRole("group")).toHaveCount(1);
  await expect(dialog.getByRole("group", { name: inPool.label, exact: true }).getByRole("checkbox")).toBeChecked();
  await page.keyboard.press("Escape");
  await expect(exportButton).toBeFocused();
  expect(changes).toEqual([]);

  const card = (label: string) => grid.getByRole("article", { name: label, exact: true });
  await actions.getByRole("button", { name: "Убрать из пула", exact: true }).click();
  await expect(card(inPool.label)).toHaveAttribute("data-in-pool", "false");
  await expect(card(inPool.label).getByRole("checkbox")).not.toBeChecked();
  await expect(card(outside.label).getByRole("checkbox")).toBeChecked();
  await expect(card(unverified.label).getByRole("checkbox")).toBeChecked();
  await expect(actions.getByRole("button", { name: "Снять выделение", exact: true })).toBeFocused();
  await actions.getByRole("button", { name: "Добавить в пул", exact: true }).click();
  await expect(card(outside.label)).toHaveAttribute("data-in-pool", "true");
  await expect(card(outside.label).getByRole("checkbox")).not.toBeChecked();
  await expect(card(unverified.label).getByRole("checkbox")).toBeChecked();
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 1");
  expect(changes).toEqual([false, true]);
});

test("bulk account trash keeps the unprocessed selection after a partial failure", async ({ page }) => {
  const accounts = [
    { ...savedAccount(true), label: "Fixture first", card_id: rule, methods: ["siwc", "excel_bps"],
      trash_revision: source.replace(/b$/, "e") },
    { ...savedAccount(false), id: source.replace(/b$/, "c"), label: "Fixture busy" },
    { ...savedAccount(false), id: source.replace(/b$/, "d"), label: "Fixture last" },
  ];
  const writes: string[] = [];
  const trashed = new Set<string>();
  let reads = 0;
  let busy = true;
  let release!: () => void;
  const firstReply = new Promise<void>(resolve => { release = resolve; });
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/local-accounts", route => {
    reads++;
    return route.fulfill({ json: envelope({ items: accounts.filter(account => !trashed.has(account.id)), trashed: [] }) });
  });
  await page.route("**/api/hosted/v1/admin/local-accounts/*/disposition", async route => {
    const request = route.request();
    const id = new URL(request.url()).pathname.split("/").at(-2)!;
    const account = accounts.find(account => account.id === id)!;
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const revision = "trash_revision" in account ? account.trash_revision : account.revision;
    expect(request.postDataJSON()).toEqual({ action: "trash", revision, operation_id: expect.any(String) });
    writes.push(id);
    if (id === accounts[0]!.id) await firstReply;
    if (id === accounts[1]!.id && busy) return route.fulfill({ status: 409, json: { error: { code: "local_account_busy" } } });
    trashed.add(id);
    return route.fulfill({ status: 204 });
  });
  await page.goto("/admin/connections?tab=accounts");
  const controls = page.locator(".owner-connection-controls");
  await controls.getByRole("checkbox", { name: selectAllAccounts, exact: true }).check();
  const actions = controls.getByRole("group", { name: accountSelection });
  const trash = actions.getByRole("button", { name: "В корзину", exact: true });
  const before = reads;
  try {
    await trash.press("Enter");
    await expect.poll(() => writes).toEqual([accounts[0]!.id]);
    await expect(trash).toBeDisabled();
    await expect(actions.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
    await expect(actions.getByRole("button", { name: "Экспорт", exact: true })).toBeDisabled();
    await trash.press("Enter");
    expect(writes).toEqual([accounts[0]!.id]);
    expect(reads).toBe(before);
  } finally {
    release();
  }
  await expect(page.locator(".global-feedback.error")).toHaveText("Применено частично");
  const card = (label: string) => page.getByRole("article", { name: label, exact: true });
  await expect(card(accounts[0]!.label)).toHaveCount(0);
  await expect(card(accounts[1]!.label).getByRole("checkbox")).toBeChecked();
  await expect(card(accounts[2]!.label).getByRole("checkbox")).toBeChecked();
  await expect(controls.getByRole("status")).toHaveText("Выбрано: 2");
  await expect(trash).toBeFocused();
  await expect(trash).toBeEnabled();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  const problem = page.getByRole("dialog", { name: "Часть изменений уже применена" });
  await expect(problem.getByRole("alert")).toContainText("Аккаунт занят. Попробуйте чуть позже.");
  await page.keyboard.press("Escape");
  expect(writes).toEqual([accounts[0]!.id, accounts[1]!.id]);
  expect(reads).toBe(before + 1);
  busy = false;
  await trash.press("Enter");
  await expect(controls.getByRole("searchbox")).toBeFocused();
  await expect(page.getByRole("article")).toHaveCount(0);
  expect(writes).toEqual([accounts[0]!.id, accounts[1]!.id, accounts[1]!.id, accounts[2]!.id]);
  expect(reads).toBe(before + 2);
});

test("the account estimates choice survives connection tabs, the pool and reloads", async ({ page }) => {
  const account = { ...savedAccount(true), in_pool: true };
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [account], trashed: [], sign_in_methods: ["siwc"] }) }));
  await page.goto("/admin/connections");

  const card = page.getByRole("article", { name: account.label, exact: true });
  const toggle = page.getByRole("button", { name: "Показать расчёты аккаунтов", exact: true });
  const estimates = card.locator(".owner-account-values");
  async function expectEstimates(visible: boolean) {
    await expect(card).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-pressed", String(visible));
    if (visible) await expect(estimates).toBeVisible();
    else await expect(estimates).toHaveCount(0);
  }
  await expectEstimates(true);
  await checkAccountIcons(page, expect);
  await toggle.click();
  await expectEstimates(false);
  await page.getByRole("button", { name: "Источники API", exact: true }).click();
  await page.getByRole("button", { name: "Учётные записи", exact: true }).click();
  await expectEstimates(false);
  await page.reload();
  await expectEstimates(false);
  await openOwnerSection(page, "Пул");
  await expect(page).toHaveURL(/\/admin\/pools$/);
  await expectEstimates(false);
  await toggle.click();
  await page.reload();
  await expectEstimates(true);
  await openOwnerSection(page, "Подключения");
  await expect(page).toHaveURL(/\/admin\/connections$/);
  await expectEstimates(true);
});

test("the source spending choice is remembered in both API sources and the source-only pool", async ({ page }) => {
  const apiSource = savedSource(source, "Fixture source", "https://api.example.com/v1", ["fixture-model"]);
  apiSource.serving.in_pool = true;
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: [apiSource], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route =>
    route.fulfill({ json: envelope({ items: [modelRule(true)] }) }));
  await page.route(`**/api/hosted/v1/admin/connections/${source}/purchase-limit`, route => route.fulfill({ json: envelope({
    source_id: source, revision: "0", month_utc: "2026-12-01", limit_micro_usd: null, unpriced: false,
    accounted_micro_usd: "1000000", outstanding_micro_usd: "0", remaining_micro_usd: null,
  }) }));
  await page.goto("/admin/connections?tab=api");

  const toggle = page.getByRole("button", { name: "Расходы источников", exact: true });
  const costs = page.getByRole("article", { name: apiSource.label, exact: true }).locator(".owner-source-costs");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(costs.locator("dd")).toHaveText(["—", /1,00\sUSD/]);
  await toggle.click();
  await page.reload();
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await expect(costs).toHaveCount(0);

  await page.goto("/admin/pools");
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await expect(costs).toHaveCount(0);
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(costs.locator("time")).toBeVisible();
  await page.goto("/admin/connections?tab=api");
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(costs.locator("dd")).toHaveText(["—", /1,00\sUSD/]);
});

test("saved sources beyond the first page are searchable before any model is verified", async ({ page }, info) => {
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [] }) }));
  const first = Array.from({ length: 32 }, (_, index) => savedSource(
    `${source.slice(0, -4)}${String(index).padStart(4, "0")}`, `API ${index}`, "https://api.example.com/v1",
  ));
  const backup = savedSource(source, "Backup source", "https://backup.example.com/v1");
  const cursor = first.at(-1)!.id;
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: first, next_after: cursor }) }));
  await page.route(`**/api/hosted/v1/admin/connections?view=api&after=${cursor}`, route =>
    route.fulfill({ json: envelope({ items: [backup], next_after: null }) }));
  const picker = await openPicker(page);
  const search = picker.getByRole("searchbox");
  await search.fill("BACKUP.EXAMPLE.COM");
  const row = picker.locator(".pool-picker-option");
  await expect(row).toHaveCount(1);
  await expect(row.getByText(backup.endpoint, { exact: true })).toBeVisible();
  await expect(row.getByRole("checkbox", { name: backup.label, exact: true })).toBeDisabled();
  await expect(picker.getByRole("checkbox", { name: "Выбрать показанные", exact: true })).toBeDisabled();
  await expect(picker.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
  await expect(picker.getByRole("link")).toHaveCount(0);
  await picker.screenshot({ path: info.outputPath("live-picker-saved-source.png"), animations: "disabled" });
});

test("the shared live picker admits the selected verified model through the server command", async ({ page }, info) => {
  let admitted = false;
  await mountHostedPool(page);
  const backup = savedSource(source, "Fixture source", "https://fixture.example.com/v1", ["fixture-model"]);
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: [backup], next_after: null }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [modelRule(admitted)] }) }));
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), has_custom_order: false, items: [{ model: "fixture-model", publisher: "openai" }],
  }) }));
  await page.route(`**/api/hosted/v1/admin/pools/model-rules/${rule}`, route => {
    const request = route.request();
    const command = request.postDataJSON();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ action: "admit", expected_revision: "0", operation_id: expect.any(String) });
    admitted = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/pools?tab=models");
  const catalogSearch = page.getByRole("searchbox", { name: "Найти модель", exact: true });
  await expect(page.getByText("В пуле пока нет моделей", { exact: true })).toBeVisible();
  await expect(catalogSearch).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("empty-pool-models.png"), animations: "disabled" });
  const picker = await openPicker(page);
  const search = picker.getByRole("searchbox", { name: "Поиск сохранённых подключений" });
  await expect(search).toBeFocused();
  await expect(picker.getByRole("button", { name: "Добавить в пул", exact: true })).toBeDisabled();
  await search.fill("missing");
  await expect(picker.getByText("Подключения не найдены")).toBeVisible();
  await expect(search).toBeVisible();
  await search.fill("FIXTURE-MODEL");
  const model = picker.getByRole("checkbox", { name: "Fixture source fixture-model", exact: true });
  await model.check();
  await expect(picker.getByText(backup.endpoint, { exact: true })).toBeVisible();
  await picker.getByRole("button", { name: /^Выбранные/ }).click();
  await expect(model).toBeChecked();
  await expect(picker.getByRole("button", { name: "Выбранные 1", exact: true })).toBeVisible();
  await page.screenshot({ path: info.outputPath("live-picker-selected.png"), animations: "disabled" });
  await picker.getByRole("button", { name: "Добавить в пул", exact: true }).click();
  await expect(picker).toBeHidden();
  await expect(page.getByRole("article", { name: "Fixture source", exact: true })).toHaveAttribute("data-in-pool", "true");
  await page.getByRole("button", { name: "Правила моделей", exact: true }).click();
  await expect(catalogSearch).toHaveCount(0);
  await modelGroups(page).click();
  await expect(catalogSearch).toBeEnabled();
  await page.getByRole("button", { name: "Настроить fixture-model", exact: true }).click();
  const detail = page.getByRole("region", { name: "fixture-model", exact: true });
  await expect(detail.getByText("Источников в пуле: 1", { exact: true })).toBeVisible();
  await expect(detail.getByRole("tab")).toHaveCount(0);
  await expect(detail.locator(".owner-catalog-panel")).toBeVisible();
  await expect(detail.getByText("Опубликовано", { exact: true })).toHaveCount(0);
});

test("bulk selection skips unavailable sources and retries only the unconfirmed and remaining admissions", async ({ page }) => {
  await mountHostedPool(page);
  const base = modelRule(false);
  const rules = [base, { ...base, model: "fixture-second", id: "b19e516a-9a68-4e90-a2d5-01ca6fc31880" },
    { ...base, model: "fixture-third", id: "c19e516a-9a68-4e90-a2d5-01ca6fc31880",
      source_id: "d19e516a-9a68-4e90-a2d5-01ca6fc31880", source: "Third source" }];
  const [first, second, third] = rules.map(item => item.id);
  const backup = savedSource("11234567-89ab-4cde-8abc-0123456789ab", "Unchecked API", "https://backup.example.com/v1");
  await page.route("**/api/hosted/v1/admin/connections?view=api", route =>
    route.fulfill({ json: envelope({ items: [backup], next_after: null }) }));
  const admitted = new Set<string>();
  const attempts: { id: string; command: unknown }[] = [];
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({
    items: rules.map(item => {
      const inPool = admitted.has(item.id);
      return { ...item, admitted: inPool, revision: inPool ? "1" : "0", serving: { ...item.serving, in_pool: admitted.size > 0 } };
    }),
  }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules/*", route => {
    const request = route.request();
    const id = new URL(request.url()).pathname.split("/").at(-1)!;
    const command = request.postDataJSON();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ action: "admit", expected_revision: "0", operation_id: expect.any(String) });
    attempts.push({ id, command });
    const loseReply = id === second && !admitted.has(id);
    admitted.add(id);
    return loseReply ? route.abort("failed") : route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  const picker = await openPicker(page);
  const search = picker.getByRole("searchbox");
  const selectShown = picker.getByRole("checkbox", { name: "Выбрать показанные", exact: true });
  const add = picker.getByRole("button", { name: "Добавить в пул", exact: true });
  const retry = picker.getByRole("button", { name: "Повторить", exact: true });
  const blocked = picker.getByRole("checkbox", { name: backup.label, exact: true });
  await expect(blocked).toBeDisabled();
  await search.fill("fixture-second");
  await expect(picker.getByRole("checkbox", { name: "Fixture source Моделей: 2" })).toBeVisible();
  await selectShown.check();
  await search.clear();
  await expect(selectShown).toHaveJSProperty("indeterminate", true);
  await selectShown.check();
  await expect(blocked).not.toBeChecked();
  await picker.getByRole("button", { name: "Выбранные 2", exact: true }).click();
  await expect(blocked).toHaveCount(0);
  await add.click();
  await expect(retry).toBeEnabled();
  await expect(add).toBeDisabled();
  expect(attempts.map(attempt => attempt.id)).toEqual([first, second]);
  await retry.click();
  await expect(picker).toBeHidden();
  expect(attempts.map(attempt => attempt.id)).toEqual([first, second, second, third]);
  expect(attempts[2]).toEqual(attempts[1]);
});

test("tariff forecast follows the selected model and source and never invents missing revenue", async ({ page }) => {
  await mountWorkerOverview(page);
  const prices = { input: "3.000000000000", cached: "0.400000000000", output: "5.000000000000" };
  const base = { ...modelRule(true), purchase: prices, wire: "responses",
    supplier_price: { percent: null, overrides: {}, available: true, selected: false, rates: prices } };
  const items = [
    { ...base, source: "Atlas" },
    { ...base, source: "Vega", id: "e317c118-6478-4782-b70a-0754a52817c5", source_id: "a0dc11ea-c685-4e14-9cc3-b42a200b6fc1" },
    { ...base, source: "Atlas", id: "65cab366-8552-4c8e-8f8a-014628e6c537", model: "other-model" },
  ];
  let quoted = true;
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: quoted ? items : [] }) }));
  const reads: string[] = [];
  await page.route("**/admin/overview/economics/impact/*", route => {
    const item = route.request().url().split("/").pop()!;
    reads.push(item);
    const count = item === rule ? 1 : 0;
    return route.fulfill({ json: envelope({ item, revision: "0", terms: prices, count, available: 1, excluded: 0,
      previous: String(count * 1000000), proposed: String(count * 2000000), purchase: "0" }) });
  });
  await page.goto("/admin/overview");
  const forecast = page.getByRole("button", { name: "Прогноз при смене тарифа" });
  await forecast.click();
  const dialog = page.getByRole("dialog", { name: "Прогноз при смене тарифа" });
  await expect(dialog.getByRole("table")).toBeVisible();
  await dialog.getByRole("combobox", { name: "Источник" }).click();
  await page.getByRole("option", { name: /Vega/ }).click();
  await expect(dialog.getByText(/нет подходящих запросов/)).toBeVisible();
  await expect(dialog.getByRole("table")).toHaveCount(0);
  await dialog.getByRole("combobox", { name: "Модель" }).click();
  await page.getByRole("option", { name: "other-model" }).click();
  await expect(dialog.getByText("Atlas", { exact: true })).toBeVisible();
  await expect(dialog.getByText(/нет подходящих запросов/)).toBeVisible();
  await page.keyboard.press("Escape");
  quoted = false;
  await forecast.click();
  await expect(dialog.getByText("Нет других тарифов для сравнения.")).toBeVisible();
  expect(reads).toEqual(items.map(item => item.id));
});

test("account-only forecast checks the current quote and excludes unavailable sources", async ({ page }) => {
  await mountWorkerOverview(page);
  const model = "fixture-model";
  const terms = { input: "3.000000000000", cached: "0.400000000000", output: "5.000000000000" };
  const supplier_price = { percent: null, overrides: {}, rates: terms, selected: false, available: true };
  const base = { ...modelRule(true), account_supply: true, wire: "responses", purchase: terms, supplier_price };
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [
    base, { ...base, id: "e317c118-6478-4782-b70a-0754a52817c5", source_id: "a0dc11ea-c685-4e14-9cc3-b42a200b6fc1",
      supplier_price: { ...supplier_price, available: false } },
  ] }) }));
  let state: "missing" | "changed" | "ready" = "missing";
  await page.route(`${localAccountsPath}/sale-pricing?model=${model}`, route => route.fulfill({ json: envelope({
    revision: rule, discounts: {}, accounts: state === "missing" ? [] : [{
      id: source, label: "Studio Plus", subscription: "plus", supply_configured: true, available: true,
      discount_bps: null, rates: { input: 3000000, output: 5000000, cacheRead: 400000 },
      supply: { source, revision: rule, protocol: "responses", terms: state === "ready" ? terms : { ...terms, output: "6.000000000000" } },
    }],
  }) }));
  const reads: string[] = [];
  await page.route("**/admin/overview/economics/impact/*", route => {
    reads.push(route.request().url().split("/").pop()!);
    return route.fulfill({ json: envelope({ item: rule, revision: "0", terms, count: 1, available: 1, excluded: 0,
      previous: "1000000", proposed: "2000000", purchase: "0" }) });
  });
  await page.goto("/admin/overview");
  const forecast = page.getByRole("button", { name: "Прогноз при смене тарифа" });
  const dialog = page.getByRole("dialog", { name: "Прогноз при смене тарифа" });
  await forecast.click();
  await expect(dialog.getByText("Модель сейчас недоступна через этот аккаунт.")).toBeVisible();
  await page.keyboard.press("Escape");
  state = "changed";
  await forecast.click();
  await expect(dialog.getByText(/Цена аккаунта изменилась/)).toBeVisible();
  await expect(dialog.getByRole("table")).toHaveCount(0);
  expect(reads).toEqual([]);
  await page.keyboard.press("Escape");
  state = "ready";
  await forecast.click();
  await expect(dialog.getByText("Studio Plus")).toBeVisible();
  await expect(dialog.getByRole("combobox")).toHaveCount(0);
  await expect(dialog.getByRole("row", { name: /^Выручка/ }).getByRole("cell")).toHaveText([/1,00/, /2,00/]);
  expect(reads).toEqual([rule]);
});

test("public tariff compares supplier costs and previews a price without applying it", async ({ page }, info) => {
  await mountHostedPool(page);
  const model = "fixture-model";
  const secondRule = "e317c118-6478-4782-b70a-0754a52817c5";
  const accountRule = "aa61eeae-ceb6-4ffa-b594-e5c4a12e7536";
  const accountSource = "880b5cfd-ca08-4b61-acd7-3be081d4e11a";
  const accountPrice = { input: "4.000000000000", cached: "0.450000000000", output: "6.000000000000" };
  const current = { input: "7.000000000000", cached: "0.300000000000", output: "8.000000000000" };
  const proposed = { input: "3.000000000000", cached: "0.400000000000", output: "5.000000000000" };
  const cost = { input: "1.000000000000", cached: "0.200000000000", output: "2.000000000000" };
  const terms = { ...proposed, bands: [{ after: 128000, rates: { input: "6.000000000000" } }] };
  let applied = false;
  let scheduled: number | undefined;
  const writes: unknown[] = [];
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: rule, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: true, only: false } }],
  }) }));
  await page.route(`${localAccountsPath}/sale-pricing*`, route => route.fulfill({ json: envelope({
    revision: rule, discounts: {}, accounts: route.request().url().includes("?model=") ? [{
      id: secondRule, label: "Studio Plus", subscription: "plus", available: true, allowed: true,
      settings: { revision: rule, rules_revision: source, draining: false, purchase_cost_micro_usd: null },
      supply_configured: true, discount_bps: 2000, rates: { input: 4000000, output: 6000000, cacheRead: 450000 },
      supply: { source: accountSource, revision: rule, protocol: "responses", terms: accountPrice },
    }] : [],
  }) }));
  await page.route("**/admin/pools/model-publications", route => {
    if (route.request().method() === "POST") {
      const command = route.request().postDataJSON();
      writes.push(command);
      scheduled = undefined;
      return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
    }
    return route.fulfill({ json: envelope({
      earliest_effective_at_s: 1_800_000_000, items: [{ model, revision: applied ? "2" : "1", enabled: true,
        scope_id: rule, rates: applied ? proposed : current, terms: applied ? terms : current, protocol: "responses",
        pending: scheduled ? { id: source, action: "price", rates: proposed, terms, effective_at_s: scheduled,
          reason: "Price update", recipients: 0, due: false } : null,
        impact: { workspaces: 0, keys: 0, reserved: 0, holds: 0 } }],
    }) });
  });
  await page.route("**/admin/pools/model-rules", route => {
    const base = { ...modelRule(true), supply_ready: true, wire: "responses", pool_access: { enabled: true, revision: "1" } };
    const quote = { percent: null, overrides: {}, available: true, selected: false, blocked_by_cost: false };
    return route.fulfill({ json: envelope({ items: [
      { ...base, source: "Atlas", revision: applied ? "1" : "0", enabled: applied, effective: applied ? proposed : null,
        purchase: cost, supplier_price: { ...quote, terms, rates: proposed, selected: writes.length > 0 } },
      { ...base, id: secondRule, source_id: "a0dc11ea-c685-4e14-9cc3-b42a200b6fc1", source: "Vega",
        enabled: !applied, effective: applied ? null : current, purchase: { ...cost, input: "3.500000000000" },
        supplier_price: { ...quote, terms: current, rates: current, selected: !applied, blocked_by_cost: applied } },
      { ...base, id: "65cab366-8552-4c8e-8f8a-014628e6c537", source_id: "33d3786f-d933-44a5-9fb3-a1031b81b21e",
        source: "Offline", purchase: cost, supplier_price: { ...quote, terms, rates: proposed, available: false } },
      { ...base, id: accountRule, source_id: accountSource, source: "Account 880b5cfd", account_supply: true,
        purchase: { input: "0.000000000000", output: "0.000000000000", cached: "0.000000000000" },
        supplier_price: { ...quote, terms: accountPrice, rates: accountPrice } },
    ] }) });
  });
  let forecasts = 0;
  let accountForecasts = 0;
  await page.route(`**/admin/overview/economics/impact/${accountRule}`, route => {
    accountForecasts++;
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ item: accountRule, revision: "0", terms: accountPrice, count: 14,
      available: 2, excluded: 0, previous: "14000000", proposed: "12000000", purchase: "6000000" }) });
  });
  await page.route("**/admin/overview/usage?hours=24", route =>
    route.fulfill({ json: envelope(ownerOverviewFixture({ hours: 24 })) }));
  await page.route(`**/admin/overview/economics/impact/${rule}`, route => {
    forecasts++;
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ item: rule, revision: "0", terms, count: 14, available: 1, excluded: 1,
      previous: "14000000", proposed: "10000000", purchase: "6000000" }) });
  });
  await page.route(`**/admin/pools/model-rules/${rule}`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    writes.push(command);
    if (command.timing.mode === "scheduled") scheduled = command.timing.effective_at_s;
    else applied = true;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/overview");
  const forecast = page.getByRole("button", { name: "Прогноз при смене тарифа" });
  await expect(forecast).toBeVisible();
  expect(forecasts).toBe(0);
  await forecast.click();
  const result = page.getByRole("dialog", { name: "Прогноз при смене тарифа" });
  await expect(result.getByText(model, { exact: true })).toBeVisible();
  const sourcePicker = result.getByRole("combobox", { name: "Источник" });
  await expect(sourcePicker).toHaveText("Atlas");
  await expect(result.getByText(/запросов в выборке: 14/)).toBeVisible();
  await expect(result.getByRole("columnheader")).toHaveText(["Факт", "Прогноз"]);
  await expect(result.getByRole("row", { name: /^Выручка/ }).getByRole("cell")).toHaveText([/14,00/, /10,00/]);
  await expect(result.getByRole("row", { name: /^Маржа/ }).getByRole("cell")).toHaveText(["57,1%", "40%"]);
  await expect(result.getByText("Подходят по цене: 1 · выйдут из ротации: 1")).toBeVisible();
  expect(await result.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await result.screenshot({ path: info.outputPath("forecast.png"), animations: "disabled" });
  await sourcePicker.click();
  await expect(page.getByRole("option")).toHaveCount(2);
  await page.getByRole("option", { name: /Studio Plus.*Аккаунт/ }).click();
  await expect(result.getByRole("row", { name: /^Выручка/ }).getByRole("cell")).toHaveText([/14,00/, /12,00/]);
  await expect(result.getByRole("row", { name: /^Маржа/ }).getByRole("cell")).toHaveText(["57,1%", "50%"]);
  await result.screenshot({ path: info.outputPath("account-forecast.png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await expect(forecast).toBeFocused();
  expect(forecasts).toBe(1);
  await page.goto("/admin/pools?tab=models");
  await page.getByRole("button", { name: `Настроить ${model}` }).click();
  const quotes = page.getByRole("region", { name: "Источники", exact: true });
  await expect(page.getByText("Источников в пуле: 3", { exact: true })).toBeVisible();
  const account = quotes.locator('[data-source-kind="account"]');
  const summary = page.locator(".owner-current-rates");
  const useAccount = account.getByRole("button", { name: "Выбрать цену" });
  const sort = quotes.getByRole("combobox", { name: "Сортировать по компоненту цены" });
  const kind = quotes.getByRole("combobox", { name: "Тип источника" });
  const search = quotes.getByRole("searchbox", { name: "Поиск источников" });
  const names = quotes.locator("header h2");
  await expect(account).toHaveCount(1);
  await expect(account).toContainText("Studio Plus");
  await expect(account.getByRole("switch")).toBeChecked();
  await expect(useAccount).toBeEnabled();
  await expect(quotes.getByRole("list")).toHaveCount(1);
  await expect(quotes.getByRole("combobox")).toHaveCount(2);
  await expect(page.locator(".price-timing")).toHaveCount(0);
  await expect(quotes.locator('[data-source-kind="api"] input')).toHaveCount(0);
  await expect(page.locator(".owner-catalog-detail")).not.toContainText("Account 880b5cfd");
  expect(await quotes.evaluate(section => {
    const cards = Array.from(section.querySelectorAll("li.price-quote-card"));
    const top = (card: Element, selector: string) => card.querySelector(selector)!.getBoundingClientRect().top;
    const first = cards[0]!;
    return cards.every(card => card.getBoundingClientRect().top !== first.getBoundingClientRect().top
      || ["header", "dl > div, tbody tr", "footer"].every(selector => Math.abs(top(card, selector) - top(first, selector)) <= 1));
  })).toBe(true);
  const mobile = info.project.name.startsWith("mobile");
  const view = mobile ? page : page.locator(".owner-catalog-detail");
  await view.screenshot({ path: info.outputPath("mixed-sources.png"), animations: "disabled" });
  await expect(names).toHaveText(["Vega", "Studio Plus", "Atlas"]);
  await expect(quotes.locator("li:has(.price-quote-selected) header h2")).toHaveText("Vega");
  await sort.click();
  await page.getByRole("option", { name: "Чтение кэша", exact: true }).click();
  await expect(names).toHaveText(["Studio Plus", "Atlas", "Vega"]);
  await sort.click();
  await page.getByRole("option", { name: "Вход", exact: true }).click();
  await expect(names).toHaveText(["Vega", "Studio Plus", "Atlas"]);
  await kind.click();
  await page.getByRole("option", { name: "Аккаунты", exact: true }).click();
  await expect(names).toHaveText(["Studio Plus"]);
  await useAccount.click();
  await expect(summary).toContainText("Предпросмотр · Studio Plus");
  await kind.click();
  await page.getByRole("option", { name: "API", exact: true }).click();
  await expect(names).toHaveText(["Vega", "Atlas"]);
  await expect(summary.locator(".price-apply-panel")).toHaveCount(0);
  await expect(summary).not.toHaveAttribute("data-preview");
  await kind.click();
  await page.getByRole("option", { name: "Все", exact: true }).click();
  await search.fill("PLUS");
  await expect(names).toHaveText(["Studio Plus"]);
  await search.fill("atla");
  await expect(names).toHaveText(["Atlas"]);
  await search.fill("unknown");
  await expect(quotes.getByText("Подключения не найдены")).toBeVisible();
  await search.clear();
  await expect(names).toHaveText(["Vega", "Studio Plus", "Atlas"]);
  const card = quotes.getByRole("listitem").filter({ hasText: "Atlas" });
  const choose = card.getByRole("button", { name: "Выбрать цену" });
  await expectQuoteFooter(card);
  await expect(card.getByRole("columnheader")).toHaveText(["Закупка", "Продажа"]);
  await expect(card.getByRole("row", { name: /^Вход/ }).getByRole("cell")).toHaveText(["$1", "$3"]);
  await page.locator(".owner-price-range button").last().click();
  await expect(card.getByRole("row", { name: /^Вход/ }).last().getByRole("cell")).toHaveText(["$1", "$6"]);
  await choose.hover();
  await expect(page.locator(".owner-current-rates")).toContainText("Предпросмотр · Atlas");
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(["$6", "$5", "$0,4"]);
  await page.mouse.move(0, 0);
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(["$7", "$8", "$0,3"]);
  expect(writes).toHaveLength(0);
  await expect(quotes.getByText(/Оценить изменение|Прогноз при смене тарифа/)).toHaveCount(0);
  await expect(card.getByRole("button")).toHaveCount(1);
  expect(await quotes.evaluate(el => [el, ...el.querySelectorAll("li, table, details")].every(node =>
    node.scrollWidth <= node.clientWidth + 1 && node.getBoundingClientRect().right <= innerWidth + 1))).toBe(true);
  expect(writes).toHaveLength(0);
  await page.locator(".owner-price-range button").first().click();
  await card.scrollIntoViewIfNeeded();
  await page.mouse.move(0, 0);
  await page.screenshot({ path: info.outputPath("supplier-comparison.png"), animations: "disabled" });
  await choose.click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await useAccount.hover();
  await expect(summary).toContainText("Предпросмотр · Atlas");
  await useAccount.click();
  await expect(summary).toContainText("Предпросмотр · Studio Plus");
  await summary.getByRole("button", { name: "Отмена" }).click();
  await expect(summary).not.toHaveAttribute("data-preview");
  await expect(page.locator(".price-timing")).toHaveCount(0);
  await choose.click();
  await summary.getByRole("button", { name: "Позже", exact: true }).click();
  const schedule = summary.getByRole("button", { name: "Запланировать", exact: true });
  const date = page.locator(".price-timing input[type=datetime-local]");
  await date.fill("2020-01-01T09:00");
  await expect(schedule).toBeDisabled();
  await date.fill("2030-03-24T11:30");
  const seconds = await date.evaluate((input: HTMLInputElement) => Date.parse(input.value) / 1000);
  await page.getByRole("switch", { name: "Уведомить клиентов" }).uncheck();
  await view.screenshot({ path: info.outputPath("source-schedule.png"), animations: "disabled" });
  expect(await summary.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  expect(writes).toHaveLength(0);
  await schedule.click();
  const plan = page.locator(".price-plan");
  await expect(plan.locator("del")).toHaveText(["$7", "$8", "$0,3"]);
  await expect(plan.locator("bdi")).toHaveText(["$3", "$5", "$0,4"]);
  await expect(card.getByRole("button")).toHaveCount(0);
  await expect(quotes.getByRole("button", { name: /Выбрать цену|Запланировать/ })).toHaveCount(0);
  await expect(account.getByRole("switch")).toBeChecked();
  await expect(plan.getByRole("button", { name: "Применить сейчас" })).toBeEnabled();
  expect(forecasts).toBe(1);
  expect(accountForecasts).toBe(1);
  await expect(page.locator(".owner-current-rates td > bdi")).toHaveText(["$7", "$8", "$0,3"]);
  await view.screenshot({ path: info.outputPath("supplier-planned.png"), animations: "disabled" });
  await plan.getByRole("button", { name: "Отменить изменение" }).click();
  await expect(plan).toHaveCount(0);
  await choose.click();
  await expect(summary.getByRole("button", { name: "Сразу", exact: true })).toHaveAttribute("aria-pressed", "true");
  await summary.getByRole("switch", { name: "Уведомить клиентов" }).uncheck();
  await summary.getByRole("button", { name: "Применить сейчас" }).click();
  await expect(card.getByText("Выбранный прайс")).toBeVisible();
  await expectQuoteFooter(card);
  await expect(quotes.getByText(/Закупка выше действующей цены/)).toBeVisible();
  expect(writes).toEqual([{ action: "supplier_use", expected_revision: "0", operation_id: expect.any(String), supplier_terms: terms,
    timing: { mode: "scheduled", effective_at_s: seconds, notify: false } },
    { model, expected_revision: "1", operation_id: expect.any(String), change: { action: "cancel", plan_id: source } },
    { action: "supplier_use", expected_revision: "0", operation_id: expect.any(String), supplier_terms: terms,
      timing: { mode: "now", notify: false } }]);
});

test("one Hosted catalog switch controls both paths and retains the saved tariff", async ({ page }, info) => {
  await mountHostedPool(page);
  await missingAccountReceipt(page);
  const model = "fixture-model";
  const rates = { input: "3.000000000000", cached: "0.400000000000", output: "5.000000000000" };
  const terms = { ...rates, short: "2.750000000000", long: "4.000000000000" };
  let paid = { enabled: true, revision: "0" };
  let local = { enabled: true, revision: source };
  let failLocal = false;
  const localWrites: boolean[] = [];
  await page.route(`${localAccountsPath}/sale-pricing`, route => route.fulfill({ json: envelope({
    revision: local.revision, discounts: { groups: { anthropic: 5000 } }, accounts: [],
    bands: { [model]: { minimum: {}, maximum: {}, inherited: { input: 1_000_000, output: 2_000_000 } } },
  }) }));
  await page.route(`${localAccountsPath}/model-access`, route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    const enabled = !local.enabled;
    expect(route.request().postDataJSON()).toEqual({ models: [model], expected_revision: local.revision, enabled, operation_id: expect.any(String) });
    localWrites.push(enabled);
    if (failLocal) return route.fulfill({ status: 503 });
    local = { enabled, revision: enabled ? "73887d34-0aac-4d43-8534-2c1118d4d9db" : rule };
    return route.fulfill({ json: envelope(local) });
  });
  await page.route(modelOrderPath, route => route.fulfill({ json: envelope({
    revision: "1".repeat(64), local_revision: local.revision, has_custom_order: false,
    items: [{ model, publisher: "anthropic", local: { model, members: 1, enabled: local.enabled, only: false },
      reference: { kind: "official", cache_write_kind: "cached_catalog",
        rates: { input: "1.000000000000", output: "2.000000000000", cacheWrite5m: "3.750000000000", cacheWrite1h: "6.000000000000" } } }],
  }) }));
  await page.route("**/admin/pools/model-rules", route => route.fulfill({ json: envelope({
    items: [{ ...modelRule(true), enabled: true, supply_ready: true, purchase: rates,
      wire: "messages", effective: paid.enabled ? rates : null, effective_terms: paid.enabled ? terms : null,
      draft: { ...rates, input: "9.000000000000" }, pool_access: paid }],
  }) }));
  await page.route("**/admin/pools/model-publications", route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ earliest_effective_at_s: 1_800_000_000, items: [{
      model, revision: "1", enabled: true, scope_id: rule, rates, protocol: "messages", terms, pending: null,
      impact: { workspaces: 0, keys: 0, reserved: 0, holds: 0 },
    }] }) });
  });
  const routeRequests: string[] = [];
  await page.route("**/admin/models/*/supply", route => {
    routeRequests.push(route.request().method());
    return route.abort();
  });
  const writes: boolean[] = [];
  await page.route("**/admin/pools/model-access", route => {
    const request = route.request();
    const enabled = !paid.enabled;
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.postDataJSON()).toEqual({ models: [{ model, expected_revision: paid.revision }], enabled });
    writes.push(enabled);
    paid = { enabled, revision: String(writes.length) };
    return route.fulfill({ json: envelope({ items: [{ model, ...paid }] }) });
  });
  await page.goto("/admin/pools?tab=models");
  const table = page.getByRole("table", { name: "Модели" });
  const modelRow = table.locator(`tr[data-model-id="${model}"]`);
  const published = modelRow.getByText("Опубликовано", { exact: true });
  const access = modelRow.getByLabel(`Доступ: ${model}`, { exact: true });
  const group = table.getByRole("checkbox", { name: "Доступ для группы Anthropic", exact: true });
  const detail = page.getByRole("region", { name: model, exact: true });
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Вход", "Выход", "Чтение кэша", "Запись 5 мин", "Запись 1 час", "Статус"]);
  await expect(modelRow.locator('input[type="checkbox"]')).toHaveCount(1);
  await expect(access).toBeChecked();
  await expect(group).toHaveCount(0);
  await modelGroups(page).click();
  await expect(group).toBeChecked();
  await access.click();
  await expect(access).not.toBeChecked();
  await expect(group).not.toBeChecked();
  await expect(access).toBeEnabled();
  await expect(group).toHaveJSProperty("indeterminate", false);
  await expect(detail).toHaveCount(0);
  await expect(published).toHaveCount(0);
  await expect(modelRow.locator('[data-component="input"] .owner-catalog-reference')).toHaveCount(0);
  const inputRates = modelRow.locator('[data-component="input"] bdi');
  await expect(modelRow.locator(".owner-catalog-mixed")).toHaveCount(0);
  await expect(inputRates).toHaveText(["$3"]);
  await modelGroups(page).click();
  await expect(modelRow.locator("[data-component] bdi")).toHaveText(["$3", "$5", "$0,4", "$2,75", "$4"]);
  await expect(modelRow.locator(".owner-catalog-meta")).toHaveCount(0);
  await modelRow.screenshot({ path: info.outputPath("hosted-model-access.png"), animations: "disabled" });
  await modelRow.getByRole("button", { name: `Настроить ${model}` }).click();
  await expect(detail.getByText("Клиентский API выключен")).toBeVisible();
  const ledger = detail.locator(".owner-current-rates");
  await expect(ledger.locator('[data-component="cached"] td > bdi')).toHaveText("$0,4");
  const cacheWrite = ledger.locator('[data-component^="cacheWrite"]');
  await expect(cacheWrite.locator("th")).toHaveText(["Запись 5 мин", "Запись 1 час"]);
  await expect(cacheWrite.locator("td > bdi")).toHaveText(["$2,75", "$4"]);
  await expect(cacheWrite.locator("small")).toHaveCount(0);
  await page.reload();
  await expect(access).toBeVisible();
  await expect(access).not.toBeChecked();
  await expect(inputRates).toHaveText(["$3"]);
  await modelGroups(page).click();
  await group.press("Space");
  await expect(access).toBeChecked();
  await expect(inputRates).toHaveText(["$3"]);
  await expect(access).toBeEnabled();
  await page.reload();
  await expect(access).toBeChecked();
  expect(writes).toEqual([false, true]);
  expect(localWrites).toEqual([false, true]);
  await modelRow.getByRole("button", { name: `Настроить ${model}` }).click();
  await expect(ledger).toBeVisible();
  await expect(detail.getByRole("tab")).toHaveCount(0);
  await expect(detail.getByRole("tabpanel")).toHaveCount(0);
  expect(routeRequests).toEqual([]);
  await expect(detail.getByRole("switch")).toHaveCount(0);
  await expect(detail.getByLabel(`Доступ: ${model}`, { exact: true })).toHaveCount(0);
  expect(await detail.evaluate(node => node.scrollWidth <= node.clientWidth + 1
    && node.getBoundingClientRect().right <= innerWidth + 1)).toBe(true);

  await detail.getByRole("button", { name: "Все модели", exact: true }).click();
  failLocal = true;
  await modelGroups(page).click();
  await group.click();
  await expect(modelRow.getByRole("button", { name: `Настроить ${model}` }))
    .toHaveAccessibleDescription(/Изменение доступа не подтверждено/);
  await expect(group).toHaveJSProperty("indeterminate", true);
  await expect(access).toHaveRole("switch");
  await expect(access).not.toBeChecked();
  await expect(access).toHaveJSProperty("indeterminate", false);
  await expect(access).toBeEnabled();
  expect(writes).toEqual([false, true, false]);
  expect(localWrites).toEqual([false, true, false]);
});

test("the shared live member and rotation dialogs save revisioned changes", async ({ page }) => {
  await page.clock.install();
  await mountHostedPool(page);
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route => route.fulfill({ json: envelope({ items: [modelRule(true)] }) }));
  const order = [
    { model: "other-gpt-mode", publisher: "openai" },
    { model: "fixture-model", publisher: "openai" },
    { model: "another-claude-mode", publisher: "anthropic" },
  ];
  await page.route("**/api/hosted/v1/admin/pools/model-display-order", route =>
    route.fulfill({ json: envelope({ revision: "1".repeat(64), has_custom_order: true, items: order }) }));
  let allowed = true;
  let memberReads = 0;
  let mode = "automatic";
  await page.route(`**/api/hosted/v1/admin/pools/members/${source}/models`, route => {
    if (route.request().method() === "GET") {
      memberReads++;
      return route.fulfill({ json: envelope({
        scope_id: rule, source_revision: "0", revision: allowed ? "0" : "1",
        items: order.map(entry => entry.model).sort().map(model => ({ model, allowed: model === "another-claude-mode" || allowed })),
      }) });
    }
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ scope_id: rule, expected_revision: "0", expected_source_revision: "0",
      changes: order.slice(0, 2).map(({ model }) => ({ model, allowed: false })), operation_id: expect.any(String) });
    allowed = false;
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  const rotationRevision = "1".repeat(64);
  let limits = { max_concurrency: 1, requests_per_minute: 0 };
  await page.route("**/api/hosted/v1/admin/pools/rotation", route => {
    if (route.request().method() === "GET") return route.fulfill({ json: envelope({
      scope_id: rule, revision: rotationRevision, mode, executor: { active: 2, capacity: 3, waiting: 1 },
      members: [{ source_id: source, label: "Fixture source", paused: false, ...limits, active: 0, slots: 1, pressure: "proxy" }],
    }) });
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ scope_id: rule, expected_revision: rotationRevision, mode: "round_robin",
      member_order: [source], operation_id: expect.any(String),
      limits: [{ source_id: source, max_concurrency: 0, requests_per_minute: 24 }] });
    mode = command.mode;
    limits = { max_concurrency: command.limits[0].max_concurrency, requests_per_minute: command.limits[0].requests_per_minute };
    return route.fulfill({ json: envelope({ applied: true, operation_id: command.operation_id }) });
  });
  await page.goto("/admin/pools");
  const edit = page.getByRole("button", { name: "Редактировать Fixture source", exact: true });
  const member = page.getByRole("dialog", { name: "Настройки участника", exact: true });
  await edit.click();
  await expect(member.getByRole("tab", { name: "Модели" })).toBeFocused();
  const toggle = member.getByRole("switch", { name: "Разрешить fixture-model" });
  await expect.poll(() => member.locator("[data-member-model-id]").evaluateAll(rows =>
    rows.map(el => el.getAttribute("data-member-model-id")))).toEqual(order.map(({ model }) => model));
  order.push({ model: "new-claude-mode", publisher: "anthropic" });
  await page.clock.fastForward(11_000);
  await expect(member.getByRole("switch", { name: "Разрешить new-claude-mode" })).toBeVisible();
  await member.getByRole("checkbox", { name: "Разрешить все модели группы OpenAI" }).uncheck();
  const readsBeforeEdit = memberReads;
  await page.clock.fastForward(11_000);
  await expect(toggle).not.toBeChecked();
  expect(memberReads).toBe(readsBeforeEdit);
  await expect(member.getByRole("switch", { name: "Разрешить another-claude-mode" })).toBeChecked();
  await member.getByRole("tab", { name: "Настройки" }).click();
  await expect(member.getByRole("button", { name: "Приостановить", exact: true })).toBeDisabled();
  await member.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect(member).toBeHidden();
  await edit.click();
  await expect(toggle).toBeVisible();
  await expect(toggle).not.toBeChecked();
  await page.keyboard.press("Escape");
  const rotationTrigger = page.getByRole("button", { name: "Настройки ротации пула", exact: true });
  await rotationTrigger.click();
  const rotation = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
  const roundRobin = rotation.getByRole("radio", { name: "По кругу", exact: true });
  await expect(rotation.getByText("На сервере: 2 из 3 · в очереди: 1")).toBeVisible();
  await expect(rotation.getByText(/Прокси занят/)).toBeVisible();
  const concurrency = rotation.getByRole("spinbutton", { name: /Одновременных запросов/ });
  const rpm = rotation.getByRole("spinbutton", { name: /Запросов в минуту/ });
  await expect(concurrency).toHaveValue("1");
  await concurrency.fill("33");
  await expect(concurrency).toHaveValue("32");
  await concurrency.fill("");
  await rpm.fill("24");
  await roundRobin.click();
  await rotation.getByRole("button", { name: "Сохранить", exact: true }).click();
  await expect(rotation).toBeHidden();
  await rotationTrigger.click();
  await expect(roundRobin).toHaveAttribute("aria-checked", "true");
  await expect(concurrency).toHaveValue("");
  await expect(rpm).toHaveValue("24");
});

async function mountAccountRotation(page: Page, mixed: boolean, beforeSave?: (write: number) => Promise<void>, size = 1) {
  await mountHostedPool(page);
  const account = { ...savedAccount(true), id: rule, card_id: identityFixture.card_id, in_pool: true, pool_status: "waiting" };
  const items = size === 1 ? [account] : [account, { ...account, label: "Second account",
    id: "b19e516a-9a68-4e90-a2d5-01ca6fc31880", card_id: "11234567-89ab-4cde-8abc-0123456789ab" }];
  await page.route(localAccountsPath, route => route.fulfill({ json: envelope({ items }) }));
  await page.route("**/api/hosted/v1/admin/pools/model-rules", route =>
    route.fulfill({ json: envelope({ items: mixed ? [modelRule(true)] : [] }) }));
  const roster = items.map(item => ({ id: item.card_id, label: item.label, status: item.pool_status }));
  const members = roster.map(({ id }) => ({ id, kind: "account" as const, weight: 1, maxConcurrency: 0 }));
  let policy: PoolRoutingPolicy = { version: 3, mode: "automatic", members };
  let revision = "1".repeat(64);
  let sourceReads = 0;
  const writes: PoolRoutingPolicy[] = [];
  await page.route(`${localAccountsPath}/rotation`, async route => {
    if (route.request().method() === "GET") return route.fulfill({ json: envelope({ revision, policy, members: roster, rpm_supported: true }) });
    expect(route.request().method()).toBe("PUT");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    const input = route.request().postDataJSON() as { expected_revision: string; policy: PoolRoutingPolicy };
    expect(input.expected_revision).toBe(revision);
    expect(input.policy.members.map(({ id, kind }) => ({ id, kind }))).toEqual(members.map(({ id, kind }) => ({ id, kind })));
    writes.push(input.policy);
    await beforeSave?.(writes.length);
    policy = input.policy;
    revision = (writes.length + 1).toString(16).padStart(64, "0");
    return route.fulfill({ json: envelope({ revision }) });
  });
  await page.route("**/api/hosted/v1/admin/pools/rotation", route => {
    expect(route.request().method()).toBe("GET");
    sourceReads++;
    return route.fulfill({ json: envelope({ scope_id: rule, revision: "3".repeat(64), mode: "failover",
      members: [{ source_id: source, label: "Fixture source", paused: false }] }) });
  });
  await page.goto("/admin/pools");
  await expect(page.getByRole("article", { name: account.label, exact: true })).toBeVisible();
  if (mixed) await expect(page.getByRole("article", { name: "Fixture source", exact: true })).toBeVisible();
  return { account, policy: () => policy, sourceReads: () => sourceReads, writes };
}

test("lost account rotation reply stops autosave and recovery only reads the saved policy", async ({ page }) => {
  const { writes } = await mountAccountRotation(page, false);
  await page.route(`${localAccountsPath}/rotation`, async route => {
    if (route.request().method() === "GET") return route.fallback();
    writes.push(route.request().postDataJSON().policy);
    return route.abort();
  });
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
  await dialog.getByRole("radio", { name: "По кругу", exact: true }).click();
  await expect(dialog.getByRole("alert")).toContainText("Изменение не подтверждено");
  await dialog.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(dialog.getByRole("radio", { name: "Автоматически", exact: true })).toHaveAttribute("aria-checked", "true");
  expect(writes).toHaveLength(1);
});

test("shared rotation controls respect autosave and cancel a drag on blur", async ({ page }) => {
  await mountAccountRotation(page, false, undefined, 2);
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
  await checkRotationEditor(dialog, dialog.getByRole("radio", { name: "По кругу", exact: true }), dialog.getByRole("switch"), expect);
});

test("account rotation includes a waiting member and autosaves edits like Desktop", async ({ page }, info) => {
  const { account, policy, sourceReads } = await mountAccountRotation(page, false);
  const trigger = page.getByRole("button", { name: "Настройки ротации пула", exact: true });
  const dialog = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
  await trigger.click();
  await expect(dialog.getByRole("group", { name: "Типы подключений" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Сохранить", exact: true })).toHaveCount(0);
  const row = dialog.getByRole("listitem").filter({ hasText: account.label });
  await expect(row).toBeVisible();
  await expect(row.getByRole("img", { name: "Ожидает", exact: true })).toBeVisible();
  await expect(dialog.getByRole("radio", { name: "По сроку подписки" })).toBeEnabled();
  const roundRobin = dialog.getByRole("radio", { name: "По кругу", exact: true });
  await roundRobin.click();
  const shares = dialog.getByRole("switch", { name: "Свои доли запросов" });
  await shares.check();
  const weight = dialog.getByRole("spinbutton", { name: `Вес: ${account.label}` });
  const cap = dialog.getByRole("spinbutton", { name: `Одновременных запросов: ${account.label}` });
  await weight.fill("7");
  await cap.fill("3");
  await expect.poll(policy).toEqual({ version: 3, mode: "weighted_round_robin",
    members: [{ id: account.card_id, kind: "account", weight: 7, maxConcurrency: 3 }] });
  await cap.fill("4");
  await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
  await expect(dialog).toBeHidden();
  expect(policy().members[0]?.maxConcurrency).toBe(4);
  await trigger.click();
  await expect(roundRobin).toHaveAttribute("aria-checked", "true");
  await expect(shares).toBeChecked();
  await expect(weight).toHaveValue("7");
  await expect(cap).toHaveValue("4");
  expect(sourceReads()).toBe(0);
  const pane = dialog.locator(".owner-rotation-pane");
  expect(await pane.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await dialog.screenshot({ path: info.outputPath("account-rotation.png"), animations: "disabled" });
});

test("an account rotation edit made during autosave uses the acknowledged revision", async ({ page }) => {
  let release!: () => void;
  const firstReply = new Promise<void>(resolve => { release = resolve; });
  const { writes } = await mountAccountRotation(page, false, async index => {
    if (index === 1) await firstReply;
  });
  try {
    await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
    await dialog.getByRole("radio", { name: "По кругу", exact: true }).click();
    await expect.poll(() => writes.map(write => write.mode)).toEqual(["round_robin"]);
    await dialog.getByRole("radio", { name: "Основной и резерв", exact: true }).click();
    await expect(dialog.getByRole("radio", { name: "Основной и резерв", exact: true })).toHaveAttribute("aria-checked", "true");
    release();
    await expect.poll(() => writes.map(write => write.mode)).toEqual(["round_robin", "failover"]);
  } finally {
    release();
  }
});

for (const refreshFails of [false, true]) test(`model routing requires an explicit backup selection, failed refresh: ${refreshFails}`, async ({ page }, info) => {
  const { writes, sourceReads } = await mountAccountRotation(page, true);
  const commands: unknown[] = [];
  let reads = 0;
  await page.route(`**/admin/models/${rule}/supply`, route => {
    if (route.request().method() === "GET") {
      reads++;
      if (refreshFails && reads === 2) return route.fulfill({ status: 503, json: { error: { code: "unavailable" } } });
      return route.fulfill({ json: envelope({
        revision: String(commands.length), primary: commands.length ? "subscription" : "api",
        backup_sources: commands.length ? [source] : [], subscription_qualified: true,
        api_sources: [{ id: source, label: "Fixture source", budgeted: true, eligible: true, below_cost: false }],
      }) });
    }
    commands.push(route.request().postDataJSON());
    return route.fulfill({ json: envelope({ applied: true, operation_id: route.request().postDataJSON().operation_id }) });
  });
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Настройки ротации пула" });
  await expect(dialog.getByRole("radio", { name: "Автоматически" })).toBeVisible();
  expect(reads).toBe(0);
  await dialog.getByRole("button", { name: "Маршруты моделей" }).click();
  await expect(dialog.getByRole("combobox", { name: "Модель", exact: true })).toHaveValue("fixture-model");
  const mode = dialog.getByRole("combobox", { name: "Основной источник" });
  await mode.selectOption("backup");
  const save = dialog.getByRole("button", { name: "Сохранить" });
  await expect(save).toBeDisabled();
  await dialog.getByRole("checkbox", { name: "Fixture source" }).check();
  await expect(save).toBeEnabled();
  expect(commands).toEqual([]);
  expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  await dialog.screenshot({ path: info.outputPath("pool-model-routing.png"), animations: "disabled" });
  await save.click();
  await expect.poll(() => reads).toBe(2);
  if (refreshFails) {
    await expect(dialog.getByRole("alert")).toContainText("Изменение сохранено");
    await expect(save).toHaveCount(0);
    await dialog.getByRole("button", { name: "Проверить состояние" }).click();
    await expect.poll(() => reads).toBe(3);
  }
  await expect(save).toBeDisabled();
  await expect(mode).toBeEnabled();
  await expect(mode).toHaveValue("backup");
  await expect(dialog.getByRole("alert")).toHaveCount(0);
  expect(commands).toEqual([{ expected_revision: "0", operation_id: expect.any(String), primary: "subscription", backup_sources: [source] }]);
  expect(writes).toEqual([]);
  expect(sourceReads()).toBe(0);
});

test("mixed pool rotation keeps account and API source settings separate", async ({ page }, info) => {
  const { account, sourceReads } = await mountAccountRotation(page, true);
  await page.getByRole("button", { name: "Настройки ротации пула", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Настройки ротации пула", exact: true });
  const types = dialog.getByRole("group", { name: "Типы подключений" });
  const accounts = types.getByRole("button", { name: "Учётные записи", exact: true });
  const api = types.getByRole("button", { name: "Источники API", exact: true });
  const member = dialog.getByRole("listitem");
  const accountName = member.getByText(account.label, { exact: true });
  await expect(accounts).toHaveAttribute("aria-pressed", "true");
  await expect(member).toHaveCount(1);
  await expect(accountName).toBeVisible();
  await dialog.screenshot({ path: info.outputPath("mixed-rotation.png"), animations: "disabled" });
  expect(sourceReads()).toBe(0);
  await api.click();
  await expect(api).toHaveAttribute("aria-pressed", "true");
  await expect(dialog.getByRole("radio", { name: "Основной и резерв" })).toHaveAttribute("aria-checked", "true");
  await expect(member.getByText("Fixture source", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("radio", { name: "По сроку подписки" })).toBeDisabled();
  expect(sourceReads()).toBe(1);
  await accounts.click();
  await expect(dialog.getByRole("radio", { name: "Автоматически", exact: true })).toHaveAttribute("aria-checked", "true");
  await expect(accountName).toBeVisible();
});
