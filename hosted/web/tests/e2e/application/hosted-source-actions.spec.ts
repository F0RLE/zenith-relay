import { expect, test, type Page } from "@playwright/test";
import { checkSourceMenu } from "@shared/test-fixtures/accountActions";
import { hostedDesktopAccessPath } from "@shared/hosted/hostedOwnerWorkspace";

const id = "01234567-89ab-4cde-8abc-0123456789ab";
const sources = "/admin/connections?tab=api";
const addLabel = { name: "Добавить источник", exact: true };
const empty = "Нет сохранённых подключений";
const csrf = "a".repeat(64);
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });

async function mountOwner(page: Page, origin: string, canAdd = true, catalogRefresh = false) {
  await page.addInitScript(() => localStorage.setItem("relay-hosted-locale", "ru"));
  const responses: Record<string, object> = {
    "/public/config": { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
    "/admin/overview": {
      service_mode: "qualification", csrf_token: csrf, source_catalog_refresh: catalogRefresh,
      connection_methods: canAdd ? ["api_key"] : [], runtime_workspace: true,
      session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
    },
    "/admin/connections": { items: [], next_after: null },
    "/admin/proxies": { items: [] },
    "/admin/devices": { origin, installation_id: id, items: [] },
  };
  await page.route("**/api/hosted/v1/**", route => {
    const path = new URL(route.request().url()).pathname.slice("/api/hosted/v1".length);
    const data = responses[path];
    return data ? route.fulfill({ json: envelope(data) })
      : route.fulfill({ status: 404 });
  });
}

for (const protocol of ["http:", "https:"]) {
  test(`Hosted ${protocol} keeps source intake in the API header without a Desktop shortcut`, async ({ page, baseURL }, info) => {
    const origin = protocol === "https:" ? "https://relay.test" : baseURL!;
    if (protocol === "https:") {
      // Exercise the HTTPS browser branch with local Vite assets and no remote requests.
      await page.route(`${origin}/**`, async route => {
        const { pathname, search } = new URL(route.request().url());
        const response = await route.fetch({ url: new URL(pathname + search, baseURL).href });
        await route.fulfill({ response });
      });
    }
    await mountOwner(page, origin);
    await page.goto(origin + sources);
    await expect(page.getByText(empty, { exact: true })).toBeVisible();
    expect(new URL(page.url()).protocol).toBe(protocol);
    const actions = page.locator("header.owner-section-header .relay-page-actions");
    const add = actions.getByRole("button", addLabel);
    const access = page.getByRole("region", { name: "Desktop", exact: true });
    await expect(actions.getByRole("button")).toHaveCount(1);
    await expect(page.getByRole("button", { name: "Desktop", exact: true })).toHaveCount(0);
    await expect(access).toHaveCount(0);
    await expect(page.locator(".notification-button")).toBeVisible();
    await expect(page.getByRole("button", addLabel)).toHaveCount(1);
    await expect(page.locator(".connection-command-bar").getByRole("button", addLabel)).toHaveCount(0);
    expect(await add.evaluate(button => {
      const { left, right } = button.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && button.scrollWidth <= button.clientWidth;
    })).toBe(true);
    await page.screenshot({ path: info.outputPath("api-sources.png"), animations: "disabled" });
    await add.press("Enter");
    await expect(page.getByRole("dialog", addLabel).getByLabel("Имя", { exact: true })).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(add).toBeFocused();

    await page.goto(origin + hostedDesktopAccessPath);
    await expect(access).toBeVisible();
    await expect(page.getByRole("dialog", { name: "Desktop", exact: true })).toHaveCount(0);
    const copy = access.getByLabel("Код проверки из Desktop");
    if (protocol === "https:") {
      await expect(copy).toBeVisible();
      await expect(access.getByRole("button", { name: "Открыть файл проверки" })).toBeEnabled();
    } else await expect(copy).toHaveCount(0);
    await access.getByText("Изменение пула", { exact: true }).click();
    await expect(access.getByLabel("Код изменения пула из Desktop")).toBeVisible();
    await access.getByText("Привязанные устройства", { exact: true }).click();
    await expect(access.getByLabel("Название устройства")).toBeVisible();
    expect(await access.evaluate(node => {
      const { left, right } = node.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && node.scrollWidth <= node.clientWidth;
    })).toBe(true);
    await page.locator("header.owner-section-header .relay-tabs").getByRole("button", { name: "Источники API", exact: true }).click();
    await expect(page).toHaveURL(origin + sources);
    await expect(access).toHaveCount(0);
  });
}

test("an acknowledged device invitation survives an unavailable list without a second invite", async ({ page, baseURL }) => {
  await mountOwner(page, baseURL!);
  const origin = new URL(baseURL!).origin;
  let device: string | undefined;
  let writes = 0, failRead = true;
  await page.route("**/api/hosted/v1/admin/devices/options", route => {
    const { operation_id, action } = route.request().postDataJSON();
    expect(action).toBe("invite");
    device = operation_id;
    writes++;
    return route.fulfill({ json: envelope({ applied: true, operation_id }) });
  });
  await page.route("**/api/hosted/v1/admin/devices", route => {
    if (device && failRead) {
      failRead = false;
      return route.fulfill({ status: 503, json: {} });
    }
    return route.fulfill({ json: envelope({ origin, installation_id: id, items: device ? [{
      id: device, label: "Fixture", scope: "connections.read", revision: "1", state: "pending",
      expires_at_s: Math.floor(Date.now() / 1000) + 600, last_used_at_s: null,
    }] : [] }) });
  });
  await page.goto(hostedDesktopAccessPath);
  await page.getByText("Привязанные устройства", { exact: true }).click();
  await page.getByLabel("Название устройства").fill("Fixture");
  await page.getByRole("button", { name: "Создать приглашение" }).click();
  await expect(page.getByRole("alert")).toContainText("Изменение сохранено, но список устройств не обновился");
  await page.getByRole("button", { name: "Обновить список устройств" }).click();
  await expect(page.getByLabel("Вставьте приглашение в Relay Desktop")).toHaveValue(`${origin}/admin/connections#relay-device=${id}.${device}`);
  await expect(page.getByLabel("Название устройства")).toHaveValue("");
  expect(writes).toBe(1);
});

test("Hosted does not offer source intake without the API key method", async ({ page, baseURL }) => {
  await mountOwner(page, baseURL!, false);
  await page.goto(sources);
  await expect(page.getByText(empty, { exact: true })).toBeVisible();
  const actions = page.locator("header.owner-section-header .relay-page-actions");
  await expect(actions).toHaveCount(0);
  await expect(page.getByRole("button", addLabel)).toHaveCount(0);
});

const api = "**/api/hosted/v1";
const endpoint = "https://provider.example.test/v1";
const model = "fixture-model";
const savedSource = {
  id, label: "Fixture API", endpoint, declared_models: [], verified_models: [],
  proxy_bound: false, credential_state: "stored",
  serving: { revision: "0", state: "enabled", in_pool: false, draining: false },
  observed_catalog: { revision: "1", models: [model] },
};
const { observed_catalog: _, ...withoutCatalog } = savedSource;
const checkSource = { name: "Обновить список моделей", exact: true };
const details = { name: "Редактировать API-подключение", exact: true };

test("embedded source actions fill their card cells and open the existing editor", async ({ page, baseURL }, info) => {
  await page.addInitScript(() => Object.assign(window, {
    __RELAY_HOSTED_DESKTOP__: { integrated: true, locale: "ru" },
  }));
  await mountOwner(page, baseURL!, true, true);
  await page.route(`${api}/admin/connections?view=api`, route =>
    route.fulfill({ json: envelope({ items: [savedSource], next_after: null }) }));
  await page.route(`${api}/admin/connections/${id}/configuration`, route =>
    route.fulfill({ json: envelope({
      source_id: id, label: savedSource.label, endpoint, revision: "0", proxied: false, proxy_id: null, route_editable: true,
    }) }));

  await page.goto(sources);
  await expect(page.locator('[data-desktop-pane="true"]')).toBeVisible();
  const strip = page.getByRole("article", { name: savedSource.label, exact: true }).locator(".relay-card-action-strip");
  const refresh = strip.getByRole("button", checkSource);
  const edit = strip.getByRole("button", { name: `Редактировать API-подключение: ${savedSource.label}`, exact: true });
  const add = strip.getByRole("button", { name: "Добавить в пул", exact: true });
  await expect(edit).toBeVisible();
  await expect(add).toBeDisabled();
  await expect(add).toHaveAccessibleDescription("Нужен подтверждённый маршрут генерации");
  await add.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const row = (await strip.boundingBox())!;
  const left = (await refresh.boundingBox())!, right = (await edit.boundingBox())!;
  expect(left.width).toBeCloseTo(row.width / 3, 0);
  expect(right.width).toBeCloseTo(row.width / 3, 0);
  await page.mouse.move(row.x + row.width - 8, right.y + right.height / 2);
  await page.screenshot({ path: info.outputPath("embedded-source-actions.png"), animations: "disabled" });
  await page.mouse.click(row.x + row.width - 8, right.y + right.height / 2);
  const dialog = page.getByRole("dialog", details);
  await expect(dialog.getByLabel("Имя", { exact: true })).toHaveValue(savedSource.label);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(edit).toBeFocused();
});

test("Hosted resumes and cancels a pending source intake without uploading twice", async ({ page, baseURL }) => {
  await mountOwner(page, baseURL!);
  const intake = `${api}/admin/connections/intake`;
  const storageKey = "relay:owner:web-source-save";
  const key = "fixture-provider-key";
  let operation = "";
  let uploads = 0;
  const receipts: string[] = [];
  await page.route(intake, route => {
    const data = route.request().postDataJSON();
    expect(data).toEqual({
      label: savedSource.label, endpoint, declared_models: [], proxied: false,
      operation_id: expect.stringMatching(/^[0-9a-f-]{36}$/),
      verifier_digest: expect.stringMatching(/^[a-f0-9]{64}$/), payload_mac: expect.stringMatching(/^[a-f0-9]{64}$/),
    });
    operation = data.operation_id;
    return route.fulfill({ json: envelope({ state: "approved", operation_id: operation }) });
  });
  await page.route(`${api}/transfer/intake/*`, route => {
    expect(route.request().url()).toMatch(`/transfer/intake/${operation}`);
    expect(route.request().postData()).toBe(`${key}\n`);
    uploads++;
    return route.abort();
  });
  await page.route(`${intake}/*`, route => {
    const { pathname } = new URL(route.request().url());
    expect(pathname.endsWith(`/intake/${operation}`)).toBe(true);
    const method = route.request().method();
    receipts.push(method);
    if (method === "DELETE") expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    return route.fulfill({ json: envelope({ state: method === "DELETE" ? "cancelled" : "pending", operation_id: operation }) });
  });
  await page.goto(sources);
  await page.getByRole("button", addLabel).click();
  const form = page.getByRole("dialog", addLabel);
  await form.getByLabel("Имя", { exact: true }).fill(savedSource.label);
  await form.getByLabel("Адрес API", { exact: true }).fill(endpoint);
  await form.getByLabel("API-ключ провайдера", { exact: true }).fill(key);
  await form.getByRole("button", addLabel).click();
  const check = { name: "Проверить сохранение", exact: true };
  const recovery = page.getByRole("dialog", check);
  await expect(recovery).toBeVisible();
  const stored = () => page.evaluate(key => sessionStorage.getItem(key), storageKey);
  expect(await stored()).toBe(operation);
  await page.reload();
  await page.getByRole("button", check).click();
  await expect(recovery.locator("input")).toHaveCount(0);
  await recovery.getByRole("button", { name: "Проверить результат", exact: true }).click();
  await expect(recovery.getByRole("status")).toHaveText("Сохранение пока не подтверждено. Проверьте чуть позже.");
  expect(await stored()).toBe(operation);
  await recovery.getByRole("button", { name: "Отменить сохранение", exact: true }).click();
  await expect(recovery).toBeHidden();
  await expect(page.getByRole("button", addLabel)).toBeFocused();
  expect(await stored()).toBeNull();
  expect(receipts).toEqual(["GET", "DELETE"]);
  expect(uploads).toBe(1);
});

test("Hosted distinguishes source states, filters rows and queues only catalog discovery", async ({ page, baseURL }, info) => {
  await mountOwner(page, baseURL!, true, true);
  let copied = "";
  await page.exposeFunction("copyFixtureAddress", (text: string) => { copied = text; });
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: (text: string) => Reflect.get(window, "copyFixtureAddress")(text) },
    });
  });
  const revoked = { ...withoutCatalog, id: "11234567-89ab-4cde-8abc-0123456789ab", label: "Revoked fixture",
    credential_state: "revoked", serving: null };
  const paused = { ...withoutCatalog, id: "21234567-89ab-4cde-8abc-0123456789ab", label: "Paused fixture",
    serving: { ...savedSource.serving, revision: "1", state: "paused" } };
  let checked = false;
  const models = [model, ...Array.from({ length: 90 }, (_, i) => `model-${i.toString().padStart(2, "0")}`)];
  await page.route(`${api}/admin/connections?view=api`, route => route.fulfill({ json: envelope({ items: [
    checked ? { ...savedSource, observed_catalog: { revision: "2", models } }
      : { ...withoutCatalog, declared_models: [model], catalog_refresh_failed: true },
    revoked, paused,
  ], next_after: null }) }));
  let refreshes = 0;
  await page.route(`${api}/admin/connections/${id}/catalog/refresh`, route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(route.request().postData()).toBeNull();
    refreshes++;
    checked = true;
    return route.fulfill({ json: envelope({ state: "queued" }) });
  });
  await page.goto(sources);
  const toolbar = page.getByRole("region", { name: "Управление подключениями" });
  const search = toolbar.getByRole("searchbox");
  await expect(toolbar.getByRole("checkbox")).toBeEnabled();
  await expect(toolbar.getByRole("combobox", { name: /^Сортировка:/ })).toBeVisible();
  await expect(toolbar.getByRole("button", { name: "Обновить подключения", exact: true })).toBeEnabled();
  const card = (name: string) => page.getByRole("article", { name, exact: true });
  const ready = card(savedSource.label);
  await expect(ready).toHaveAttribute("data-status", "warning");
  await expect(card(paused.label)).toHaveAttribute("data-status", "disabled");
  await expect(card(revoked.label)).toHaveAttribute("data-status", "error");
  const color = (name: string) => card(name).locator(".owner-resource-icon").evaluate(el => getComputedStyle(el).color);
  expect(new Set(await Promise.all([savedSource.label, revoked.label, paused.label].map(color))).size).toBe(3);
  await expect(page.getByRole("button", { name: /^Запустить/ })).toHaveCount(0);
  await expect(ready.locator(".owner-source-models strong")).toHaveText("—");
  const withdrawn = card(revoked.label);
  await expect(withdrawn.getByRole("img", { name: "Ключ провайдера отозван" }).locator('[data-icon="provider"]')).toBeVisible();
  await expect(withdrawn.getByText("Ключ провайдера отозван", { exact: true })).toHaveCount(0);
  await expect(withdrawn.getByRole("button", { name: /^Детали API-подключения|^Редактировать API-подключение/ })).toHaveCount(0);
  await expect(withdrawn.getByRole("button", checkSource)).toHaveCount(0);
  const selected = withdrawn.getByRole("checkbox", { name: `Выбрать: ${revoked.label}` });
  await selected.check();
  await expect(withdrawn).toHaveAttribute("data-selected", "true");
  await expect(toolbar.getByRole("button", { name: "Убрать из пула", exact: true })).toBeDisabled();
  await checkSourceMenu(toolbar.getByRole("button", { name: "Действия с выбранными подключениями" }), {
    refresh: "Обновить подключения", play: "Возобновить", pause: "Приостановить", trash: "В корзину",
  }, expect);
  const actions = withdrawn.getByRole("button", { name: `Действия: ${revoked.label}` });
  await actions.press("Enter");
  await page.getByRole("menuitem", { name: "Копировать адрес API" }).click();
  await expect.poll(() => copied).toBe(endpoint);
  await expect(actions).toBeFocused();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await selected.uncheck();
  await expect(card(paused.label).getByRole("button", checkSource)).toHaveCount(0);
  await search.fill(model);
  await expect(ready).toBeVisible();
  await expect(card(paused.label)).toHaveCount(0);
  await search.clear();
  await ready.getByRole("button", checkSource).click();
  await expect(page.locator(".global-feedback.success")).toHaveText("Запрошено обновление моделей");
  await expect(ready).not.toContainText("Запрошено обновление моделей");
  await expect(ready).toHaveAttribute("data-status", "saved");
  const modelCounts = ready.locator("dl").filter({ hasText: "Модели у провайдера" });
  await expect(modelCounts.locator("dt")).toHaveText(["Модели у провайдера", "Проверенные модели"]);
  await expect(modelCounts.locator("dd")).toHaveText(["91", "0"]);
  expect(refreshes).toBe(1);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: info.outputPath("api-source-states.png"), animations: "disabled" });
});

test("Hosted source editor keeps one sheet and resolves a saved rename after losing the response", async ({ page, baseURL }, info) => {
  await mountOwner(page, baseURL!, true, true);
  await page.route(`${api}/admin/pools/model-rules`, route => route.fulfill({ json: envelope({ items: [] }) }));
  await page.route(`${api}/admin/pools/model-publications`, route =>
    route.fulfill({ json: envelope({ items: [], earliest_effective_at_s: 1_800_000_000 }) }));
  let label = savedSource.label;
  let revision = 0;
  let uploads = 0;
  let receiptSource = "11234567-89ab-4cde-8abc-0123456789ab";
  let approval: { operation_id: string; label: string } | undefined;
  await page.route(`${api}/admin/connections?view=api`, route =>
    route.fulfill({ json: envelope({ items: [{ ...savedSource, label }], next_after: null }) }));
  await page.route(`${api}/admin/connections/${id}/configuration`, route => {
    if (route.request().method() === "GET") return route.fulfill({ json: envelope({
      source_id: id, label, endpoint, revision: String(revision), proxied: false, proxy_id: null, route_editable: true,
    }) });
    const data = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(data).toEqual({
      operation_id: expect.stringMatching(/^[0-9a-f-]{36}$/), expected_revision: expect.any(String),
      label: expect.any(String), endpoint, route: "keep",
      verifier_digest: expect.stringMatching(/^[a-f0-9]{64}$/), payload_mac: expect.stringMatching(/^[a-f0-9]{64}$/),
    });
    if (data.expected_revision !== String(revision))
      return route.fulfill({ status: 409, json: { error: { code: "source_intake_conflict" } } });
    approval = data;
    return route.fulfill({ json: envelope({ state: "approved", operation_id: data.operation_id }) });
  });
  await page.route(`${api}/transfer/intake/*`, route => {
    expect(approval).toBeDefined();
    expect(route.request().url()).toContain(approval!.operation_id);
    expect(route.request().postData()).toBe("\n");
    uploads++;
    label = approval!.label;
    revision++;
    return route.abort();
  });
  await page.route(`${api}/admin/connections/intake/*`, route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ state: "saved", operation_id: approval!.operation_id, source_id: receiptSource }) });
  });
  await page.route(`${api}/admin/connections/${id}/generation`, route => route.fulfill({ json: envelope({
    source_id: id, revision: String(revision), group_overrides: {}, items: [{ model, group: "openai", wires: ["responses"] }],
  }) }));
  const checks: string[] = [];
  page.on("request", request => { if (new URL(request.url()).pathname.endsWith("/checks")) checks.push(request.method()); });

  await page.goto(sources);
  const open = () => page.getByRole("button", { name: `Редактировать API-подключение: ${label}`, exact: true }).click();
  await open();
  const dialog = page.getByRole("dialog", details);
  const general = dialog.getByRole("tab", { name: "Основное", exact: true });
  const generation = dialog.getByRole("tab", { name: "Генерация", exact: true });
  const prices = dialog.getByRole("tab", { name: "Закупка", exact: true });
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  const name = dialog.getByLabel("Имя", { exact: true });
  await expect(name).toHaveValue(label);
  await expect(general).toBeFocused();
  await expect(dialog.getByLabel("Новый ключ API", { exact: true })).toHaveValue("");
  await expect(save).toBeDisabled();
  await name.fill("Renamed fixture");
  const narrow = page.viewportSize()!.width <= 680;
  await expect(dialog.getByRole("tablist")).toHaveAttribute("aria-orientation", narrow ? "horizontal" : "vertical");
  await general.press(narrow ? "ArrowRight" : "ArrowDown");
  await expect(generation).toBeFocused();
  await expect(dialog.getByRole("combobox", { name: "Протокол для OpenAI" })).toHaveText("Автовыбор");
  await expect(dialog.getByRole("switch")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Проверить модель", exact: true })).toHaveCount(0);
  await prices.click();
  await expect(dialog.getByText("Нет актуальных проверок моделей", { exact: true })).toBeVisible();
  await expect(dialog.locator(".supplier-price-form")).toHaveCount(0);
  await expect(dialog.getByText("Лимит закупки", { exact: true })).toHaveCount(0);
  await expect(save).toHaveCount(0);
  await general.click();
  await expect(name).toHaveValue("Renamed fixture");
  expect(await dialog.evaluate(node => {
    const { left, right } = node.getBoundingClientRect();
    const panel = node.querySelector("[role=tabpanel]")!;
    return left >= 0 && right <= innerWidth && panel.scrollWidth <= panel.clientWidth + 1;
  })).toBe(true);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("api-source-editor.png"), animations: "disabled" });

  revision++;
  await save.click();
  await expect(dialog.getByRole("status")).toHaveText("Источник изменился. Загрузите актуальные настройки.");
  expect(uploads).toBe(0);
  await dialog.getByRole("button", { name: "Загрузить заново", exact: true }).click();
  await expect(name).toHaveValue(label);
  await name.fill("Renamed fixture");
  await save.click();
  const check = dialog.getByRole("button", { name: "Проверить результат", exact: true });
  const stored = () => page.evaluate(source => sessionStorage.getItem(`relay:owner:web-source-save:${source}`), id);
  await expect(check).toBeVisible();
  expect(await stored()).toBe(approval!.operation_id);
  await page.reload();
  await open();
  await check.click();
  await expect(dialog.getByRole("status")).toHaveText("Статус пока недоступен. Не отправляйте ключ снова.");
  expect(await stored()).toBe(approval!.operation_id);
  receiptSource = id;
  await check.click();
  await expect(dialog).toBeHidden();
  expect(await stored()).toBeNull();
  await expect(page.getByRole("article", { name: "Renamed fixture", exact: true })).toBeVisible();
  expect(uploads).toBe(1);
  expect(checks).toEqual([]);
});

test("an open generation editor picks up discovery without discarding unsaved choices", async ({ page, baseURL }) => {
  await mountOwner(page, baseURL!, true, true);
  const first = { model: "fixture-openai", group: "openai", wires: ["responses"] };
  const second = { model: "fixture-anthropic", group: "anthropic", wires: ["messages"] };
  let items: typeof first[] = [];
  let loads = 0;
  await page.route(`${api}/admin/connections?view=api`, route =>
    route.fulfill({ json: envelope({ items: [{ ...savedSource, observed_catalog: items.length ? {
      revision: String(items.length), models: items.map(row => row.model).sort(),
    } : undefined }], next_after: null }) }));
  await page.route(`${api}/admin/connections/${id}/generation`, route => {
    expect(route.request().method()).toBe("GET");
    loads++;
    return route.fulfill({ json: envelope({ source_id: id, revision: "0", group_overrides: {}, items }) });
  });

  await page.goto(sources);
  await page.getByRole("button", { name: `Редактировать API-подключение: ${savedSource.label}`, exact: true }).click();
  const dialog = page.getByRole("dialog", details);
  const generation = dialog.getByRole("tab", { name: "Генерация", exact: true });
  await generation.click();
  await expect(dialog.getByRole("tabpanel").getByRole("note")).toBeVisible();
  expect(loads).toBe(1);

  async function discover(next: typeof items) {
    items = next;
    const snapshot = page.waitForResponse(reply => reply.url().endsWith("/admin/connections?view=api"));
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    expect((await (await snapshot).json()).data.items[0].observed_catalog.revision).toBe(String(next.length));
  }
  await discover([first]);
  const picker = dialog.getByRole("combobox", { name: "Протокол для OpenAI", exact: true });
  await expect(picker).toHaveText("Автовыбор");
  await picker.click();
  await dialog.getByRole("option", { name: /^Responses/ }).click();
  await expect(picker).toHaveText("Responses");
  await discover([first, second]);
  await dialog.getByRole("tab", { name: "Основное", exact: true }).click();
  await generation.click();
  await expect(picker).toHaveText("Responses");
  await expect(dialog.getByRole("button", { name: "Сохранить", exact: true })).toBeEnabled();
  await picker.click();
  await dialog.getByRole("option", { name: "Автовыбор", exact: true }).click();
  await expect(dialog.getByRole("combobox", { name: "Протокол для Anthropic", exact: true })).toBeEnabled();
});

test("Hosted saves and resets a generation protocol by model group outside the pool", async ({ page, baseURL }, info) => {
  await mountOwner(page, baseURL!, true, true);
  const items = [
    { model: "fixture/openai", group: "openai", wires: ["responses", "chat_completions"], verified_wires: [] },
    { model: "fixture-anthropic", group: "anthropic", wires: ["responses", "messages", "gemini"], verified_wires: ["messages"] },
    { model: "fixture-anthropic-second", group: "anthropic", wires: ["responses", "messages", "gemini"], verified_wires: [] },
    { model: "fixture-google", group: "google", wires: ["responses", "messages", "gemini", "gemini_interactions"], verified_wires: [] },
    { model: "fixture-other", group: null, wires: ["responses", "messages", "gemini"], verified_wires: [] },
  ];
  const source = { ...savedSource, observed_catalog: { revision: "1", models: items.map(item => item.model).sort() } };
  let revision = 0;
  let writes = 0;
  let selected: Record<string, string> = {};
  await page.route(`${api}/admin/connections?view=api`, route =>
    route.fulfill({ json: envelope({ items: [source], next_after: null }) }));
  await page.route(`${api}/admin/connections/${id}/generation`, route => {
    if (route.request().method() === "GET") return route.fulfill({ json: envelope({
      source_id: id, revision: String(revision), group_overrides: selected, items,
    }) });
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    const data = route.request().postDataJSON();
    if (data.expected_revision !== String(revision)) return route.fulfill({
      status: 409, json: { error: { code: "source_generation_changed" } },
    });
    selected = data.group_overrides;
    writes++;
    revision++;
    return route.fulfill({ json: envelope({ state: "saved" }) });
  });
  await page.goto(sources);
  const dialog = page.getByRole("dialog", details);
  const open = async () => {
    await page.getByRole("button", { name: `Редактировать API-подключение: ${source.label}`, exact: true }).click();
    await dialog.getByRole("tab", { name: "Генерация", exact: true }).click();
  };
  const picker = (group: string) => dialog.getByRole("combobox", { name: `Протокол для ${group}`, exact: true });
  const options = dialog.getByRole("listbox").getByRole("option");
  const choose = async (group: string, wire: string) => {
    await picker(group).click();
    await options.getByText(wire, { exact: true }).click();
  };
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  await open();
  await expect(dialog.getByRole("combobox")).toHaveText(Array(4).fill("Автовыбор"));
  await expect(dialog.getByRole("switch")).toHaveCount(0);
  await expect(save).toBeDisabled();
  await picker("OpenAI").press("Enter");
  await expect(options).toHaveCount(6);
  await expect(options.filter({ hasText: "Responses" })).toContainText("Не подтверждён");
  await expect(options.filter({ hasText: "Chat Completions" })).toBeEnabled();
  await expect(options.filter({ hasText: "Gemini Interactions" })).toBeDisabled();
  await expect(options.filter({ hasText: "Messages" })).toBeDisabled();
  await picker("OpenAI").press("Escape");
  await choose("Anthropic", "Messages");
  await expect(dialog.getByRole("img", { name: "Без маршрута с этим протоколом: 1" })).toBeVisible();
  await dialog.getByRole("button", { name: "Отмена", exact: true }).click();
  expect(writes).toBe(0);

  await open();
  await expect(picker("Anthropic")).toHaveText("Автовыбор");
  await choose("Anthropic", "Messages");
  await choose("OpenAI", "Chat Completions");
  await choose("Google", "Gemini Interactions");
  await save.click();
  await expect(dialog).toBeHidden();
  expect(selected).toEqual({ anthropic: "messages", openai: "chat_completions", google: "gemini_interactions" });
  await page.reload();
  await open();
  await expect(picker("Anthropic")).toHaveText("Messages");
  await expect(picker("OpenAI")).toHaveText("Chat Completions");
  await expect(picker("Google")).toHaveText("Gemini Interactions");
  expect(await dialog.evaluate(node => [node, ...node.querySelectorAll(".source-sheet-panel, .source-generation-list li")]
    .every(element => element.scrollWidth <= element.clientWidth + 1))).toBe(true);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("api-source-generation.png"), animations: "disabled" });

  revision++;
  await picker("Google").click();
  const menu = dialog.getByRole("listbox");
  expect(await menu.evaluate(node => {
    const { left, right, top, bottom } = node.getBoundingClientRect();
    return left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight
      && node.scrollWidth <= node.clientWidth + 1 && node.scrollHeight <= node.clientHeight + 1;
  })).toBe(true);
  await page.screenshot({ path: info.outputPath("api-source-generation-options.png"), animations: "disabled" });
  const pending = options.filter({ hasText: "Generate Content" });
  await expect(pending).toBeEnabled();
  await expect(pending).toContainText("Не подтверждён");
  await pending.click();
  await save.click();
  await expect(dialog.getByRole("status")).toHaveText("Протоколы или доступные маршруты изменились. Обновите настройки.");
  await dialog.getByRole("button", { name: "Загрузить заново", exact: true }).click();
  await expect(picker("Google")).toHaveText("Gemini Interactions");
  await choose("Anthropic", "Автовыбор");
  await choose("OpenAI", "Автовыбор");
  await choose("Google", "Автовыбор");
  await save.click();
  await expect(dialog).toBeHidden();
  expect(selected).toEqual({});
  expect(writes).toBe(2);
  await open();
  await expect(picker("Anthropic")).toHaveText("Автовыбор");
});

test("the API source card adds multiple verified models through the shared picker", async ({ page, baseURL }) => {
  await mountOwner(page, baseURL!);
  const targets = [
    { id: "a19e516a-9a68-4e90-a2d5-01ca6fc31880", model: "fixture-first" },
    { id: "b19e516a-9a68-4e90-a2d5-01ca6fc31880", model: "fixture-second" },
    { id: "c19e516a-9a68-4e90-a2d5-01ca6fc31880", model: "fixture-unverified" },
  ];
  const applied: string[] = [];
  const serving = () => ({ ...savedSource.serving, in_pool: applied.length > 0 });
  const rules = `${api}/admin/pools/model-rules`;
  await page.route(`${api}/admin/connections?view=api`, route => route.fulfill({ json: envelope({
    items: [{ ...savedSource, serving: serving(), verified_models: targets.slice(0, 2).map(item => item.model),
      observed_catalog: { revision: "1", models: targets.map(item => item.model) } }], next_after: null,
  }) }));
  await page.route(`${api}/admin/pools/model-publications`, route =>
    route.fulfill({ json: envelope({ items: [], earliest_effective_at_s: 1_800_000_000 }) }));
  await page.route(rules, route => route.fulfill({ json: envelope({
    items: targets.map(item => ({
      ...item, source_id: id, source: savedSource.label, revision: applied.includes(item.id) ? "1" : "0", serving: serving(),
      proxy: false, enabled: false, ready: item !== targets[2], supply_ready: false, admitted: applied.includes(item.id),
      purchase: null, effective: null, draft: null, source_markup: { revision: "0", percent: null },
      sale_rule: { revision: "0", mode: "fixed", percent: null, stale: false, below_cost: false },
    })),
  }) }));
  await page.route(`${rules}/*`, route => {
    const request = route.request();
    const target = new URL(request.url()).pathname.split("/").at(-1)!;
    const command = request.postDataJSON();
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(command).toEqual({ expected_revision: "0", action: "admit", operation_id: expect.any(String) });
    applied.push(target);
    return route.fulfill({ json: envelope({ operation_id: command.operation_id, applied: true }) });
  });

  await page.goto(sources);
  const card = page.getByRole("article", { name: savedSource.label, exact: true });
  const addToPool = { name: "Добавить в пул", exact: true };
  await card.getByRole("button", addToPool).click();
  const dialog = page.getByRole("dialog");
  const group = dialog.getByRole("checkbox", { name: `${savedSource.label} Моделей: 2`, exact: true });
  await expect(group).toBeVisible();
  await expect(dialog.getByText("fixture-unverified", { exact: false })).toHaveCount(0);
  await dialog.getByRole("checkbox", { name: "Выбрать показанные", exact: true }).check();
  await expect(group).toBeChecked();
  await dialog.getByRole("button", addToPool).click();
  await expect(dialog).toBeHidden();
  await expect(card.getByRole("button", { name: "Убрать из пула", exact: true })).toBeEnabled();
  expect(applied).toEqual(targets.slice(0, 2).map(item => item.id));
});

for (const admitted of [false, true]) test(`Hosted source prices keep purchase, sale multiplier, context and probe settings separate (${admitted ? "admitted" : "parked"})`, async ({ page, baseURL }, info) => {
  await mountOwner(page, baseURL!, true, true);
  const source = { ...savedSource, verified_models: [model], serving: { ...savedSource.serving, in_pool: admitted } };
  let purchase = { input: "1.000000000000", output: "2.000000000000", cached: "0.500000000000" };
  let revision = "0";
  const rule = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
  const rules = `${api}/admin/pools/model-rules`;
  let supplierRule = { percent: null, overrides: {} };
  let interval = null as number | null;
  let writes = 0, lostRefresh = false;
  await page.route(`${api}/admin/connections/${id}/probe`, route => {
    if (route.request().method() === "PUT") {
      writes++;
      const command = route.request().postDataJSON();
      expect(command).toEqual({ expected_revision: "0", interval_s: 7200 });
      interval = command.interval_s;
      return route.fulfill({ status: 204 });
    }
    if (admitted && writes && !lostRefresh) {
      lostRefresh = true;
      return route.fulfill({ status: 503 });
    }
    return route.fulfill({ json: envelope({ source_id: id, revision: interval === null ? "0" : "1", interval_s: interval }) });
  });
  await page.route(`${api}/admin/connections?view=api`, route =>
    route.fulfill({ json: envelope({ items: [source], next_after: null }) }));
  await page.route(`${api}/admin/pools/model-publications`, route =>
    route.fulfill({ json: envelope({ items: [], earliest_effective_at_s: 1_800_000_000 }) }));
  const other = "fixture-first";
  await page.route(`${api}/admin/pools/model-display-order`, route => route.fulfill({ json: envelope({
    revision: "b".repeat(64), has_custom_order: true,
    items: [model, other].map(model => ({ model, publisher: "openai" })),
  }) }));
  await page.route(rules, route => route.fulfill({ json: envelope({ items: [
    { id: "a19e516a-9a68-4e90-a2d5-01ca6fc31881", model: other },
    { id: rule, model },
    { id: "a19e516a-9a68-4e90-a2d5-01ca6fc31882", model: other, superseded: !admitted },
  ].map(row => ({
    id: row.id, model: row.model, source_id: id, source: source.label, revision, serving: source.serving,
    proxy: false, enabled: false, ready: true, supply_ready: admitted, admitted, effective: null, draft: null,
    purchase: !admitted && revision === "0" && row.id === rule ? null : purchase,
    official_reference: { input: "2.500000000000", output: "4.000000000000", cached: "1.000000000000" },
    wire: "responses", context_limit: 200_000,
    supplier_price: row.superseded ? null : { ...supplierRule, available: admitted, selected: false, rates: null },
    source_markup: { revision: "1", percent: "5.000000000000" },
    sale_rule: { revision: "0", mode: "fixed", percent: null, stale: false, below_cost: false },
  })) }) }));
  await page.route(`${rules}/${rule}`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().method()).toBe("POST");
    if (revision === "0") {
      expect(command).toEqual({
        operation_id: expect.any(String), expected_revision: "0", action: "purchase_save",
        purchase_terms: { ...purchase, input: "1.250000000000" },
      });
      purchase = command.purchase_terms;
      revision = "1";
    } else {
      expect(command).toEqual({
        operation_id: expect.any(String), expected_revision: "1", action: "supplier_save",
        supplier_rule: { percent: "200.000000000000", overrides: { bands: [{ after: 100000, rates: { input: "3.000000000000" } }] } },
      });
      supplierRule = command.supplier_rule;
      revision = "2";
    }
    return route.fulfill({ json: envelope({ operation_id: command.operation_id, applied: true }) });
  });

  await page.goto(sources);
  await page.getByRole("button", { name: `Редактировать API-подключение: ${source.label}`, exact: true }).click();
  const editor = page.getByRole("dialog", details);
  await expect(editor.getByRole("tab")).toHaveText(["Основное", "Генерация", "Закупка", "Продажа", "Настройки"]);
  expect(await editor.getByRole("tab").evaluateAll(tabs => tabs.every(tab => tab.scrollWidth <= tab.clientWidth + 1))).toBe(true);
  const rates = editor.getByRole("form", { name: model, exact: true });
  if (!admitted) {
    await editor.getByRole("tab", { name: "Продажа", exact: true }).click();
    await expect(rates).toContainText("Сначала укажите цену закупки.");
  }
  await editor.getByRole("tab", { name: "Закупка", exact: true }).click();
  const orderedModels = editor.locator(".supplier-price-form .source-sheet-meta strong");
  const expectedModels = admitted ? [model, other, other] : [model, other];
  await expect(orderedModels).toHaveText(expectedModels);
  const input = rates.getByLabel("Вход", { exact: true }).first();
  await expect(input).toBeEditable();
  await expect(input).toHaveValue(admitted ? "1" : "");
  await expect(editor.getByLabel("Множитель для всех моделей, %")).toHaveCount(0);
  await expect(editor.getByText("Лимит закупки", { exact: true })).toHaveCount(0);
  const percent = rates.getByLabel("От справочной цены, %");
  await expect(percent).toHaveAttribute("placeholder", "—");
  await percent.fill("50");
  await rates.getByRole("button", { name: "Подставить ставки" }).click();
  await expect(input).toHaveValue("1.25");
  const save = rates.getByRole("button", { name: "Сохранить", exact: true });
  await save.click();
  await expect(save).toHaveCount(0);
  await expect(input).toHaveValue("1.25");
  await expect(percent).toHaveValue("");
  await expect(percent).toHaveAttribute("placeholder", "50");
  await input.fill("0");
  await expect(percent).toHaveAttribute("placeholder", "—");
  await input.fill("1.25");
  await expect(percent).toHaveAttribute("placeholder", "50");
  await input.blur();
  await page.mouse.move(0, 0);
  await editor.screenshot({ path: info.outputPath("api-source-prices.png"), animations: "disabled" });
  await editor.getByRole("tab", { name: "Продажа", exact: true }).click();
  await expect(orderedModels).toHaveText(expectedModels);
  await expect(editor.getByLabel("Множитель для всех моделей, %")).toHaveValue("105");
  await expect(input).toHaveAttribute("placeholder", "1.3125");
  await rates.getByLabel("Множитель, %", { exact: true }).fill("200");
  await expect(input).toHaveAttribute("placeholder", "2.5");
  const comparison = rates.locator(".supplier-rate-fields").first();
  await expect(comparison.locator("bdi")).toHaveText(["$1,25", "$2", "$0,5"]);
  await rates.getByText("Подробно", { exact: true }).click();
  await rates.getByRole("spinbutton").fill("100000");
  await rates.getByRole("button", { name: "Добавить диапазон" }).click();
  const tier = rates.locator(".supplier-price-band").getByLabel("Вход", { exact: true });
  await tier.fill("1.249999999999");
  await expect(save).toBeDisabled();
  await expect(rates.getByRole("status")).toHaveText("Некоторые цены продажи ниже закупочных.");
  expect(await editor.getByRole("tabpanel").evaluate(panel => [panel, ...panel.querySelectorAll(".supplier-rate-fields, .price-threshold")]
    .every(el => el.scrollWidth <= el.clientWidth + 1))).toBe(true);
  await tier.fill("3");
  await save.click();
  await expect(save).toHaveCount(0);
  await expect(rates.getByLabel("Множитель, %", { exact: true })).toHaveValue("200");
  expect(await editor.getByRole("tabpanel").evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  await page.mouse.move(0, 0);
  await editor.screenshot({ path: info.outputPath("api-source-sale.png"), animations: "disabled" });
  await editor.getByRole("tab", { name: "Настройки" }).click();
  const enabled = editor.getByRole("switch", { name: "Проверять доступность моделей" });
  await expect(enabled).not.toBeChecked();
  await enabled.check();
  await editor.getByRole("textbox", { name: "Проверять каждые" }).fill("2");
  await editor.getByLabel("Единица времени").selectOption("3600");
  await editor.getByRole("button", { name: "Сохранить" }).click();
  if (admitted) {
    await expect(editor.getByRole("alert")).toContainText("Изменение сохранено, но данные не обновились.");
    await editor.getByRole("button", { name: "Загрузить заново" }).click();
    await expect(editor.getByRole("alert")).toHaveCount(0);
  }
  expect(writes).toBe(1);
  await expect(editor.getByRole("button", { name: "Сохранить" })).toHaveCount(0);
  await expect(editor.getByLabel("Единица времени")).toHaveValue("3600");
  expect(interval).toBe(7200);
});
