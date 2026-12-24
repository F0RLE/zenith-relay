import { expect, test, type Page } from "@playwright/test";
import { checkQuotaSignInChoices } from "@shared/test-fixtures/accountActions";
import { useEmbeddedOwner } from "../support/workspace";

const id = "01234567-89ab-4cde-8abc-0123456789ab";
const other = "fedcba98-7654-4cde-8abc-0123456789ab";
const revision = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const proxyId = "18fb3923-0b7f-44de-a070-a98f3c6adaaf";
const csrf = "a".repeat(64);
const base = "/api/hosted/v1/admin";
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: revision }, data });
const emptyQuota = { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false };
const account = {
  id, revision, label: "Fixture account", note: "", method: "siwc", exportable: true, enabled: true, in_pool: false,
  pool_eligible: true, models_ready: false, health: "unknown", state: "connected", plan: "plus",
  expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null, quota: emptyQuota,
};

async function mountSettings(page: Page, inventory: () => object, mode?: "strict" | "compatible") {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route(`**${base}/overview`, route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: csrf, connection_methods: ["api_key"], local_account_workspace: true,
    ...(mode && { desktop_auth: { strict: mode === "strict", installation: revision,
      grants: [{ id: other, public_key: "b".repeat(64) }] } }),
    runtime_workspace: true, session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route(`**${base}/local-accounts`, route => route.fulfill({ json: envelope(inventory()) }));
  await page.goto("/admin/connections?tab=accounts");
}

async function trustedPane(page: Page) {
  const callback = "http://localhost:1455/auth/callback?state=fixture&code=example";
  const approvals: string[] = [];
  await page.addInitScript(url => {
    const webview = Object.assign(new EventTarget(), {
      postMessage(input: { id: string; kind: string; method?: string }) {
        const send = (data: object) => webview.dispatchEvent(new MessageEvent("message", { data }));
        if (input.kind === "account-sign-in-open" && input.method === "excel_bps") {
          window.dispatchEvent(new Event("fixture-open"));
          send({ kind: "account-sign-in", id: input.id, status: "ready" });
          window.addEventListener("fixture-failed", () =>
            send({ kind: "account-sign-in", id: input.id, status: "failed" }), { once: true });
          window.addEventListener("fixture-return", () =>
            send({ kind: "account-sign-in", id: input.id, status: "callback", url }), { once: true });
        } else if (input.kind === "desktop-auth-key" || input.kind === "desktop-auth-approve") {
          queueMicrotask(() => send({ kind: "desktop-auth-result", id: input.id,
            value: input.kind === "desktop-auth-key" ? "b".repeat(64) : "c".repeat(128) }));
        }
      },
    });
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: {
      integrated: true, desktopAuthorization: 1, nativeAccountSignIn: 1, locale: "ru",
    } });
    const host = window as Window & { chrome?: object };
    Object.assign(host.chrome ??= {}, { webview });
  }, callback);
  await page.route(`**${base}/desktop-auth/challenge`, route => {
    const intent = route.request().postDataJSON();
    expect(intent.grant).toBe(other);
    expect(intent.installation).toBe(revision);
    expect(intent.method).toBe("POST");
    approvals.push(intent.path);
    return route.fulfill({ json: envelope({ ...intent, id: approvals.length === 1 ? revision : proxyId,
      origin: new URL(route.request().url()).origin, expires_at_ms: Date.now() + 30_000 }) });
  });
  return { approvals, callback };
}

const quotaInventory = () => ({
  sign_in_methods: ["siwc", "codex", "excel_bps"],
  items: [{ ...account, plan: null, methods: ["siwc", "excel_bps"], quota_sign_in_methods: ["excel_bps"] }],
});

test("an untrusted Embedded pane cannot offer primary or quota sign-in after authorization fails", async ({ page }) => {
  await useEmbeddedOwner(page);
  await mountSettings(page, () => ({
    sign_in_methods: ["siwc", "excel_bps"],
    items: [{ ...account, health: "unhealthy", last_error_code: "upstream_unauthorized", quota_sign_in_methods: ["excel_bps"] }],
  }), "strict");
  const card = page.getByRole("article", { name: account.label });
  await expect(card.getByRole("status")).toHaveText("Ошибка авторизации");
  await expect(card.locator(".owner-account-quota button")).toHaveCount(0);
  await card.getByRole("button", { name: /^Действия.*Fixture account/ }).click();
  await expect(page.getByRole("menuitem", { name: "Войти заново" })).toHaveCount(0);
});

test("activation explains the missing sign-in and a required proxy never falls back to a tab", async ({ page, context }) => {
  const { approvals } = await trustedPane(page);
  await page.route(`**${base}/desktop-auth/enable/options`, route => {
    expect(route.request().headers()["x-relay-challenge"]).toBe(revision);
    return route.fulfill({ status: 409, json: { error: { code: "desktop_sign_in_required" } } });
  });
  await page.route(`**${base}/local-accounts/sign-in`, route => {
    expect(route.request().headers()["x-relay-challenge"]).toBe(proxyId);
    return route.fulfill({ status: 409, json: { error: { code: "private_route_unavailable" } } });
  });
  await mountSettings(page, quotaInventory, "compatible");
  await page.getByText("Доверенные приложения", { exact: true }).click();
  await page.getByRole("button", { name: "Разрешить вход только из приложения" }).click();
  await page.getByRole("button", { name: "Навсегда отключить вход к провайдерам из браузера" }).click();
  await page.getByRole("button", { name: "Показать ошибку" }).click();
  await expect(page.getByRole("dialog").getByRole("alert")).toContainText("Сначала войдите к провайдеру");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Войти заново через Excel" }).click();
  await expect(page.getByText(/Окно входа не может использовать прокси/)).toBeVisible();
  await expect(page.getByRole("dialog").locator('.oauth-page-slot, a[target="_blank"], input[name="callback"]')).toHaveCount(0);
  expect(context.pages()).toHaveLength(1);
  expect(approvals).toEqual(["admin/desktop-auth/enable/options", "admin/local-accounts/sign-in"]);
});

test("trusted Embedded opens Excel for SIWC quota and approves only the intercepted return", async ({ page, context }) => {
  const root = "admin/local-accounts/sign-in";
  const { approvals, callback } = await trustedPane(page);
  let completed = false;
  await page.route(`**${base}/local-accounts/sign-in`, route => {
    expect(route.request().headers()["x-relay-challenge"]).toBe(revision);
    expect(route.request().headers()["x-relay-signature"]).toBe("c".repeat(128));
    expect(route.request().postDataJSON()).toEqual({
      connector_id: "openai.excel_bps", link_to: { id, revision, quota_only: true },
    });
    return route.fulfill({ json: envelope({ id: revision, connector_id: "openai.excel_bps",
      url: "https://auth.openai.com/api/accounts/authorize?state=fixture", expires_at_ms: Date.now() + 90_000,
      native_callback: true, manual_callback: false }) });
  });
  await page.route(`**${base}/local-accounts/sign-in/${revision}/callback`, route => {
    expect(route.request().headers()["x-relay-challenge"]).toBe(proxyId);
    expect(route.request().headers()["x-relay-signature"]).toBe("c".repeat(128));
    expect(route.request().postDataJSON()).toEqual({ url: callback });
    completed = true;
    return route.fulfill({ status: 204 });
  });
  await page.route(`**${base}/local-accounts/sign-in/${revision}`, route =>
    route.fulfill({ json: envelope(completed ? { status: "completed", account_id: other } : { status: "pending" }) }));
  await mountSettings(page, quotaInventory, "strict");
  const card = page.locator(".local-account-card");
  await card.getByRole("button", { name: "Войти заново через Excel" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.locator(".oauth-page-slot")).toBeVisible();
  await expect(dialog.locator(".oauth-page-slot")).toBeEmpty();
  await expect(dialog.locator('a[target="_blank"], input[name="callback"], .oauth-open-browser')).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: /Копировать ссылку/ })).toHaveCount(0);
  expect(context.pages()).toHaveLength(1);
  await page.evaluate(() => window.dispatchEvent(new Event("fixture-return")));
  await expect.poll(() => completed).toBe(true);
  await expect(dialog).toHaveCount(0);
  await expect(card.getByRole("combobox")).toContainText("SIWC");
  expect(approvals).toEqual([root, `${root}/${revision}/callback`]);
});

test("standalone Hosted offers transfers and saved routes without provider sign-in", async ({ page }) => {
  await page.route(`**${base}/local-accounts/${id}/route`, route =>
    route.fulfill({ status: 404, json: { error: { code: "local_account_route_missing" } } }));
  await mountSettings(page, quotaInventory);
  const card = page.getByRole("article", { name: account.label });
  await expect(card).toBeVisible();
  await expect(page.getByRole("button", { name: "Импорт", exact: true })).toBeEnabled();
  await expect(page.getByRole("button", { name: /^Войти/ })).toHaveCount(0);
  await expect(card.getByRole("group", { name: "Войти для квоты" })).toHaveCount(0);
  await card.getByRole("combobox", { name: "Авторизация" }).click();
  await expect(page.getByRole("listbox", { name: "Авторизация" }).getByRole("option")).toHaveText(["SIWC", "Excel"]);
  // A route removed since the last read is not an invitation to start sign-in.
  await page.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(page.getByRole("button", { name: "Показать ошибку" })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await card.getByRole("button", { name: /^Действия.*Fixture account/ }).click();
  await expect(page.getByRole("menuitem", { name: "Экспорт", exact: true })).toBeEnabled();
  await expect(page.getByRole("menuitem", { name: /^Войти/ })).toHaveCount(0);
});

test("standalone Hosted does not warn about an empty sign-in catalog", async ({ page }) => {
  await mountSettings(page, () => ({ items: [account], account_connectors: [] }));
  await expect(page.getByRole("article", { name: account.label })).toBeVisible();
  await expect(page.getByText(/Нет совместимых способов входа/)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Импорт", exact: true })).toBeEnabled();
});

test("SIWC quota sign-in targets the linked reader without changing the selected route", async ({ page }, info) => {
  await useEmbeddedOwner(page);
  const attempts: unknown[] = [];
  await page.route(`**${base}/local-accounts/sign-in`, route => {
    attempts.push(route.request().postDataJSON());
    return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
  });
  await mountSettings(page, () => ({
    sign_in_methods: ["siwc", "codex", "excel_bps"],
    items: [{ ...account, plan: null, methods: ["siwc", "excel_bps"], quota_sign_in_methods: ["codex", "excel_bps"] }],
  }));
  const card = page.locator(".local-account-card");
  const actions = card.getByRole("group", { name: "Войти для квоты" });
  await expect(card.locator(".owner-account-plan")).toHaveCount(0);
  await expect(card.getByRole("combobox")).toContainText("SIWC");
  await card.screenshot({ path: info.outputPath("quota-sign-in.png"), animations: "disabled" });
  await checkQuotaSignInChoices(actions, expect);
  expect(attempts).toHaveLength(0);
  await actions.getByRole("button", { name: "Войти заново через Excel" }).click();
  await expect.poll(() => attempts).toEqual([{ method: "excel_bps", link_to: { id, revision, quota_only: true } }]);
  await expect(card).toHaveCount(1);
  await expect(card.locator('[role="combobox"]')).toContainText("SIWC");
});

for (const outcome of ["pane", "approval"] as const) {
  test(`trusted Embedded cancels a failed ${outcome} before retrying without a browser`, async ({ page, context }) => {
    const { approvals } = await trustedPane(page);
    const path = `${base}/local-accounts/sign-in`;
    let cancellations = 0;
    let callbacks = 0;
    let starts = 0;
    await page.route(`**${path}`, route => {
      if (++starts > 1) return route.fulfill({ status: 409, json: { error: { code: "local_account_changed" } } });
      return route.fulfill({ json: envelope({
        id: revision, connector_id: "openai.excel_bps", native_callback: true, manual_callback: false,
        url: "https://auth.openai.com/api/accounts/authorize?state=fixture", expires_at_ms: Date.now() + 90_000,
      }) });
    });
    await page.route(`**${path}/${revision}`, route => {
      if (route.request().method() !== "DELETE") return route.fulfill({ json: envelope({ status: "pending" }) });
      cancellations++;
      return route.fulfill({ status: 204 });
    });
    await page.route(`**${path}/${revision}/callback`, route => {
      callbacks++;
      return route.fulfill({ status: 204 });
    });
    await mountSettings(page, quotaInventory, "strict");
    await page.getByRole("button", { name: "Войти заново через Excel" }).click();
    const dialog = page.getByRole("dialog");
    await expect(dialog.locator(".oauth-page-slot")).toBeVisible();
    await expect(dialog.locator(".oauth-page-slot")).toBeEmpty();
    if (outcome === "approval") {
      await page.route(`**${base}/desktop-auth/challenge`, route => route.abort("failed"), { times: 1 });
    }
    await page.evaluate(name => window.dispatchEvent(new Event(name)), outcome === "pane" ? "fixture-failed" : "fixture-return");
    await expect.poll(() => cancellations).toBe(1);
    await expect(dialog.getByRole("alert")).toBeVisible();
    await expect(dialog).not.toContainText(/в браузере/);
    await expect(dialog.locator('.oauth-page-slot, a[target="_blank"], input[name="callback"]')).toHaveCount(0);
    await dialog.getByRole("button", { name: /Excel/ }).click();
    await expect.poll(() => starts).toBe(2);
    expect(approvals).toEqual(["admin/local-accounts/sign-in", "admin/local-accounts/sign-in"]);
    expect(callbacks).toBe(0);
    expect(context.pages()).toHaveLength(1);
  });
}

for (const outcome of ["lost", "rejected"] as const) {
  test(`trusted Embedded never reopens a consumed pane after a ${outcome} callback response`, async ({ page, context }) => {
    const { approvals } = await trustedPane(page);
    await page.addInitScript(() => window.addEventListener("fixture-open", () => {
      sessionStorage.setItem("opened", String(Number(sessionStorage.getItem("opened")) + 1));
    }));
    let callbacks = 0;
    let saved = false;
    const path = `${base}/local-accounts/sign-in`;
    await page.route(`**${path}`, route => route.fulfill({ json: envelope({
      id: revision, connector_id: "openai.excel_bps", native_callback: true, manual_callback: false,
      url: "https://auth.openai.com/api/accounts/authorize?state=fixture", expires_at_ms: Date.now() + 90_000,
    }) }));
    await page.route(`**${path}/${revision}/callback`, route => {
      callbacks++;
      return outcome === "lost" ? route.abort("failed")
        : route.fulfill({ status: 400, json: { error: { code: "invalid_callback" } } });
    });
    await page.route(`**${path}/${revision}`, route => route.request().method() === "DELETE"
      ? route.fulfill({ status: 204 })
      : route.fulfill({ json: envelope(saved ? { status: "completed", account_id: other } : { status: "pending" }) }));
    await mountSettings(page, quotaInventory, "strict");
    await page.locator(".local-account-card").getByRole("button", { name: "Войти заново через Excel" }).click();
    const dialog = page.getByRole("dialog");
    await expect.poll(() => page.evaluate(() => sessionStorage.getItem("opened"))).toBe("1");
    await page.evaluate(() => window.dispatchEvent(new Event("fixture-return")));
    await expect.poll(() => callbacks).toBe(1);
    await expect(dialog.locator(".oauth-page-slot")).toHaveCount(0);
    if (outcome === "lost") {
      await expect(dialog.getByRole("timer")).toBeVisible();
      saved = true;
      await expect(dialog).toHaveCount(0);
    } else {
      await expect(dialog.getByRole("timer")).toHaveCount(0);
      await expect(dialog.getByRole("alert")).toBeVisible();
    }
    expect(await page.evaluate(() => sessionStorage.getItem("opened"))).toBe("1");
    expect(approvals).toHaveLength(2);
    expect(callbacks).toBe(1);
    expect(context.pages()).toHaveLength(1);
  });
}

test("a linked Excel timeout keeps the refresh action instead of prompting for another login", async ({ page }) => {
  const reader = { method: "excel_bps", access_only_expires_at_ms: null, subscription_until_ms: null, display_eligible: true,
    quota: { ...emptyQuota, error: { code: "quota_timeout", occurredAtMs: Date.now() } } };
  let refreshed = false;
  await page.route(`**${base}/local-accounts/${id}/settings`, route => {
    expect(route.request().postDataJSON()).toEqual({ revision, action: "refresh" });
    refreshed = true;
    return route.fulfill({ status: 204 });
  });
  await mountSettings(page, () => ({
    sign_in_methods: ["siwc", "codex", "excel_bps"],
    items: [{ ...account, methods: ["siwc", "excel_bps"], linked_quota_readers: [reader] }],
  }));
  const card = page.locator(".local-account-card");
  await expect(card.locator(".owner-quota-empty")).toHaveText("Не удалось обновить квоты");
  await expect(card.locator(".account-quota-sign-in")).toHaveCount(0);
  await card.getByRole("button", { name: "Обновить", exact: true }).click();
  await expect.poll(() => refreshed).toBe(true);
});

test("SIWC retry stays on the status icon without zeroing the Excel meter", async ({ page }) => {
  const now = Date.now();
  await mountSettings(page, () => ({ items: [{
    ...account, in_pool: true, pool_status: "waiting", siwc_retry_at_ms: now + 1_800_000,
    methods: ["siwc", "excel_bps"], linked_quota_readers: [{
      method: "excel_bps", access_only_expires_at_ms: null, subscription_until_ms: null, display_eligible: true,
      quota: { ...emptyQuota, updatedAtMs: now, primary: {
        kind: "primary", windowMinutes: 300, availableBasisPoints: 100, observedAtMs: now, resetAtMs: now + 7_200_000,
      } },
    }],
  }] }));
  const card = page.getByRole("article", { name: account.label, exact: true });
  const icon = card.getByRole("img", { name: /^Лимит SIWC достигнут · Повтор после / });
  await expect(icon).toBeVisible();
  await icon.focus();
  await expect(page.getByRole("tooltip")).toContainText("Повтор после");
  await expect(card.getByRole("meter", { name: /Квота из Excel/ })).toHaveAttribute("aria-valuenow", "1");
});

test("SIWC shows a linked reader without changing its sign-in or inventing counters", async ({ page }) => {
  const now = Date.now();
  const weekly = (availableBasisPoints: number, observedAtMs = now - 30_000) => ({
    kind: "secondary", availableBasisPoints, explicitlyFull: null, windowMinutes: 10080,
    observedAtMs, resetAtMs: now + 3_600_000,
  });
  const reader = (method: "excel_bps" | "codex", available: number | null, observedAt?: number, eligible = true) => ({
    method, access_only_expires_at_ms: null, subscription_until_ms: null, display_eligible: eligible,
    quota: { ...emptyQuota, secondary: available == null ? null : weekly(available, observedAt), updatedAtMs: now - 30_000 },
  });
  let readers = [reader("excel_bps", 0), reader("codex", 7400)];
  let tokenEnd = now - 10_000;
  const subscriptionEnd = now + 10 * 86_400_000;
  const linked = {
    method: "excel_bps", plan: "plus", active_until_ms: subscriptionEnd,
    observed_at_ms: now - 15_000, access_only_expires_at_ms: null,
  };
  await page.route(`**${base}/local-accounts/${id}/settings`, route => {
    expect(route.request().postDataJSON()).toEqual({ revision, action: "refresh" });
    tokenEnd = now + 44 * 60_000;
    // The quota and subscription rows need not use the same reader.
    readers = [reader("excel_bps", null), reader("codex", 7400, now - 21 * 60_000)];
    return route.fulfill({ status: 204 });
  });
  await mountSettings(page, () => ({ items: [
    { ...account, plan: null, expires_at_ms: tokenEnd, methods: ["siwc", "excel_bps", "codex"],
      linked_quota_readers: readers, linked_subscriptions: [linked] },
    { ...account, id: other, method: "excel_bps", label: "Pending Excel",
      subscription_until_ms: subscriptionEnd + 86_400_000 },
  ] }));
  const card = page.getByRole("article", { name: account.label, exact: true });
  const pending = page.getByRole("article", { name: "Pending Excel", exact: true });
  await expect(pending.getByText("Квоты ещё не получены")).toBeVisible();
  await expect(pending.getByRole("meter")).toHaveCount(0);
  await expect(pending.locator(".owner-account-subscription time")).toHaveAttribute("datetime",
    new Date(subscriptionEnd + 86_400_000).toISOString());
  await expect(card.getByRole("combobox")).toContainText("SIWC");
  await expect(card.locator(".owner-account-plan")).toHaveText("Plus");
  const token = card.locator(".owner-account-token");
  const subscription = card.locator(".owner-account-subscription");
  await expect(token).toHaveText("Ожидает обновления");
  await expect(subscription.locator("time")).toHaveAttribute("datetime", new Date(subscriptionEnd).toISOString());
  await expect(subscription).toHaveAttribute("data-relay-tooltip", /^Источник: Excel · \d/);
  await expect(card.getByRole("meter", { name: /Квота из Excel/ })).toHaveAttribute("aria-valuenow", "0");
  await expect(card.getByRole("img", { name: "Общая недельная квота исчерпана" })).toBeVisible();
  await card.getByRole("button", { name: "Обновить", exact: true }).click();
  await expect(token).toHaveText(/\d+ мин/);
  await expect(subscription.locator("time")).toHaveAttribute("datetime", new Date(subscriptionEnd).toISOString());
  await expect(card.getByRole("meter", { name: /Квота из Codex/ })).toHaveAttribute("aria-valuenow", "74");
  await expect(card.locator(".owner-quota-meter")).toHaveAttribute("data-stale", "true");
  await expect(card.getByRole("combobox")).toContainText("SIWC");
});

test("separate card probes keep progress, fractional meters and failures on the right account", async ({ page }) => {
  const now = Date.now();
  const items = [id, other].map((key, index) => ({
    ...account, id: key, label: `Test ${index}`, method: "excel_bps",
    expires_at_ms: index ? now + 60_000 : now - 1000, token_renewing: index === 1,
    quota: { ...emptyQuota, updatedAtMs: now, primary: { kind: "primary", windowMinutes: 300,
      availableBasisPoints: index ? 9999 : 1, observedAtMs: now, resetAtMs: now + 60_000 } },
  }));
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  let calls = 0;
  await page.route(`**${base}/local-accounts/${id}/settings`, async route => {
    calls++;
    await pending;
    return route.fulfill({ status: 503, json: { error: { code: "local_account_refresh_failed" } } });
  });
  await page.route(`**${base}/local-accounts/${other}/settings`, route => route.fulfill({ status: 204 }));
  await mountSettings(page, () => ({ items }));
  const cards = page.locator(".local-account-card");
  await expect(cards.locator(".owner-quota-meter strong")).toHaveText(["<1%", ">99%"]);
  await expect(cards.getByRole("meter").first()).toHaveAttribute("aria-valuenow", "0.01");
  const tokens = cards.locator(".owner-account-token");
  await expect(tokens).toHaveText(["Ожидает обновления", "Обновляем токен"]);
  await expect(tokens.last()).toHaveAttribute("aria-busy", "true");
  const buttons = cards.getByRole("button", { name: "Обновить", exact: true });
  try {
    await buttons.first().click();
    await expect(buttons.first()).toHaveAttribute("aria-busy", "true");
    await expect(tokens.first()).toHaveAttribute("data-token-state", "retry");
    items[1]!.token_renewing = false;
    await buttons.last().click();
    await expect(buttons.last()).toBeEnabled();
    await expect(tokens.last()).not.toHaveAttribute("aria-busy", "true");
    await expect(tokens.last()).not.toHaveText("Обновляем токен");
    await expect(buttons.first()).toBeDisabled();
  } finally { release(); }
  await expect(buttons.first()).toHaveAttribute("data-failed", "true");
  await buttons.last().click();
  await expect(buttons.last()).toBeEnabled();
  await expect(buttons.first()).toHaveAttribute("data-failed", "true");
  expect(calls).toBe(1);
});

test("account proxy matches Desktop routes and saves only the selected option", async ({ page }, info) => {
  const endpoint = "http://proxy.example.test:8080";
  const manual = "http://fixture:synthetic@manual.example.test:8080";
  let current: string | null = null;
  let assigned: string | undefined;
  let proxyListed = true;
  const writes: unknown[] = [];
  await page.route(`**${base}/proxies`, route => route.fulfill({ json: envelope({
    items: proxyListed ? [{ id: proxyId, endpoint, label: "Fixture proxy", source_count: 0 }]
      : [{ id: other, endpoint: "http://another.example.test:8080", label: "Other proxy", source_count: 0 }],
  }) }));
  await page.route(`**${base}/local-accounts/${id}/settings`, route => {
    const command = route.request().postDataJSON();
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    writes.push(command);
    assigned = command.action === "stored_proxy" || command.action === "automatic_proxy" ? proxyId : undefined;
    current = assigned ? endpoint : command.url ? "http://manual.example.test:8080" : null;
    return route.fulfill({ status: 204 });
  });
  await mountSettings(page, () => ({ saved_proxy_routes: true, items: [
    { ...account, proxy_endpoint: current, proxy_id: assigned },
  ] }));
  const menu = page.getByRole("button", { name: `Действия: ${account.label}`, exact: true });
  const open = async (route: RegExp) => {
    await menu.click();
    await page.getByRole("menuitem", { name: route }).click();
    const dialog = page.getByRole("dialog", { name: "Прокси аккаунта" });
    await expect(dialog.getByRole("heading", { name: "Прокси аккаунта" })).toBeVisible();
    await expect(dialog).toHaveAccessibleDescription(account.label);
    return dialog;
  };
  let dialog = await open(/^Прокси: /);
  const save = () => dialog.getByRole("button", { name: "Сохранить", exact: true }).click();
  const chooseStored = () => dialog.getByRole("radio", { name: "Выбрать из хранилища", exact: true });
  await expect(dialog.getByRole("radio")).toHaveCount(4);
  await expect(chooseStored()).toBeEnabled();
  await expect(dialog.getByRole("radio", { name: "Без прокси", exact: true })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(dialog.getByRole("radio", { name: /Назначить автоматически/ })).toBeChecked();
  await page.keyboard.press("ArrowDown");
  await expect(chooseStored()).toBeChecked();
  const picker = dialog.getByRole("combobox", { name: "Выбрать из хранилища" });
  await expect(picker).toHaveText(/Fixture proxy/);
  await picker.click();
  await expect(page.getByRole("option", { name: /Fixture proxy/ })).toContainText(endpoint);
  await page.keyboard.press("Escape");
  await expect(dialog.locator(".dialog-footer").getByRole("button")).toHaveCount(2);
  expect(await dialog.evaluate(element => {
    const r = element.getBoundingClientRect();
    return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight &&
      [...element.querySelectorAll(".dialog-body, .dialog-footer, fieldset")].every(node => node.scrollWidth <= node.clientWidth + 1);
  })).toBe(true);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: info.outputPath("account-proxy.png"), animations: "disabled" });
  await save();
  await expect(dialog).toHaveCount(0);
  await expect(menu).toBeFocused();

  dialog = await open(/^Прокси: proxy.example.test/);
  await expect(chooseStored()).toBeChecked();
  await dialog.getByRole("radio", { name: "Без прокси", exact: true }).check();
  await save();
  await expect(dialog).toHaveCount(0);

  dialog = await open(/^Прокси: Напрямую/);
  await dialog.getByRole("radio", { name: /Назначить автоматически/ }).check();
  await save();
  await expect(dialog).toHaveCount(0);

  // Removing a vault entry does not replace the pinned route in the editor.
  proxyListed = false;
  dialog = await open(/^Прокси: proxy.example.test/);
  await expect(chooseStored()).toBeChecked();
  await expect(dialog.getByRole("combobox", { name: "Выбрать из хранилища" })).toHaveText(endpoint);
  await expect(dialog.getByText(/Прокси недоступен/)).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Сохранить", exact: true })).toBeDisabled();
  await dialog.getByRole("radio", { name: "Добавить новый прокси", exact: true }).check();
  const input = dialog.getByLabel("Адрес прокси", { exact: true });
  await expect(input).toHaveAttribute("type", "password");
  await expect(input).toHaveValue("");
  await input.fill(manual);
  await input.press("Enter");
  await expect(dialog).toHaveCount(0);
  expect(writes).toEqual([
    { revision, action: "stored_proxy", proxy_id: proxyId },
    { revision, action: "proxy", url: null },
    { revision, action: "automatic_proxy" },
    { revision, action: "proxy", url: manual },
  ]);
});
