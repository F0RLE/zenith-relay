import { expect, test } from "@playwright/test";
import { chooseKeyAction, keyGroup, keyMenu } from "../support/key-actions";
import { workspace } from "../support/workspace";
import { receipt } from "../support/usage";
import type { OwnKey } from "@/api/customer/keys";

const id = "01234567-89ab-4cde-8abc-0123456789ab";
const csrf = "a".repeat(64);
const modelOrder = ["fixture-b", "fixture-a"];
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });
test.use({ timezoneId: "Europe/Minsk" });

test("a read throttle is not a key issuance limit, and a lost change reply needs a status check", async ({ page }) => {
  await workspace(page);
  const key: OwnKey = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null, allowed_models: null, model_policy_revision: "0" };
  let reads = 0, writes = 0;
  await page.route("**/api/hosted/v1/keys", route => ++reads === 1
    ? route.fulfill({ status: 429, json: { error: { code: "rate_limited" } } })
    : route.fulfill({ json: envelope({ keys: [key], next_before: null }) }));
  await page.route(`**/api/hosted/v1/keys/${id}`, route => { writes++; return route.abort("failed"); });
  await page.goto("/app/keys");
  const alert = page.getByRole("alert");
  await expect(alert).toContainText("Слишком много запросов");
  await expect(alert).not.toContainText("Лимит выпуска");
  await page.getByRole("button", { name: "Обновить список ключей" }).click();
  await chooseKeyAction(page.getByRole("row", { name: "Editor", exact: true }), "Приостановить");
  await expect(alert).toContainText("Изменение ключа не подтверждено");
  await expect(page.getByRole("row", { name: "Editor", exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "Обновить список ключей" }).click();
  await expect(alert).toHaveCount(0);
  expect(writes).toBe(1);
});

test("a conflict survives a failed list refresh, retaining only the original request ID", async ({ page }, info) => {
  await workspace(page);
  const key: OwnKey = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null, allowed_models: null, model_policy_revision: "0" };
  let reads = 0, writes = 0;
  await page.route("**/api/hosted/v1/keys", route => [2, 3].includes(++reads)
    ? route.fulfill({ status: 503, json: { error: { code: "unavailable", message: "private second error" } } })
    : route.fulfill({ json: envelope({ keys: [key], next_before: null }) }));
  await page.route(`**/api/hosted/v1/keys/${id}`, route => {
    writes++;
    return route.fulfill({ status: 409, json: { error: { code: "key_conflict", request_id: id, message: "private cause" } } });
  });
  await page.goto("/app/keys");
  await chooseKeyAction(page.getByRole("row", { name: "Editor", exact: true }), "Приостановить");
  const alert = page.getByRole("alert");
  await expect(alert.getByRole("heading")).toHaveText("Не удалось приостановить ключ");
  await expect(alert).toContainText("Список устарел. Ключ «Editor» может быть активен.");
  const notice = page.locator(".relay-problem").filter({ has: alert });
  await expect(notice).not.toContainText("private");
  await expect(notice.getByText(id, { exact: true })).not.toBeVisible();
  await notice.screenshot({ path: info.outputPath("key-notice.png") });
  await notice.locator("summary").press("Enter");
  await expect(notice.getByText(id, { exact: true })).toBeVisible();
  await expect(notice.getByRole("button", { name: "Скопировать ID запроса" })).toBeVisible();
  await expect(notice.locator("summary")).toBeFocused();
  await notice.screenshot({ path: info.outputPath("key-open.png") });
  await notice.locator("summary").press("Space");
  await expect(notice.getByText(id, { exact: true })).not.toBeVisible();
  await notice.locator("summary").press("Enter");
  await expect(page.getByRole("row", { name: "Editor", exact: true })).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("key-conflict.png") });
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
  await notice.getByRole("button", { name: "Обновить список ключей" }).press("Enter");
  await expect(alert.getByRole("heading")).toHaveText("Не удалось приостановить ключ");
  await expect(alert).toContainText("Список не загрузился. Статус ключа «Editor» пока неизвестен.");
  await expect(notice.getByText(id, { exact: true })).toBeVisible();
  await expect(notice.getByText("409", { exact: true })).toBeVisible();
  await expect(notice).not.toContainText("private");
  await notice.getByRole("button", { name: "Обновить список ключей" }).press("Enter");
  await expect(alert).toHaveCount(0);
  expect(writes).toBe(1);
  expect(reads).toBe(4);
});

for (const lost of [true, false]) {
  test(`key issuance followed by an unavailable read uses only GET for recovery, lost reply=${lost}`, async ({ page }) => {
    await workspace(page);
    const key: OwnKey = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
      replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null, allowed_models: null, model_policy_revision: "0" };
    let posts = 0, failed = false;
    await page.route("**/api/hosted/v1/keys/models", route => route.fulfill({ json: envelope({ items: modelOrder }) }));
    await page.route(url => url.pathname === "/api/hosted/v1/keys", route => {
      const request = route.request();
      if (request.method() === "POST") {
        posts++;
        key.operation_id = request.postDataJSON().operation_id;
        return lost ? route.abort("failed") : route.fulfill({ json: envelope({
          key, secret: `rlk_${id.replaceAll("-", "")}.${"b".repeat(64)}`,
        }) });
      }
      expect(request.method()).toBe("GET");
      const operation = new URL(request.url()).searchParams.get("operation_id");
      if (operation) expect(operation).toBe(key.operation_id);
      if (posts && !failed) {
        failed = true;
        return route.fulfill({ status: 503, json: { error: { code: "service_paused" } } });
      }
      return route.fulfill({ json: envelope({ keys: posts ? [key] : [], next_before: null }) });
    });
    await page.goto("/app/keys");
    await page.locator("header").getByRole("button", { name: "Создать ключ", exact: true }).click();
    const form = page.getByRole("form", { name: "Создать ключ" });
    await form.getByLabel("Название", { exact: true }).fill(key.name);
    await form.getByRole("button", { name: "Создать ключ" }).click();
    if (lost) await page.getByRole("button", { name: "Показать ошибку" }).click();
    const alert = page.getByRole("alert");
    await expect(alert).toContainText(lost ? "Выпуск ключа не подтверждён" : "Ключ выпущен, но список не обновился");
    const result = page.getByRole("region", { name: "Ключ создан" });
    if (lost) await expect(result).toHaveCount(0);
    else await expect(result).toBeVisible();
    await page.getByRole("button", { name: "Обновить список ключей" }).click();
    await expect(alert).toHaveCount(0);
    await expect(page.getByRole("row", { name: key.name, exact: true })).toBeVisible();
    if (lost) await expect(page.getByText(/Ключ выпущен\. Если не сохранили/)).toBeVisible();
    else await expect(result).toBeVisible();
    expect(posts).toBe(1);
  });
}

test("Hosted key creation and model editing keep the secret out of the list", async ({ page }) => {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/account", route => route.fulfill({ json: envelope({
    workspace_id: id, csrf_token: csrf, api_enabled: true, wallet: { currency: "USD", precision: 6,
      available_micro_usd: "0", reserved_micro_usd: "0", inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
  }) }));
  await page.route("**/api/hosted/v1/keys/models", route => route.fulfill({ json: envelope({ items: modelOrder }) }));
  const secret = `rlk_${id.replaceAll("-", "")}.${"b".repeat(64)}`;
  const expiry = Date.UTC(2030, 0, 1, 20, 59, 59) / 1000;
  const attempts: unknown[] = [];
  let saved: OwnKey | undefined;
  await page.route("**/api/hosted/v1/keys", async route => {
    const request = route.request();
    if (request.method() === "GET") {
      await route.fulfill({ json: envelope({ keys: saved ? [saved] : [], next_before: null }) });
      return;
    }
    const body = request.postDataJSON();
    attempts.push(body);
    if (attempts.length === 1) {
      await route.fulfill({ status: 400, json: { error: { code: "invalid_key_request" } } });
      return;
    }
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(body).toEqual({ operation_id: expect.any(String), name: "Тестовый ключ", replaces_key_id: null,
      expires_at_s: expiry, allowed_models: ["fixture-b"], monthly_limit_micro_usd: "12450001" });
    saved = { id, name: body.name, operation_id: body.operation_id, status: "active", prefix: "rlk_0123456789ab",
      replaces_key_id: null, expires_at_s: expiry, last_request_at_s: null, allowed_models: ["fixture-b"], model_policy_revision: "0" };
    await route.fulfill({ json: envelope({ key: { ...saved, monthly_limit_micro_usd: "12450001",
      month_charged_micro_usd: "0", month_reserved_micro_usd: "0", month_utc: "2026-12", budget_revision: "0" }, secret }) });
  });
  await page.route(`**/api/hosted/v1/keys/${id}/models`, async route => {
    const request = route.request();
    expect(request.method()).toBe("PUT");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.postDataJSON()).toEqual({ expected_revision: "0", allowed_models: ["fixture-a"] });
    saved = { ...saved!, allowed_models: ["fixture-a"], model_policy_revision: "1" };
    await route.fulfill({ json: envelope({ key: saved }) });
  });
  await page.goto("/app/keys");
  const create = page.locator("header").getByRole("button", { name: "Создать ключ", exact: true });
  await create.click();
  const form = page.getByRole("form", { name: "Создать ключ" });
  await expect(page.getByRole("dialog", { name: "Новый ключ" })).toBeVisible();
  await expect(form.getByLabel("Дневной лимит, USD")).toHaveCount(0);
  const advanced = form.getByRole("button", { name: "Дополнительно", exact: true });
  const models = form.getByRole("button", { name: /Модели.*Все доступные/ });
  const name = form.getByLabel("Название", { exact: true });
  const date = form.getByLabel("Действует по", { exact: true });
  const limit = form.getByLabel("Лимит в месяц");
  const submit = form.getByRole("button", { name: "Создать ключ" });
  const checkFooter = async () => {
    const toggle = (await advanced.boundingBox())!;
    const cancel = (await form.getByRole("button", { name: "Отмена" }).boundingBox())!;
    const create = (await submit.boundingBox())!;
    expect(Math.abs(cancel.y - create.y)).toBeLessThan(1);
    if (page.viewportSize()!.width < 640) {
      expect(toggle.y + toggle.height).toBeLessThanOrEqual(cancel.y);
      expect(toggle.height).toBeGreaterThanOrEqual(44);
    } else {
      expect(Math.abs(toggle.y + toggle.height / 2 - create.y - create.height / 2)).toBeLessThan(1);
      expect(toggle.x + toggle.width).toBeLessThan(cancel.x);
    }
  };
  await expect(name).toBeFocused();
  await expect(advanced).toHaveAttribute("aria-expanded", "false");
  await expect(advanced).toHaveText("Дополнительно");
  await expect(date).toBeHidden();
  await expect(models).toBeHidden();
  await expect(limit).toBeHidden();
  await expect(submit).toBeDisabled();
  await checkFooter();
  await name.fill("  Тестовый ключ  ");
  await submit.click();
  await expect(page.getByRole("alert")).toContainText("Проверьте название и срок действия");
  expect(attempts[0]).toEqual({ operation_id: expect.any(String), name: "Тестовый ключ", expires_at_s: null, replaces_key_id: null });
  await expect(name).toHaveValue("  Тестовый ключ  ");
  await advanced.press("Enter");
  await expect(advanced).toHaveAttribute("aria-expanded", "true");
  await expect(models).toBeVisible();
  await checkFooter();
  const lastField = (await limit.boundingBox())!;
  expect(lastField.y + lastField.height).toBeLessThan((await advanced.boundingBox())!.y);
  await page.keyboard.press("Tab");
  await expect(date).toBeFocused();
  await date.fill("01.01.2030");
  await limit.fill("0");
  await expect(limit).toHaveAccessibleDescription("USD");
  await expect(submit).toBeDisabled();
  await advanced.click();
  await expect(limit).toBeFocused();
  await expect(limit).toHaveAttribute("aria-invalid", "true");
  await limit.fill("1000000000000,1234567");
  await expect(submit).toBeDisabled();
  await limit.fill("12,450001");
  await models.click();
  const picker = page.getByRole("form", { name: "Доступ к моделям" });
  await expect(picker.getByRole("button", { name: "Все доступные" })).toHaveAttribute("aria-pressed", "true");
  for (const [index, model] of modelOrder.entries()) {
    await expect(picker.getByRole("checkbox").nth(index)).toHaveAccessibleName(model);
  }
  await picker.getByRole("searchbox").fill("fixture-b");
  await expect(picker.getByRole("checkbox")).toHaveCount(1);
  await picker.getByRole("checkbox", { name: "fixture-b", exact: true }).click();
  await picker.getByRole("button", { name: "Готово" }).click();
  const selected = form.getByRole("button", { name: /Модели.*fixture-b/ });
  await expect(selected).toBeFocused();
  await advanced.click();
  await expect(advanced).toHaveAttribute("aria-expanded", "false");
  await expect(advanced).toHaveAccessibleDescription("Действует по 01.01.2030 fixture-b $12,450001 в месяц");
  await expect(date).toBeHidden();
  await checkFooter();
  expect(await form.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  await advanced.press("Space");
  await expect(selected).toBeVisible();
  await expect(date).toHaveValue("01.01.2030");
  await expect(limit).toHaveValue("12,450001");
  await advanced.click();
  await submit.click();

  await expect(page.getByRole("region", { name: "Ключ создан" })).toBeVisible();
  const row = page.getByRole("row", { name: "Тестовый ключ", exact: true });
  await expect(row.locator("time")).toHaveAttribute("datetime", new Date(expiry * 1000).toISOString());
  await expect(row.locator("time")).toContainText("23:59");
  await expect(row).not.toContainText("UTC");
  await expect(row).not.toContainText("Активен");
  await expect(row).toContainText("1 модель");

  await page.reload();
  const openAccess = async () => {
    await chooseKeyAction(row, "Доступ к моделям");
    return page.getByRole("form", { name: "Доступ к моделям" });
  };
  const edit = await openAccess();
  for (const [index, model] of modelOrder.entries()) {
    await expect(edit.getByRole("checkbox").nth(index)).toHaveAccessibleName(model);
  }
  await expect(edit.getByRole("checkbox", { name: "fixture-b", exact: true })).toBeChecked();
  await edit.getByRole("checkbox", { name: "fixture-b", exact: true }).click();
  const save = edit.getByRole("button", { name: "Сохранить", exact: true });
  await expect(save).toBeDisabled();
  await edit.getByRole("checkbox", { name: "fixture-a", exact: true }).click();
  await save.click();
  await expect(edit).toHaveCount(0);
  const reopened = await openAccess();
  await expect(reopened.getByRole("checkbox", { name: "fixture-a", exact: true })).toBeChecked();
  await expect(reopened.getByRole("checkbox", { name: "fixture-b", exact: true })).not.toBeChecked();
  expect(await page.locator("body").innerHTML()).not.toContain(secret);
  expect(await reopened.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("key actions keep confirmation inline and apply only the state returned by the API", async ({ page }) => {
  await workspace(page);
  const saved: OwnKey = {
    id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id, replaces_key_id: null,
    expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null, allowed_models: null, model_policy_revision: "0",
  };
  const writes: string[] = [];
  await page.route("**/api/hosted/v1/keys", route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope({ keys: saved.status === "revoked" ? [] : [saved], next_before: null }) });
  });
  await page.route(`**/api/hosted/v1/keys/${id}`, route => {
    const request = route.request();
    writes.push(request.method());
    if (request.method() === "DELETE") {
      saved.status = "revoked";
      return route.fulfill({ json: envelope({ id, revoked: true }) });
    }
    expect(request.method()).toBe("PATCH");
    expect(request.postDataJSON()).toEqual({ paused: saved.status === "active" });
    saved.status = saved.status === "active" ? "paused" : "active";
    return route.fulfill({ json: envelope({ key: saved }) });
  });
  await page.goto("/app/keys");
  const row = page.getByRole("row", { name: saved.name, exact: true });
  const group = keyGroup(row);
  await chooseKeyAction(row, "Приостановить");
  await expect(row).toContainText("На паузе");
  await chooseKeyAction(row, "Включить");
  await expect(row.locator(".key-state, .status-badge")).toHaveCount(0);
  for (const action of ["Перевыпустить", "Удалить"]) {
    await chooseKeyAction(row, action);
    const cancel = group.getByRole("button", { name: "Отмена", exact: true });
    await expect(cancel).toBeFocused();
    if (action === "Перевыпустить") {
      const reissue = group.getByRole("button", { name: action, exact: true });
      await expect(reissue).toHaveAccessibleDescription("Старый ключ сразу перестанет работать.");
      expect((await reissue.boundingBox())!.y).toBeCloseTo((await cancel.boundingBox())!.y, 0);
    } else {
      await expect(group.locator(".key-confirmation p")).toHaveCount(0);
    }
    await cancel.press("Escape");
    await expect(keyMenu(row)).toBeFocused();
    await expect(cancel).toHaveCount(0);
  }
  expect(writes).toEqual(["PATCH", "PATCH"]);
  await chooseKeyAction(row, "Удалить");
  await group.getByRole("button", { name: "Да, удалить", exact: true }).press("Enter");
  await expect(row).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Создать ключ", exact: true })).toBeFocused();
  await page.reload();
  await expect(page.getByText("Пока нет ключей.")).toBeVisible();
  await expect(row).toHaveCount(0);
  expect(writes).toEqual(["PATCH", "PATCH", "DELETE"]);
});

test("reissue keeps a paused key, its spending and the one-time result in the same detail", async ({ page }) => {
  await workspace(page);
  const key = { id, name: "Editor", status: "paused", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null,
    allowed_models: null, model_policy_revision: "0", monthly_limit_micro_usd: "12450001",
    month_utc: "2026-12", month_charged_micro_usd: "5000000", month_reserved_micro_usd: "0", budget_revision: "0" };
  let writes = 0;
  await page.route("**/api/hosted/v1/keys{,?operation_id=*}", route => {
    const request = route.request();
    if (request.method() === "GET") return route.fulfill({ json: envelope({ keys: [key], next_before: null }) });
    expect(request.method()).toBe("POST");
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const body = request.postDataJSON();
    expect(body).toEqual({ operation_id: expect.any(String), name: key.name, replaces_key_id: id,
      expected_operation_id: id, expires_at_s: null });
    writes++;
    key.operation_id = body.operation_id;
    const secret = `rlk_${id.replaceAll("-", "")}.${"d".repeat(64)}`;
    return route.fulfill({ json: envelope({ key, secret }) });
  });
  await page.goto("/app/keys");
  await page.getByRole("button", { name: /^Editor/ }).click();
  const panel = page.locator(".key-detail");
  await chooseKeyAction(panel, "Перевыпустить");
  const cancel = panel.getByRole("button", { name: "Отмена", exact: true });
  const reissue = panel.getByRole("button", { name: "Перевыпустить", exact: true });
  await expect(cancel).toBeFocused();
  await expect(reissue).toHaveAccessibleDescription("Старый секрет станет недействительным. Ключ останется на паузе.");
  expect((await reissue.boundingBox())!.y).toBeCloseTo((await cancel.boundingBox())!.y, 0);
  expect(await panel.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  await cancel.click();
  await expect(keyMenu(panel)).toBeFocused();
  await expect(reissue).toHaveCount(0);
  expect(writes).toBe(0);
  await chooseKeyAction(panel, "Перевыпустить");
  await reissue.press("Enter");
  const result = panel.getByRole("region", { name: "Ключ перевыпущен" });
  await expect(result.getByRole("button", { name: "Скопировать" })).toBeFocused();
  await expect(panel).toContainText("$12,450001");
  await expect(panel).toContainText("$5,00");
  await expect(panel).toContainText("На паузе");
  await expect(page.getByText("Ключ создан")).toHaveCount(0);
  expect(await panel.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  await result.getByRole("button", { name: "Готово" }).click();
  await result.getByRole("button", { name: "Закрыть без копирования" }).click();
  await expect(keyMenu(panel)).toBeFocused();
  await panel.getByRole("button", { name: "К списку ключей" }).click();
  await expect(page.locator(".key-row")).toHaveCount(1);
  expect(writes).toBe(1);
});

test("reissue keeps loaded rows in place, recovers a lost reply and rejects a stale tab", async ({ page }) => {
  await workspace(page);
  await page.addInitScript(() => {
    let value = "";
    Object.defineProperty(navigator, "clipboard", { value: {
      writeText: async (text: string) => { value = text; }, readText: async () => value,
    } });
  });
  const key = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null,
    allowed_models: null, model_policy_revision: "0" };
  const other = { ...key, id: receipt.key_id, operation_id: receipt.key_id, prefix: "rlk_a19e516a9a68" };
  let reads = 0, writes = 0;
  await page.route("**/api/hosted/v1/keys", route => {
    const req = route.request();
    if (req.method() === "GET") {
      reads++;
      return route.fulfill({ json: envelope({ keys: [other], next_before: other.id }) });
    }
    expect(req.method()).toBe("POST");
    const body = req.postDataJSON();
    expect(body.replaces_key_id).toBe(id);
    expect(body.expected_operation_id).toBe(key.operation_id);
    if (++writes === 3) return route.fulfill({ status: 409, json: { error: { code: "key_conflict" } } });
    key.operation_id = body.operation_id;
    if (writes === 2) return route.abort("failed");
    return route.fulfill({ json: envelope({ key, secret: `rlk_${id.replaceAll("-", "")}.${"e".repeat(64)}` }) });
  });
  await page.route(`**/api/hosted/v1/keys?before=${other.id}`, route => route.fulfill({
    json: envelope({ keys: [key], next_before: null }),
  }));
  await page.route("**/api/hosted/v1/keys?operation_id=*", route => {
    expect(new URL(route.request().url()).searchParams.get("operation_id")).toBe(key.operation_id);
    return route.fulfill({ json: envelope({ keys: [key], next_before: null }) });
  });
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Следующая страница" }).click();
  const rows = page.locator(".key-row");
  const row = rows.filter({ hasText: key.prefix });
  const rotate = async () => {
    await chooseKeyAction(row, "Перевыпустить");
    await keyGroup(row).getByRole("button", { name: "Перевыпустить", exact: true }).click();
  };
  await rotate();
  const result = keyGroup(row).getByRole("region", { name: "Ключ перевыпущен" });
  await expect(result).toBeVisible();
  await expect(rows).toHaveCount(2);
  await expect(rows.last()).toContainText(key.prefix);
  await result.getByRole("button", { name: "Готово" }).click();
  await result.getByRole("button", { name: "Закрыть без копирования" }).click();
  await expect(keyMenu(row)).toBeFocused();
  await rotate();
  await expect(page.getByText(/Ключ выпущен/)).toBeVisible();
  await expect(result).toHaveCount(0);
  await expect(rows.last()).toContainText(key.prefix);
  expect({ reads, writes }).toEqual({ reads: 1, writes: 2 });
  await rotate();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  const dialog = page.getByRole("dialog", { name: "Не удалось перевыпустить ключ" });
  await expect(dialog).toBeVisible();
  await expect(page.getByRole("alert")).toContainText(`Данные ключа «${key.name}» изменились`);
  await dialog.getByRole("button", { name: "Скопировать ошибку" }).click();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied).toContain("Данные ключа «…» изменились");
  expect(copied).not.toContain(key.name);
  expect(copied).not.toContain(key.prefix);
  await page.keyboard.press("Escape");
  await expect(result).toHaveCount(0);
  expect({ reads, writes }).toEqual({ reads: 2, writes: 3 });
  expect(await page.evaluate(storage => sessionStorage.getItem(storage), `relay.pendingKey.${receipt.key_id}`)).toBeNull();
});

test("key deletion waits for acknowledgement and preserves other loaded pages and focus", async ({ page }) => {
  await workspace(page);
  const key = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null,
    allowed_models: null, model_policy_revision: "0" };
  const survivor = { ...key, id: receipt.key_id, operation_id: receipt.key_id, status: "paused", prefix: "rlk_a19e516a9a68" };
  let reads = 0, deletes = 0, verified = false;
  await page.route("**/api/hosted/v1/keys", route => {
    reads++;
    return route.fulfill({ json: envelope({ keys: [key], next_before: key.id }) });
  });
  await page.route(`**/api/hosted/v1/keys?before=${id}`, route => route.fulfill({
    json: envelope({ keys: [survivor], next_before: null }),
  }));
  await page.route(`**/api/hosted/v1/keys?operation_id=${id}`, route => {
    if (deletes === 1) verified = true;
    return route.fulfill({ json: envelope({ keys: [key], next_before: null }) });
  });
  await page.route(`**/api/hosted/v1/keys/${id}`, route => {
    const req = route.request();
    expect(req.method()).toBe("DELETE");
    expect(req.headers()["x-relay-csrf"]).toBe(csrf);
    return route.fulfill({ json: envelope({ id: ++deletes === 1 ? survivor.id : key.id, revoked: true }) });
  });
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Следующая страница" }).click();
  const rows = page.getByRole("row", { name: key.name, exact: true });
  await expect(rows).toHaveCount(2);
  await rows.filter({ hasText: key.prefix }).getByRole("button", { name: /^Editor/ }).click();
  const panel = page.locator(".key-detail");
  await chooseKeyAction(panel, "Удалить");
  const confirm = panel.getByRole("button", { name: "Да, удалить" });
  await confirm.click();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("alert")).toContainText("После проверки ключ «Editor» всё ещё в списке");
  await page.keyboard.press("Escape");
  expect({ verified, deletes }).toEqual({ verified: true, deletes: 1 });
  await expect(panel).toContainText(key.prefix);
  await expect(confirm).toHaveCount(0);
  await chooseKeyAction(panel, "Удалить");
  await confirm.click();
  await expect(panel).toHaveCount(0);
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(survivor.prefix);
  await expect(rows.getByRole("button", { name: /^Editor/ })).toBeFocused();
  expect({ reads, deletes }).toEqual({ reads: 1, deletes: 2 });
});

for (const status of ["revoked", "unavailable"] as const) {
  test(`a lost key deletion reply is checked without a second DELETE: ${status}`, async ({ page }) => {
    await workspace(page);
    const key = { id, name: "Editor", status: "active", prefix: "rlk_0123456789ab", operation_id: id,
      replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null,
      allowed_models: null, model_policy_revision: "0" };
    let deletes = 0, checks = 0;
    await page.route("**/api/hosted/v1/keys", route => route.fulfill({ json: envelope({ keys: deletes ? [] : [key], next_before: null }) }));
    await page.route(`**/api/hosted/v1/keys/${id}`, route => {
      expect(route.request().method()).toBe("DELETE");
      deletes++;
      return route.abort("failed");
    });
    await page.route(`**/api/hosted/v1/keys?operation_id=${id}`, route => {
      expect(route.request().method()).toBe("GET");
      checks++;
      return status === "revoked" ? route.fulfill({ json: envelope({ keys: [{ ...key, status }], next_before: null }) })
        : route.abort("failed");
    });
    await page.goto("/app/keys");
    const row = page.getByRole("row", { name: key.name, exact: true });
    await chooseKeyAction(row, "Удалить");
    await keyGroup(row).getByRole("button", { name: "Да, удалить" }).click();
    if (status === "unavailable") {
      await expect(page.getByRole("alert")).toContainText("Удаление ключа не подтверждено");
      await expect(row).toHaveCount(0);
      await expect(page.getByRole("button", { name: "Да, удалить" })).toHaveCount(0);
      await page.getByRole("button", { name: "Обновить список ключей" }).click();
    }
    await expect(page.getByText("Пока нет ключей.")).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
    expect({ checks, deletes }).toEqual({ checks: 1, deletes: 1 });
  });
}

test("a key deleted elsewhere disappears on detail refresh and cannot return through issuance recovery", async ({ page }) => {
  await workspace(page);
  const removed = { id, name: "Removed", status: "revoked", prefix: "rlk_0123456789ab", operation_id: id,
    replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000, last_request_at_s: null,
    allowed_models: null, model_policy_revision: "0" };
  const older = { ...removed, id: receipt.key_id, operation_id: receipt.key_id, name: "Older",
    status: "active", prefix: "rlk_a19e516a9a68" };
  let deleted = false;
  await page.route("**/api/hosted/v1/keys", route => {
    expect(route.request().method()).toBe("GET");
    return route.fulfill({ json: envelope(deleted ? { keys: [older], next_before: null }
      : { keys: [{ ...removed, status: "active" }], next_before: id }) });
  });
  await page.route(`**/api/hosted/v1/keys?operation_id=${id}`, route => {
    deleted = true;
    return route.fulfill({ json: envelope({ keys: [removed], next_before: null }) });
  });
  await page.route(`**/api/hosted/v1/keys?before=${id}`, route => route.fulfill({
    json: envelope({ keys: [older], next_before: null }),
  }));
  await page.goto("/app/keys");
  await page.getByRole("button", { name: /^Removed/ }).click();
  const survivor = page.getByRole("button", { name: /^Older/ });
  await expect(survivor).toBeFocused();
  const pending = `relay.pendingKey.${receipt.key_id}`;
  await page.evaluate(({ storage, op }) => sessionStorage.setItem(storage, op), { storage: pending, op: id });
  await page.reload();
  await expect(survivor).toBeVisible();
  await expect(page.getByRole("row", { name: removed.name })).toHaveCount(0);
  await expect(page.getByText(/Ключ (создан|выпущен|перевыпущен)/)).toHaveCount(0);
  expect(await page.evaluate(storage => sessionStorage.getItem(storage), pending)).toBeNull();
});

test("key details edit a precise limit and filter Usage by ID even for duplicate names", async ({ page }) => {
  await workspace(page);
  const key = { id: receipt.key_id, name: "Codex CLI", status: "active", prefix: "rlk_a19e516a9a68",
    operation_id: receipt.key_id, replaces_key_id: null, expires_at_s: Date.UTC(2030, 0, 1) / 1000,
    last_request_at_s: Date.UTC(2026, 11, 13, 22, 15) / 1000, allowed_models: null, model_policy_revision: "0",
    monthly_limit_micro_usd: "20000000" as string | null, month_utc: "2026-12", month_charged_micro_usd: "6420000",
    month_reserved_micro_usd: "1000000", budget_revision: "0" };
  const other = { ...key, id, operation_id: id, prefix: "rlk_0123456789ab" };
  await page.route("**/api/hosted/v1/keys", route => route.fulfill({ json: envelope({ keys: [other, key], next_before: null }) }));
  await page.route("**/api/hosted/v1/keys?operation_id=*", route => route.fulfill({
    json: envelope({ keys: [new URL(route.request().url()).searchParams.get("operation_id") === id ? other : key], next_before: null }),
  }));
  const writes: unknown[] = [];
  await page.route(`**/api/hosted/v1/keys/${key.id}/budget`, route => {
    const request = route.request(), body = request.postDataJSON();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    expect(request.method()).toBe("PUT");
    writes.push(body);
    key.monthly_limit_micro_usd = body.monthly_limit_micro_usd;
    key.budget_revision = String(writes.length);
    return route.fulfill({ json: envelope({ key }) });
  });
  await page.goto("/app/keys");
  const row = page.getByRole("row", { name: "Codex CLI" }).filter({ hasText: key.prefix });
  await expect(row.locator(".key-last time")).toContainText("01:15");
  const open = row.getByRole("button", { name: /^Codex CLI/ });
  await open.click();
  const panel = page.locator(".key-detail");
  await expect(panel).toContainText("Расход за декабрь");
  await expect(panel).toContainText("6,42");
  await expect(panel).toContainText("В резерве");
  await expect(panel.getByRole("link", { name: /Подключить/ })).toHaveAttribute("href", "/#connection");
  const dialog = page.getByRole("dialog", { name: "Лимит в месяц" });
  const input = dialog.getByRole("textbox", { name: "Лимит в месяц" });
  const save = dialog.getByRole("button", { name: "Сохранить", exact: true });
  for (const amount of ["9,25", "", "0,000001"]) {
    const trigger = panel.getByRole("button", { name: key.monthly_limit_micro_usd ? "Изменить лимит" : "Задать лимит" });
    await trigger.click();
    await expect(dialog).toHaveAccessibleDescription(key.name);
    await expect(input).toBeFocused();
    await expect(input).toHaveAccessibleDescription("USD");
    const unit = (await dialog.getByText("USD", { exact: true }).boundingBox())!;
    const field = (await input.boundingBox())!;
    expect(Math.abs(unit.y + unit.height / 2 - field.y - field.height / 2)).toBeLessThan(1);
    expect(unit.x + unit.width).toBeLessThan(field.x + field.width);
    await expect(save).toBeDisabled();
    await expect(dialog.locator("form p")).toHaveCount(0);
    if (!key.monthly_limit_micro_usd) {
      await expect(input).toHaveAttribute("placeholder", "Без лимита");
      await input.fill("0");
      await input.press("Tab");
      await expect(input).toHaveAttribute("aria-invalid", "true");
      await expect(save).toBeDisabled();
    }
    await input.fill(amount);
    const action = amount ? save : dialog.getByRole("button", { name: "Снять лимит" });
    await expect(action).toBeEnabled();
    expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    await action.click();
    await expect(dialog).toHaveCount(0);
    if (!amount) await expect(panel).toContainText("Без лимита");
  }
  expect(writes).toEqual([{ expected_revision: "0", monthly_limit_micro_usd: "9250000" },
    { expected_revision: "1", monthly_limit_micro_usd: null },
    { expected_revision: "2", monthly_limit_micro_usd: "1" }]);
  await panel.getByRole("button", { name: "К списку ключей" }).click();
  await expect(open).toBeFocused();
  await open.click();
  const read = page.waitForRequest(req => new URL(req.url()).pathname.endsWith("/usage/requests"));
  await panel.getByRole("link", { name: "Запросы" }).click();
  expect(new URL((await read).url()).searchParams.get("key_id")).toBe(receipt.key_id);
  await expect(page).toHaveURL(url => url.pathname === "/app/usage" && url.searchParams.get("key_id") === receipt.key_id);
});
