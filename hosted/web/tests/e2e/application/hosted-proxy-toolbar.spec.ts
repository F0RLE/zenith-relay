import { readFile } from "node:fs/promises";
import { expect, test, type Page } from "@playwright/test";
import { hold } from "../support/hold";
import { checkProxyAddress, checkProxyGrid } from "@shared/test-fixtures/proxyCard";

const api = "/api/hosted/v1";
const path = "/admin/connections?tab=proxies";
const id = "01234567-89ab-4cde-8abc-0123456789ab";
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });

async function mountOwner(page: Page, localAccounts: boolean) {
  await page.route(`**${api}/public/config`, route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route(`**${api}/admin/overview`, route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: ["api_key"],
    runtime_workspace: true, local_account_workspace: localAccounts,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
}

test("Hosted keeps the Desktop proxy workspace from startup through filtering and bulk export", async ({ page }, info) => {
  const endpoint = "http://relay-edge-europe-west-01.routing-lab.example.test:8080";
  const proxyA = { id, endpoint, label: "Рабочий", source_count: 0 };
  const proxyB = { ...proxyA, id: "12234567-89ab-4cde-8abc-0123456789ab", label: "Резервный" };
  const proxyC = { id: "22234567-89ab-4cde-8abc-0123456789ab",
    endpoint: "https://source.example.test:8443", label: "Для API", source_count: 2,
    load: { active: 2, capacity: 4, connect_ms: 54, down_bps: 12500000, up_bps: 4800000 } };
  const account = {
    id: "32234567-89ab-4cde-8abc-0123456789ab", revision: id, label: "Рабочий аккаунт", note: "", method: "siwc",
    exportable: true, enabled: true, in_pool: false, pool_eligible: true, models_ready: false,
    health: "unknown", state: "connected", plan: "plus", expires_at_ms: null, subscription_until_ms: null,
    quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
    proxy_endpoint: endpoint, proxy_id: proxyA.id,
  };
  const list = hold();
  const bindings = hold();
  let items: (typeof proxyA)[] = [];
  let accounts = [account, { ...account, id: "42234567-89ab-4cde-8abc-0123456789ab", label: "Другой аккаунт",
    proxy_id: proxyC.id, proxy_endpoint: proxyC.endpoint }];
  const writes: string[] = [];
  await mountOwner(page, true);
  await page.route(`**${api}/admin/proxies`, async route => {
    if (route.request().method() !== "GET") {
      writes.push(route.request().method());
      return route.fulfill({ status: 405 });
    }
    await list.wait;
    return route.fulfill({ json: envelope({ items }) });
  });
  await page.route(`**${api}/admin/local-accounts`, async route => {
    await bindings.wait;
    return route.fulfill({ json: envelope({ items: accounts, saved_proxy_routes: true }) });
  });
  await page.goto(path);
  const workspace = page.locator(".owner-proxies");
  const toolbar = workspace.getByRole("region", { name: "Прокси", exact: true });
  const counts = toolbar.locator(".owner-resource-summary dd");
  const selectAll = toolbar.getByRole("checkbox", { name: "Выбрать все", exact: true });
  const search = toolbar.getByRole("searchbox", { name: "Поиск прокси", exact: true });
  const exportAll = toolbar.getByRole("button", { name: "Экспортировать все прокси", exact: true });
  const refresh = toolbar.getByRole("button", { name: "Обновить подключения", exact: true });
  const empty = workspace.getByRole("heading", { name: "Прокси пока нет", exact: true });
  const card = workspace.getByRole("article", { name: proxyA.label, exact: true });
  const viewAccounts = card.getByRole("button", { name: "Привязанные аккаунты", exact: true });
  const cells = card.locator(".proxy-card-details > span");
  const cellValues = cells.locator("span[aria-hidden=true]");

  try {
    await expect(counts.locator("[aria-hidden=true]")).toHaveText(["—", "—", "—"]);
    await expect(empty).toHaveCount(0);
    await expect(selectAll).toBeDisabled();
    await expect(exportAll).toBeDisabled();
    await expect(refresh).toBeVisible();
    list.release();
    await expect(counts).toHaveText(["0", "0", "0"]);
    await expect(empty).toBeVisible();
    await expect(search).toBeVisible();
    await expect(selectAll).toBeDisabled();
    await expect(exportAll).toBeDisabled();
    const bounds = (await toolbar.boundingBox())!;
    const boxes = await Promise.all([selectAll, search, exportAll, refresh].map(control => control.boundingBox()));
    for (const [index, box] of boxes.entries()) {
      expect(box!.x).toBeGreaterThanOrEqual(index ? boxes[index - 1]!.x + boxes[index - 1]!.width : bounds.x);
      expect(box!.x + box!.width).toBeLessThanOrEqual(bounds.x + bounds.width);
      expect(box!.y + box!.height / 2).toBeCloseTo(boxes[1]!.y + boxes[1]!.height / 2, 0);
    }
    const labels = toolbar.locator(".owner-resource-stat-label");
    await expect(labels).toHaveText(["Всего", "Свободно", "Назначено"]);
    for (const label of await labels.all()) await expect(label).toBeVisible();
    expect(await toolbar.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    await toolbar.screenshot({ path: info.outputPath("proxy-toolbar-empty.png"), animations: "disabled" });

    items = [proxyA, proxyB, proxyC];
    // Once the proxy read succeeds the total is known, but not how many are free.
    const loaded = page.waitForResponse(reply => reply.url().endsWith("/admin/proxies") && reply.ok());
    await refresh.click();
    await loaded;
    await expect(counts.first()).toHaveText("3");
    await expect(counts.locator("[aria-hidden=true]")).toHaveText(["—", "—"]);
    await expect(cellValues).toHaveText(["—", "—", "—", "—"]);
    await expect(viewAccounts).toBeDisabled();
    bindings.release();
    await expect(counts).toHaveText(["3", "1", "2"]);
    const spare = workspace.getByRole("article", { name: proxyB.label, exact: true });
    await expect(spare.locator(".proxy-card-accounts span[aria-hidden=true]")).toHaveText("0");
    await expect(cellValues).toHaveText(["—", "—", "—", "1"]);
    await expect(viewAccounts).toHaveAccessibleDescription("Аккаунты: 1");
    await toolbar.screenshot({ path: info.outputPath("proxy-toolbar-filled.png"), animations: "disabled" });
    await checkProxyGrid(cells, expect);
    expect(await card.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    const endpointLabel = card.locator(".owner-source-endpoint");
    const host = endpointLabel.locator(".proxy-address-host");
    expect(await host.evaluate(element => element.scrollWidth > element.clientWidth)).toBe(true);
    const port = endpointLabel.locator(".proxy-address-port");
    expect(await port.evaluate(element => {
      const box = element.getBoundingClientRect();
      const label = element.closest(".owner-source-endpoint")!.getBoundingClientRect();
      return box.right <= label.right && box.bottom <= label.bottom && box.width > 0;
    })).toBe(true);
    await card.screenshot({ path: info.outputPath("proxy-card.png"), animations: "disabled" });
    await checkProxyAddress(endpointLabel, endpoint, expect);

    const checkbox = card.getByRole("checkbox");
    await checkbox.focus();
    await page.keyboard.press("Tab");
    await expect(cells.first()).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveText("Местоположение неизвестно");
    await checkbox.check();
    await expect(card).toHaveAttribute("data-selected", "true");
    await checkbox.uncheck();
    const menu = card.getByRole("button", { name: /^Действия:/ });
    await menu.press("ArrowDown");
    await expect(page.getByRole("menuitem")).toHaveText(["Переименовать прокси", "Экспортировать", "Удалить"]);
    await page.keyboard.press("Escape");
    await expect(menu).toBeFocused();

    expect((await viewAccounts.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    await expect(card.locator("footer").getByRole("button")).toHaveCount(1);
    await viewAccounts.click();
    const linked = page.getByRole("dialog", { name: "Привязанные аккаунты", exact: true });
    await expect(linked.getByRole("listitem")).toHaveText([account.label]);
    await expect(linked.getByRole("checkbox")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(viewAccounts).toBeFocused();
    await spare.getByRole("button", { name: "Привязанные аккаунты", exact: true }).click();
    await expect(linked.getByRole("status")).toHaveText("Нет привязанных аккаунтов");
    await page.keyboard.press("Escape");

    await search.fill(account.label);
    await expect(workspace.getByRole("article")).toHaveCount(1);
    await expect(card).toBeVisible();
    await expect(counts).toHaveText(["3", "1", "2"]);
    await selectAll.check();
    await expect(toolbar.getByRole("status")).toHaveText("Выбрано: 1");
    await toolbar.getByRole("button", { name: "Экспортировать выбранные прокси", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Экспорт прокси", exact: true });
    await expect(dialog).toContainText("Адресов: 1. Без логинов и паролей.");
    const download = page.waitForEvent("download");
    await dialog.getByRole("button", { name: "Скачать файл", exact: true }).click();
    expect(await readFile(await (await download).path(), "utf8")).toBe(`${endpoint}\n`);

    const deleteSelected = toolbar.getByRole("button", { name: "Удалить выбранные прокси", exact: true });
    await deleteSelected.click();
    const removal = page.getByRole("dialog", { name: "Удаление прокси", exact: true });
    const confirmDeletion = removal.getByRole("button", { name: "Удалить", exact: true });
    await expect(confirmDeletion).toBeEnabled();
    await page.keyboard.press("Escape");
    await toolbar.getByRole("button", { name: "Снять выделение", exact: true }).click();
    await search.fill("source.example.test");
    const source = workspace.getByRole("article", { name: proxyC.label, exact: true });
    await expect(source.locator(".proxy-card-location")).toHaveText("Запросы 2 / 4");
    await expect(source.locator(".proxy-card-latency")).toHaveText("54 мс");
    await expect(source.locator(".proxy-speed-value")).toHaveText("↓ 12,5 ↑ 4,8 Мбит/с");
    await expect(source.locator(".proxy-card-uses")).toContainText("Источники API: 2");
    await selectAll.check();
    await deleteSelected.click();
    await expect(confirmDeletion).toBeDisabled();
    await page.keyboard.press("Escape");
    await toolbar.getByRole("button", { name: "Снять выделение", exact: true }).click();
    await search.clear();

    accounts = [];
    await refresh.click();
    await expect(counts).toHaveText(["3", "2", "1"]);
    await expect(viewAccounts).toHaveAccessibleDescription("Аккаунты: 0");
    expect(writes).toEqual([]);
  } finally {
    list.release();
    bindings.release();
  }
});

test("Hosted distinguishes a failed proxy read from an empty list", async ({ page }) => {
  await mountOwner(page, false);
  let unavailable = true;
  await page.route(`**${api}/admin/proxies`, route => route.fulfill(unavailable
    ? { status: 503 }
    : { json: envelope({ items: [] }) }));
  await page.goto(path);
  const workspace = page.locator(".owner-proxies");
  const counts = workspace.locator(".owner-resource-summary dd");
  const empty = workspace.getByRole("heading", { name: "Прокси пока нет", exact: true });
  await expect(workspace.getByRole("alert")).toBeVisible();
  await expect(counts.locator("[aria-hidden=true]")).toHaveText(["—", "—", "—"]);
  await expect(empty).toHaveCount(0);
  unavailable = false;
  await workspace.getByRole("button", { name: "Повторить", exact: true }).click();
  await expect(counts).toHaveText(["0", "0", "0"]);
  await expect(empty).toBeVisible();
});

test("an expired owner session keeps the proxies tab as the sign-in destination", async ({ page }) => {
  await mountOwner(page, false);
  const expired = { status: 401, json: { error: { code: "owner_sign_in_required" } } };
  let signedIn = true;
  await page.route(`**${api}/admin/proxies`, route => route.fulfill(signedIn ? { json: envelope({ items: [] }) } : expired));
  await page.route(`**${api}/auth/admin/methods`, route => route.fulfill({ json: envelope({ methods: [] }) }));
  await page.goto(path);
  await expect(page.locator(".owner-proxies").getByRole("heading", { name: "Прокси пока нет", exact: true })).toBeVisible();

  signedIn = false;
  await page.route(`**${api}/admin/overview`, route => route.fulfill(expired));
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(page).toHaveURL(`/admin/login?${new URLSearchParams({ return: path })}`);
  await expect(page.locator(".owner-login-panel")).toBeVisible();
});
