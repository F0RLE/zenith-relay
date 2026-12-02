import { expect, test, type Page } from "../../bun-playwright";
import type { OAuthViewBounds, ProxyPoolSummary, SignInNetwork } from "../../../src/features/relay/api/types";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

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
  await dialog.getByRole("button", { name: "Notes", exact: true }).click();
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
  await expect.poll(cancellations).toBe(1);
});

test("the native pane follows resize, yields to the proxy picker and hides on completion", async ({ page }) => {
  await installTauriMock(page, { populated: true, proxyCount: 2 });
  const dialog = await openSignIn(page);
  const panel = dialog.getByRole("region", { name: "Sign-in page" });
  const placement = async () => (await invokes(page)).findLast(({ command }) => command === "update_codex_oauth_view")?.args.bounds as OAuthViewBounds | null | undefined;
  await expect(panel).toHaveText("The sign-in page will appear here.");
  expect((await dialog.boundingBox())!.width).toBeLessThanOrEqual(960);
  expect(await placement()).toBeUndefined();
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeVisible();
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
  await picker.getByRole("button", { name: "Close", exact: true }).click();
  await expect.poll(placement).not.toBeNull();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(panel).toHaveCount(0);
  await expect.poll(placement).toBeNull();
});

test("opening the form, changing the method and choosing a proxy keep sign-in notes", async ({ page }) => {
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
  const notes = dialog.getByRole("button", { name: "Notes", exact: true });
  await notes.click();
  const fields = [
    ["Email", "draft@example.test"],
    ["Phone", "+15550000123"],
    ["Password", "synthetic-draft"],
    ["2FA secret", "GEZDGNBVGY3TQOJQ"],
  ].map(([name, value]) => ({ input: dialog.getByLabel(name!, { exact: true }), value: value! }));
  for (const { input, value } of fields) await input.fill(value);
  await dialog.getByRole("button", { name: "Open sign-in page" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByText("ChatGPT (SIWC)", { exact: true }).click();
  await expect(dialog.getByRole("region", { name: "Sign-in page" })).toHaveText("The sign-in page will appear here.");
  await expect(dialog.getByRole("button", { name: "Open sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  const calls = await invokes(page);
  expect(calls.findLast(({ command }) => command === "update_codex_oauth_view")?.args).toMatchObject({
    loginId: "oauth_synthetic_1", bounds: null,
  });
  expect(calls.some(({ command, args }) => command === "update_codex_oauth_view" && args.loginId === "oauth_synthetic_2")).toBe(false);
  await notes.click();
  await notes.click();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByRole("button", { name: "Sign in with a proxy" }).click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  for (const { input, value } of fields) await expect(input).toHaveValue(value);
  await dialog.getByRole("button", { name: "Close", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await showSignIn(page, "en");
  for (const { input } of fields) await expect(input).toHaveValue("");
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
        i === 0 ? { ...entry, endpoint: entry.endpoint.replace("http://", "https://") } : entry) };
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
  const open = dialog.getByRole("button", { name: "Open sign-in page" });
  await open.click();
  await expect(dialog.getByRole("alert")).toContainText("Could not open the sign-in page");
  await expect(dialog.getByRole("button", { name: "Copy sign-in link" })).toBeEnabled();
  await open.click();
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
  const open = dialog.getByRole("button", { name: "Open sign-in page" });
  await open.click();
  await expect(dialog.getByRole("alert")).toHaveText("Could not open the sign-in page");
  expect((await invokes(page)).some(({ command }) => command === "update_codex_oauth_view")).toBe(false);
  await open.click();
  await expect(dialog.getByRole("button", { name: "Go to sign-in page" })).toBeEnabled();
  expect((await invokes(page)).filter(({ command }) => command === "start_codex_oauth")).toHaveLength(1);
});

test("sign-in notes remember both states after closing the dialog and reloading", async ({ page }) => {
  await installTauriMock(page, { populated: true, locale: "ru" });
  const dialog = await openSignIn(page, "ru");
  const notes = dialog.getByRole("button", { name: "Заметки", exact: true });
  const email = dialog.getByLabel("Почта", { exact: true });
  const close = dialog.getByRole("button", { name: "Закрыть", exact: true });
  await expect(notes).toHaveAttribute("aria-expanded", "false");
  await notes.click();
  await expect(email).toBeVisible();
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
    labels: ["Прошлый вход (из файла)", "Через прокси", "Страна прокси", "Германия"],
    width: 1160, height: 760, theme: "dark", image: "sign-in-network.png",
  },
  {
    network: { fromFile: true, hint: { kind: "checked_proxy", countryCode: "DE" } },
    labels: ["Прокси из файла", "Германия"],
    width: 840, height: 560, theme: "light", image: "sign-in-proxy-from-file.png",
  },
  {
    network: { fromFile: false, hint: { kind: "last_sign_in" } },
    labels: ["Последний вход", "Через прокси"],
    width: 390, height: 620, theme: "dark", image: "sign-in-network-narrow.png",
  },
] as const satisfies Array<{
  network: SignInNetwork;
  labels: readonly string[];
  width: number;
  height: number;
  theme: "dark" | "light";
  image: string;
}>;

for (const { network, labels, width, height, theme, image } of networkPreviews) {
  test(`sign-in shows ${network.hint.kind} at the bottom of the ${width}px layout`, async ({ page }, testInfo) => {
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
    await expect(hint.locator("dt, dd")).toHaveText([...labels]);
    await expect(dialog.getByRole("region", { name: "Страница входа" }))
      .toHaveText("Здесь откроется страница входа.");
    const notes = dialog.getByRole("button", { name: "Заметки", exact: true });
    if (width >= 1000) {
      await notes.click();
      await expect(dialog.getByLabel("Почта", { exact: true })).toBeEditable();
    }
    await expect(hint).toBeInViewport({ ratio: 1 });
    await expect(dialog.getByText("Codex", { exact: true })).toBeInViewport({ ratio: 1 });
    const hintBox = (await hint.boundingBox())!;
    const notesBox = (await dialog.locator(".oauth-notes-card").boundingBox())!;
    const paneBox = (await dialog.locator(".oauth-page").boundingBox())!;
    expect(hintBox.y).toBeGreaterThanOrEqual(notesBox.y + notesBox.height);
    if (width > 700) {
      expect(hintBox.x + hintBox.width).toBeLessThan(paneBox.x);
      expect(Math.abs(hintBox.y + hintBox.height - paneBox.y - paneBox.height)).toBeLessThanOrEqual(4);
    } else expect(hintBox.y + hintBox.height).toBeLessThan(paneBox.y);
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
      ? { notes: "Заметки", email: "Почта", codeSeed: "Секрет 2FA", open: "Открыть форму" }
      : { notes: "Notes", email: "Email", codeSeed: "2FA secret", open: "Open sign-in page" };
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
  await dialog.getByRole("button", { name: "Notes", exact: true }).click();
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
