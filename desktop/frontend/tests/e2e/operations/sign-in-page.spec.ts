import { expect, test, type Page } from "../../support/bun-playwright";
import { checkLoginCodeLayout } from "@shared/test-fixtures/accountActions";
import type { OAuthViewBounds, ProxyPoolSummary, RuntimeSnapshot, SignInNetwork } from "@/features/relay/api/types";
import { emitTauriEvent, failProxyPoolReads, installTauriMock } from "../tauri-mock";

function invokes(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }>;
  }).__TAURI_TEST_INVOKES__);
}

async function openSignIn(page: Page, locale: "en" | "ru" = "en") {
  const connections = locale === "ru" ? "Подключения" : "Connections";
  await page.goto("/");
  await page.getByRole("button", { name: connections, exact: true }).click();
  return showSignIn(page, locale);
}

async function showSignIn(page: Page, locale: "en" | "ru") {
  const signIn = locale === "ru" ? "Войти" : "Sign in";
  await page.getByRole("button", { name: signIn, exact: true }).first().click();
  return page.getByRole("dialog", { name: signIn, exact: true });
}

test.use({ deviceScaleFactor: 1.5 });

test("a backdrop click leaves sign-in open without clearing the draft", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  const dialog = await openSignIn(page);
  await expect(dialog.getByRole("button", { name: "Open sign-in page" })).toBeEnabled();
  await dialog.getByRole("button", { name: "Sign-in details", exact: true }).click();
  const email = dialog.getByLabel("Email", { exact: true });
  await email.fill("draft@example.test");

  await page.locator(".relay-modal-backdrop").filter({ has: dialog }).click({ position: { x: 4, y: 4 } });
  await expect(dialog).toBeVisible();
  await expect(email).toHaveValue("draft@example.test");
  await expect(email).toBeFocused();
  const cancellations = async () => (await invokes(page)).filter(({ command }) => command === "cancel_codex_oauth").length;
  expect(await cancellations()).toBe(0);

  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await cancellations()).toBe(0);
});

test("the native pane follows resize, yields to the proxy picker and help, and hides on completion", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  const dialog = await openSignIn(page);
  const panel = dialog.getByRole("region", { name: "Sign-in page" });
  const placement = async () => (await invokes(page)).findLast(({ command }) => command === "update_codex_oauth_view")?.args.bounds as OAuthViewBounds | null | undefined;
  await expect(panel).toHaveCount(0);
  const compact = (await dialog.boundingBox())!;
  expect(compact.width).toBeLessThanOrEqual(480);
  expect(await placement()).toBeUndefined();
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeVisible();
  expect((await dialog.boundingBox())!.width).toBeGreaterThan(compact.width);
  const first = await panel.locator(".oauth-page-slot").boundingBox();
  expect(Math.abs((await placement())!.width - first!.width * 1.5)).toBeLessThan(2);
  expect(first!.x).toBeGreaterThan((await dialog.locator(".oauth-waiting").boundingBox())!.x);
  await page.setViewportSize({ width: 840, height: 560 });
  await expect.poll(async () => (await placement())?.width).toBeLessThan(first!.width * 1.5);
  const proxy = dialog.getByRole("button", { name: "Sign in with a proxy" });
  await proxy.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Sign in with a proxy");
  await proxy.click();
  const picker = page.getByRole("dialog", { name: "Sign in with a proxy" });
  await expect(picker).toBeVisible();
  await expect.poll(placement).toBeNull();
  const radios = picker.getByRole("radio");
  const signIn = picker.getByRole("button", { name: "Sign in", exact: true });
  await expect(signIn).toBeDisabled();
  await radios.first().focus();
  await page.keyboard.press("ArrowDown");
  await expect(radios.nth(1)).toBeChecked();
  await expect(radios.nth(1)).toBeFocused();
  await expect(signIn).toBeEnabled();
  const cancel = picker.getByRole("button", { name: "Cancel", exact: true });
  expect((await signIn.boundingBox())!.y).toBeCloseTo((await cancel.boundingBox())!.y);
  await cancel.click();
  await expect(proxy).toBeFocused();
  await expect.poll(placement).not.toBeNull();
  const helpTrigger = dialog.getByRole("button", { name: "Sign-in methods", exact: true });
  await helpTrigger.press("Enter");
  const help = page.getByRole("dialog", { name: "Sign-in methods", exact: true });
  await expect(help.getByRole("listitem").locator("strong")).toHaveText(["SIWC", "Excel", "Codex"]);
  await expect.poll(placement).toBeNull();
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
  await expect(helpTrigger).toBeFocused();
  await expect.poll(placement).not.toBeNull();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(panel).toHaveCount(0);
  await expect.poll(placement).toBeNull();
});

test("opening the form, switching methods, choosing a proxy and cancelling keep sign-in notes", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 1 });
  await page.addInitScript(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let attempt = 0;
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      return command === "start_codex_oauth" ? { ...result as object, loginId: `oauth_synthetic_${++attempt}` } : result;
    };
  });
  const dialog = await openSignIn(page);
  const notes = dialog.getByRole("button", { name: "Sign-in details", exact: true });
  await notes.click();
  await expect(dialog.getByLabel("Phone", { exact: true })).toHaveCount(0);
  const fields = [
    ["Email", "draft@example.test"],
    ["Password", "synthetic-draft"],
    ["2FA secret", "GEZDGNBVGY3TQOJQ"],
  ].map(([name, value]) => ({ input: dialog.getByLabel(name!, { exact: true }), value: value! }));
  for (const { input, value } of fields) await input.fill(value);
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByText("SIWC", { exact: true }).click();
  await expect(dialog.getByRole("region", { name: "Sign-in page" })).toHaveCount(0);
  await expect(dialog.getByRole("timer")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Open sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  const calls = await invokes(page);
  expect(calls.filter(({ command }) => command === "start_codex_oauth")).toHaveLength(1);
  expect(calls.findLast(({ command }) => command === "cancel_codex_oauth")?.args.loginId).toBe("oauth_synthetic_1");
  expect(calls.findLast(({ command }) => command === "update_codex_oauth_view")?.args).toMatchObject({
    loginId: "oauth_synthetic_1", bounds: null,
  });
  expect(calls.some(({ command, args }) => command === "update_codex_oauth_view" && args.loginId === "oauth_synthetic_2")).toBe(false);
  await notes.click();
  await notes.click();
  await dialog.getByRole("button", { name: "Edit", exact: true }).click();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByRole("button", { name: "Sign in with a proxy" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await showSignIn(page, "en");
  await dialog.getByRole("button", { name: "Edit", exact: true }).click();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
});

test("left-click uses the only compatible proxy from the fresh pool", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  const dialog = await openSignIn(page);
  await page.evaluate(() => {
    const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } };
    const original = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await original(command, args, options);
      if (command !== "get_local_proxy_pool") return result;
      const pool = result as ProxyPoolSummary;
      return { ...pool, entries: pool.entries.map((entry, i) =>
        ({ ...entry, endpoint: entry.endpoint.replace("http://", i === 0 ? "socks5://" : "https://") })) };
    };
  });
  await dialog.getByRole("button", { name: "Sign in with a proxy" }).click();
  await expect.poll(async () => (await invokes(page)).findLast(({ command }) => command === "start_codex_oauth")?.args)
    .toMatchObject({ proxyId: "proxy_synthetic_2", presentation: { embedded: true, openWindow: true } });
  await expect(page.getByRole("dialog", { name: "Sign in with a proxy" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
});

test("right-click still uses a remembered compatible proxy without a picker", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  const dialog = await openSignIn(page);
  await page.evaluate(() => localStorage.setItem("relay.signInProxyId", "proxy_synthetic_2"));
  await dialog.getByRole("button", { name: "Sign in with a proxy" }).click({ button: "right" });
  await expect.poll(async () => (await invokes(page)).findLast(({ command }) => command === "start_codex_oauth")?.args)
    .toMatchObject({ proxyId: "proxy_synthetic_2", presentation: { embedded: true, openWindow: true } });
  await expect(page.getByRole("dialog", { name: "Sign in with a proxy" })).toHaveCount(0);
  await expect(page.getByRole("menu")).toHaveCount(0);
});

for (const cancel of [false, true]) {
  test(`sign-in proxy read recovery ${cancel ? "discards a late result after Escape" : "keeps the draft and waits for confirmation"}`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 840, height: 560 });
    await installTauriMock(page, { locale: "ru", theme: cancel ? "light" : "dark", populated: true, proxyCount: 1 });
    const dialog = await openSignIn(page, "ru");
    const storage = await failProxyPoolReads(page);
    const opener = dialog.getByRole("button", { name: "Войти с прокси", exact: true });
    await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
    const email = dialog.getByLabel("Почта", { exact: true });
    await email.fill("draft@example.test");
    await opener.press("Enter");
    const picker = page.getByRole("dialog", { name: "Войти с прокси", exact: true });
    await expect(picker.getByRole("alert")).toBeVisible();
    const retry = picker.getByRole("button", { name: "Повторить", exact: true });
    await expect(retry).toBeInViewport({ ratio: 1 });
    if (!cancel) await picker.screenshot({ path: testInfo.outputPath("sign-in-proxy-retry.png"), scale: "css" });

    await storage.hold();
    await retry.press("Enter");
    await expect(retry).toBeDisabled();
    if (cancel) {
      await page.keyboard.press("Escape");
      await expect(picker).toHaveCount(0);
    }
    await storage.restore();
    const starts = async () => (await invokes(page)).filter(({ command }) => command === "start_codex_oauth");
    if (cancel) {
      await expect(opener).toBeEnabled();
      await expect(opener).toBeFocused();
      await expect(picker).toHaveCount(0);
      expect(await starts()).toHaveLength(0);
    } else {
      await expect(picker.getByRole("alert")).toHaveCount(0);
      const proxy = picker.getByRole("radio");
      const signIn = picker.getByRole("button", { name: "Войти", exact: true });
      await expect(proxy).toHaveCount(1);
      expect(await starts()).toHaveLength(0);
      await expect(signIn).toBeDisabled();
      await proxy.press("Space");
      await signIn.press("Enter");
      await expect(picker).toHaveCount(0);
      await expect.poll(async () => (await starts()).at(-1)?.args.proxyId).toBe("proxy_synthetic_1");
    }
    await expect(email).toHaveValue("draft@example.test");
  });
}

test("an expired sign-in retires page recovery and restores focus on close", async ({ page }, testInfo) => {
  await installTauriMock(page, { populated: false, locale: "en", theme: "light" });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  const loginId = "oauth_synthetic";
  await emitTauriEvent(page, "relay-oauth-status", {
    loginId, status: "pending", signInPage: { generation: 1, issue: "account_diactivated" },
  });
  const unconfirmed = page.getByRole("dialog", { name: "Account may be deactivated" });
  await expect(unconfirmed.getByRole("alert")).toContainText("Deactivation is unconfirmed");
  await expect(unconfirmed.getByRole("button")).toHaveText(["Close"]);
  await emitTauriEvent(page, "relay-oauth-status", { loginId, status: "expired" });
  const failed = page.getByRole("dialog", { name: "Sign-in error" });
  await expect(failed.getByRole("alert")).toContainText("sign-in attempt expired");
  await expect(failed.getByRole("button")).toHaveCount(1);
  await expect(failed.locator(".relay-problem-details")).toHaveCount(0);
  await page.setViewportSize({ width: 410, height: 340 });
  const close = failed.getByRole("button", { name: "Close", exact: true });
  await expect(close).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: testInfo.outputPath("oauth-expired-en-light.png") });
  await page.keyboard.press("Tab");
  await expect(close).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Sign in", exact: true }).first()).toBeFocused();
  const calls = await invokes(page);
  expect(calls.filter(call => call.command === "cancel_codex_oauth")).toHaveLength(1);
  expect(calls.filter(call => call.command === "complete_codex_oauth")).toHaveLength(0);
});

async function denyReauthentication(page: Page, automatic = false, theme: "dark" | "light" = "dark", accountLabel = "Личный") {
  await installTauriMock(page, { populated: true, locale: "ru", theme, accountOAuthClientKind: "excel_bps",
    accountLabel, accountAuthReason: "invalid_grant", quotaRefreshStatus: "requires_reauth" });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("button", { name: "Требуется вход", exact: true }).first().click({ button: automatic ? "right" : "left" });
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  if (automatic) await expect(dialog.getByRole("button", { name: "Войти вручную" })).toBeEnabled();
  else {
    await dialog.getByRole("button", { name: "Войти через Excel" }).click();
    await expect(dialog.getByRole("button", { name: "Перейти к форме" })).toBeEnabled();
  }
  await emitTauriEvent(page, "relay-oauth-status", {
    loginId: "oauth_synthetic", status: "pending",
    signInPage: { generation: 1, issue: automatic ? "deactivated_workspace" : "account_deactivated" },
  });
  const name = automatic ? "Рабочее пространство деактивировано" : "Аккаунт деактивирован";
  const failed = page.getByRole("dialog", { name, exact: true });
  await expect(failed.getByRole("heading")).toHaveText(name);
  await expect(failed.getByRole("alert")).toContainText(`${accountLabel} · Excel`);
  await expect(failed.getByRole("button")).toHaveText(["Переместить в корзину", "Закрыть"]);
  return failed;
}

test("automatic fallback cannot cover a sign-in denial with the old form", async ({ page }) => {
  const failed = await denyReauthentication(page, true);
  const pending = { loginId: "oauth_synthetic", status: "pending" };
  await emitTauriEvent(page, "relay-oauth-status", { ...pending, automaticLogin: false });
  await emitTauriEvent(page, "relay-oauth-status", { ...pending, signInPage: { generation: 1, issue: null } });
  await expect(failed.getByRole("alert")).toContainText("Обратитесь к администратору");
  await expect(page.locator(".oauth-page-slot")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".account-card")).toHaveCount(1);
  const calls = await invokes(page);
  expect(calls.filter(call => call.command === "cancel_codex_oauth")).toHaveLength(1);
  expect(calls.some(call => ["resume_codex_oauth", "trash_local_accounts"].includes(call.command))).toBe(false);
});

test("a narrow denial keeps account details and both actions accessible", async ({ page }, testInfo) => {
  const failed = await denyReauthentication(page, true, "light", "Личный-" + "0123456789".repeat(5));
  await page.setViewportSize({ width: 390, height: 360 });
  const close = failed.getByRole("button", { name: "Закрыть" });
  const trash = failed.getByRole("button", { name: "Переместить в корзину" });
  const details = failed.locator("summary");
  await failed.screenshot({ path: testInfo.outputPath("workspace-light.png"), animations: "disabled" });
  await details.press("Enter");
  await expect(failed.getByText("deactivated_workspace", { exact: true })).toBeVisible();
  await expect(trash).toBeInViewport({ ratio: 1 });
  await expect(close).toBeInViewport({ ratio: 1 });
  expect(await failed.locator(".relay-dialog-body").evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  await page.keyboard.press("Tab");
  await expect(trash).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(close).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(failed).toHaveCount(0);
  await expect(page.locator(".account-card")).toHaveCount(1);
  expect((await invokes(page)).some(call => call.command === "trash_local_accounts")).toBe(false);
});

test("a denial stops offering trash when the saved target disappears", async ({ page }, testInfo) => {
  const failed = await denyReauthentication(page, false, "light");
  await failed.screenshot({ path: testInfo.outputPath("denied-account-light-ru.png"), animations: "disabled" });
  await page.evaluate(() => {
    const native = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, ...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = native.invoke.bind(native);
    native.invoke = async (name, ...args) => {
      const result = await invoke(name, ...args);
      return name === "get_local_runtime_state" ? { ...result as object, accounts: [] } : result;
    };
  });
  await emitTauriEvent(page, "zenith-state-changed", null);
  await expect(failed.getByRole("button")).toHaveText(["Закрыть"]);
  await expect(failed.getByRole("alert")).not.toContainText("Личный");
  await failed.getByRole("button", { name: "Закрыть" }).click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect((await invokes(page)).some(call => call.command === "trash_local_accounts")).toBe(false);
});

test("a callback accepted before a stale trash click completes sign-in instead", async ({ page }) => {
  const failed = await denyReauthentication(page);
  await failed.getByRole("button", { name: "Переместить в корзину" }).evaluate((button: HTMLButtonElement) => {
    (window as unknown as { __TAURI_TEST_EMIT__: (event: string, payload: unknown) => void })
      .__TAURI_TEST_EMIT__("relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    button.click();
  });
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const calls = await invokes(page);
  expect(calls.filter(call => call.command === "complete_codex_oauth")).toHaveLength(1);
  expect(calls.some(call => ["cancel_codex_oauth", "trash_local_accounts"].includes(call.command))).toBe(false);
});

test("denied reauthentication moves the saved account to trash only on explicit click", async ({ page }, testInfo) => {
  const failed = await denyReauthentication(page);
  await expect(failed.getByRole("alert")).toContainText("Проверьте адрес почты для входа в OpenAI.");
  const heading = await failed.getByRole("heading").boundingBox();
  const account = await failed.getByText("Личный", { exact: true }).boundingBox();
  expect(account!.x).toBeCloseTo(heading!.x, 0);
  const move = failed.getByRole("button", { name: "Переместить в корзину" });
  await expect(move).toBeEnabled();
  await page.screenshot({ path: testInfo.outputPath("denied-reauthentication-ru.png"), animations: "disabled", scale: "css" });
  await failed.screenshot({ path: testInfo.outputPath("denied-account-ru.png"), animations: "disabled" });
  await page.setViewportSize({ width: 390, height: 360 });
  await expect(move).toBeInViewport({ ratio: 1 });
  const close = failed.getByRole("button", { name: "Закрыть" });
  await expect(close).toBeInViewport({ ratio: 1 });
  expect((await move.boundingBox())!.y).toBeCloseTo((await close.boundingBox())!.y);
  await failed.screenshot({ path: testInfo.outputPath("denied-narrow-ru.png"), animations: "disabled" });
  await move.evaluate((button: HTMLButtonElement) => {
    button.click();
    button.click();
    (window as unknown as { __TAURI_TEST_EMIT__: (event: string, payload: unknown) => void })
      .__TAURI_TEST_EMIT__("relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  });
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".global-feedback.success")).toHaveText("Аккаунт перемещён в корзину.");
  await expect(page.locator(".account-card")).toHaveCount(0);
  await page.setViewportSize({ width: 1160, height: 760 });
  await page.getByRole("tab", { name: "Корзина", exact: true }).click();
  await expect(page.locator(".account-trash-view [role=listitem]")).toHaveCount(1);
  await expect(page.locator(".account-trash-view [role=listitem]")).toContainText("Личный");
  const calls = await invokes(page);
  expect(calls.filter(({ command }) => ["cancel_codex_oauth", "trash_local_accounts"].includes(command))).toEqual([
    { command: "cancel_codex_oauth", args: { loginId: "oauth_synthetic" } },
    { command: "trash_local_accounts", args: { accountIds: ["account_synthetic"] } },
  ]);
  expect(calls.some(({ command }) => /^(complete_codex_oauth|delete_local_accounts?|purge_local_account_trash)$/.test(command))).toBe(false);
});

for (const command of ["cancel_codex_oauth", "trash_local_accounts"]) {
  test(`denied reauthentication does not replay an unconfirmed ${command}`, async ({ page }) => {
    const failed = await denyReauthentication(page);
    await page.evaluate((command) => {
      const host = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, ...args: unknown[]) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const invoke = host.invoke.bind(host);
      host.invoke = async (name, ...args) => {
        const result = await invoke(name, ...args);
        if (name === command) throw { code: "invalid_state", message: "Synthetic lost reply" };
        return result;
      };
    }, command);
    await failed.getByRole("button", { name: "Переместить в корзину" }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    const feedback = page.locator(".global-feedback.error");
    await expect(feedback).toBeVisible();
    const moved = command === "trash_local_accounts";
    if (moved) await expect(feedback).toContainText("Не удалось подтвердить перенос в корзину");
    await expect(page.locator(".account-card")).toHaveCount(moved ? 0 : 1);
    const calls = await invokes(page);
    expect(calls.filter(call => call.command === "cancel_codex_oauth")).toHaveLength(1);
    expect(calls.filter(call => call.command === "trash_local_accounts")).toHaveLength(moved ? 1 : 0);
  });
}

test("a failed native placement can retry without replacing the issued attempt", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  await page.addInitScript(() => {
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const original = tauri.invoke.bind(tauri);
    let opens = 0;
    tauri.invoke = async (command, args) => {
      const result = await original(command, args);
      if (command === "resume_codex_oauth") opens++;
      if (command === "update_codex_oauth_view") return opens >= 2;
      return result;
    };
  });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  const failed = page.getByRole("dialog", { name: "Sign-in error" });
  await expect(failed.getByRole("alert")).toContainText("Could not open the sign-in page");
  await expect(failed.getByRole("button", { name: "Copy sign-in link" })).toHaveCount(0);
  await expect(page.locator(".oauth-page-slot")).toHaveCount(0);
  await failed.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  expect((await invokes(page)).filter(({ command }) => command === "start_codex_oauth")).toHaveLength(1);
});

test("a rejected first open reports the error without trying to show a native pane", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  await page.addInitScript(() => {
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    let rejected = false;
    tauri.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (command === "resume_codex_oauth" && !rejected) {
        rejected = true;
        throw { code: "invalid_state", message: "Synthetic sign-in error" };
      }
      return result;
    };
  });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  const failed = page.getByRole("dialog", { name: "Sign-in error" });
  await expect(failed.getByRole("alert").getByText("Could not open the sign-in page", { exact: true })).toBeVisible();
  await expect(page.getByRole("region", { name: "Sign-in page" })).toHaveCount(0);
  expect((await invokes(page)).some(({ command }) => command === "update_codex_oauth_view")).toBe(false);
  await failed.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  expect((await invokes(page)).filter(({ command }) => command === "start_codex_oauth")).toHaveLength(1);
});

test("an OAuth attempt that fails to start leaves the timer off and lets the user retry", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  await page.addInitScript(() => {
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    let failed = false;
    tauri.invoke = async (command, args) => {
      if (command === "start_codex_oauth" && !failed) {
        failed = true;
        throw { code: "invalid_state", message: "Synthetic start error" };
      }
      return invoke(command, args);
    };
  });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Open sign-in page", exact: true }).click();
  const failed = page.getByRole("dialog", { name: "Sign-in error" });
  await expect(failed.getByRole("alert").getByText("Could not open the sign-in page", { exact: true })).toBeVisible();
  await expect(failed.getByRole("timer")).toHaveCount(0);
  await expect(failed.getByRole("button", { name: "Copy sign-in link" })).toHaveCount(0);
  await failed.getByRole("button", { name: "Open sign-in page", exact: true }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});

test("flat sign-in notes stay aligned and remember both states after closing and reloading", async ({ page }, testInfo) => {
  await installTauriMock(page, { populated: true, locale: "ru", theme: "dark" });
  const dialog = await openSignIn(page, "ru");
  const notes = dialog.getByRole("button", { name: "Данные для входа", exact: true });
  const email = dialog.getByLabel("Почта", { exact: true });
  const close = dialog.getByRole("button", { name: "Закрыть", exact: true });
  await expect(notes).toHaveAttribute("aria-expanded", "false");
  await notes.click();
  await expect(email).toBeVisible();
  await expect(notes).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(notes).toHaveCSS("border-bottom-width", "0px");
  const primary = dialog.getByRole("button", { name: "Открыть форму", exact: true });
  const [mainBox, emailBox] = await Promise.all([primary.boundingBox(), email.boundingBox()]);
  expect(emailBox!.x).toBeCloseTo(mainBox!.x);
  await page.mouse.move(0, 0);
  await dialog.screenshot({ path: testInfo.outputPath("desktop-sign-in-notes.png"), scale: "css", animations: "disabled" });
  await close.click();
  await expect(dialog).toHaveCount(0);
  await showSignIn(page, "ru");
  await expect(notes).toHaveAttribute("aria-expanded", "true");
  await expect(email).not.toBeFocused();
  expect((await invokes(page)).filter(({ command }) => command === "update_codex_oauth_view")).toHaveLength(0);
  await openSignIn(page, "ru");
  await expect(notes).toHaveAttribute("aria-expanded", "true");
  await expect(email).toBeVisible();
  await notes.click();
  await openSignIn(page, "ru");
  await expect(notes).toHaveAttribute("aria-expanded", "false");
  await expect(email).toHaveCount(0);
});

const networkPreviews = [
  {
    network: { fromFile: true, hint: { kind: "last_sign_in", countryCode: "DE" } },
    label: "Прошлый вход через прокси (из файла) · Германия",
    width: 1160, height: 760, theme: "dark", image: "sign-in-network.png",
  },
  {
    network: { fromFile: true, hint: { kind: "checked_proxy", countryCode: "DE" } },
    label: "Прокси из файла · Германия",
    width: 840, height: 560, theme: "light", image: "sign-in-proxy-from-file.png",
  },
  {
    network: { fromFile: false, hint: { kind: "last_sign_in" } },
    label: "Последний вход через прокси",
    width: 390, height: 620, theme: "dark", image: "sign-in-network-narrow.png",
  },
] as const satisfies Array<{
  network: SignInNetwork;
  label: string;
  width: number;
  height: number;
  theme: "dark" | "light";
  image: string;
}>;

for (const { network, label, width, height, theme, image } of networkPreviews) {
  test(`sign-in shows ${network.hint.kind} below the details at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height });
    await installTauriMock(page, {
      populated: true, locale: "ru", theme, accountAuthReason: "invalid_grant", quotaRefreshStatus: "requires_reauth",
    });
    await page.addInitScript((signInNetwork) => {
      const host = window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> } };
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
        if (command === "reveal_local_account_login") return {
          accountId: args?.["accountId"], email: null, phone: null, password: null,
          totpSecret: null, totpCode: null, totpExpiresAtMs: null,
        };
        const result = await invoke(command, args, options);
        // A previous proxy is not the route for today's sign-in.
        if (command === "get_local_runtime_state") (result as RuntimeSnapshot).accounts[0]!.proxyMode = "direct";
        return command === "start_codex_oauth" && args?.["accountId"]
          ? { ...result as object, signInNetwork }
          : result;
      };
    }, network);
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("button", { name: "Требуется вход", exact: true }).first().click();
    const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
    const hint = dialog.locator(".oauth-network-hint");
    await expect(hint).toHaveText(label);
    await expect(dialog.getByRole("region", { name: "Страница входа" })).toHaveCount(0);
    const notes = dialog.getByRole("button", { name: "Данные для входа", exact: true });
    if (width >= 1000) {
      await notes.click();
      await expect(dialog.getByLabel("Почта", { exact: true })).toBeEditable();
    }
    await expect(hint).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByRole("button", { name: "Войти через Codex", exact: true })).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByRole("radio")).toHaveCount(0);
    await expect(dialog.getByRole("button", { name: "Способы входа", exact: true })).toHaveCount(0);
    const hintBox = (await hint.boundingBox())!;
    const notesBox = (await dialog.locator(".oauth-notes").boundingBox())!;
    expect(hintBox.y).toBeGreaterThanOrEqual(notesBox.y + notesBox.height);
    expect(hintBox.y - notesBox.y - notesBox.height).toBeLessThanOrEqual(16);
    expect((await invokes(page)).some(({ command }) => command === "resume_codex_oauth")).toBe(false);
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: testInfo.outputPath(image), scale: "css", animations: "disabled" });

    await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const newSignIn = await showSignIn(page, "ru");
    await expect(newSignIn.getByRole("button", { name: "Открыть форму", exact: true })).toBeEnabled();
    await expect(newSignIn.locator(".oauth-network-hint")).toHaveCount(0);
  });
}

for (const [width, height] of [[1160, 760], [840, 560], [390, 620]] as const) {
  test(`notes and the sign-in pane stay separate at ${width}px`, async ({ page }, testInfo) => {
    const locale = width === 390 ? "en" : "ru";
    const labels = locale === "ru"
      ? { notes: "Данные для входа", email: "Почта", codeSeed: "Секрет 2FA", open: "Открыть форму" }
      : { notes: "Sign-in details", email: "Email", codeSeed: "2FA secret", open: "Open sign-in page" };
    await page.setViewportSize({ width, height });
    await installTauriMock(page, { populated: true, locale, theme: width === 840 ? "light" : "dark" });
    await page.addInitScript(() => {
      const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
      const invoke = tauri.invoke.bind(tauri);
      tauri.invoke = async (command, args) => command === "preview_totp_code"
        ? { code: "123456", expiresAtMs: Date.now() + 30_000 }
        : invoke(command, args);
    });
    const dialog = await openSignIn(page, locale);
    const openLabel = dialog.getByRole("button", { name: labels.open, exact: true }).locator("span");
    expect(await openLabel.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await dialog.getByRole("button", { name: labels.open, exact: true }).click();
    await expect(dialog.locator(".oauth-page-slot")).toBeVisible();
    const notes = dialog.getByRole("button", { name: labels.notes, exact: true });
    await notes.click();
    const email = dialog.getByLabel(labels.email, { exact: true });
    await expect(email).not.toBeFocused();
    await page.keyboard.press("Tab");
    await expect(email).toBeFocused();
    await expect(email).toHaveCSS("outline-style", "solid");
    await email.click();
    await expect(email).toHaveCSS("outline-style", "none");
    await email.fill("synthetic@example.test");
    expect(await email.evaluate((input: HTMLInputElement) => {
      const style = getComputedStyle(input);
      const canvas = document.createElement("canvas");
      const context = canvas.getContext("2d")!;
      context.font = style.font;
      const available = input.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      return available >= context.measureText(input.value).width;
    })).toBe(true);
    const slot = await dialog.locator(".oauth-page-slot").boundingBox();
    const column = await dialog.locator(".oauth-waiting").boundingBox();
    expect(width > 700 ? slot!.x >= column!.x + column!.width : slot!.y >= column!.y + column!.height).toBe(true);
    expect(slot!.width).toBeGreaterThan(260);
    expect(slot!.height).toBeGreaterThan(140);
    const seed = dialog.getByLabel(labels.codeSeed, { exact: true });
    await seed.fill("GEZDGNBVGY3TQOJQ");
    const copy = dialog.locator(".account-login-copy");
    await expect(copy).toBeVisible();
    await expect(copy).toHaveText("");
    await expect(copy).toHaveCSS("width", "32px");
    await expect(copy).toHaveCSS("height", "32px");
    await dialog.getByLabel(locale === "ru" ? "Ссылка почты" : "Mailbox link", { exact: true })
      .fill("https://api.icmail.pro/api/free/v4/getcode?id=synthetic@example.test");
    await checkLoginCodeLayout(dialog, expect);
    await dialog.locator(".account-login-codes").scrollIntoViewIfNeeded();
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: testInfo.outputPath("oauth-layout.png"), scale: "css" });
    await dialog.screenshot({ path: `output/playwright/sign-in-compact-${width}.png`, scale: "css" });
    await seed.scrollIntoViewIfNeeded();
    await expect(seed).toBeInViewport({ ratio: 1 });
    expect(await dialog.locator(".oauth-page-slot").boundingBox()).toEqual(slot);
  });
}

test("right-click in the sign-in pane does not open a Relay menu or hide the pane", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Open sign-in page", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  const placements = async () => (await invokes(page)).filter(({ command }) => command === "update_codex_oauth_view");
  const before = (await placements()).length;
  expect((await placements()).at(-1)?.args.bounds).toBeTruthy();
  await dialog.locator(".oauth-page-slot").click({ button: "right" });
  await expect(page.getByRole("menu")).toHaveCount(0);
  expect((await placements()).slice(before).every(({ args }) => args.bounds !== null)).toBe(true);
});

test("sign-in notes leave right-click editing to WebView without hiding the form", async ({ page }) => {
  await installTauriMock(page, { populated: true });
  const dialog = await openSignIn(page);
  await dialog.getByRole("button", { name: "Sign-in details", exact: true }).click();
  const email = dialog.getByLabel("Email", { exact: true });
  await email.fill("synthetic@example.test");
  await dialog.getByRole("button", { name: "Open sign-in page", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page", exact: true })).toBeEnabled();

  const before = (await invokes(page)).length;
  await email.press("ControlOrMeta+A");
  expect(await email.evaluate((input) => input.dispatchEvent(
    new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 }),
  ))).toBe(true);
  await email.click({ button: "right" });
  await expect(email).toBeFocused();
  await expect(page.getByRole("menu")).toHaveCount(0);
  await page.locator(".relay-modal-backdrop").filter({ has: dialog }).click({
    button: "right", position: { x: 4, y: 4 },
  });
  await expect(dialog).toBeVisible();
  await expect(page.getByRole("menu")).toHaveCount(0);
  expect((await invokes(page)).slice(before).some(({ command, args }) =>
    command === "update_codex_oauth_view" && args.bounds === null)).toBe(false);
});
