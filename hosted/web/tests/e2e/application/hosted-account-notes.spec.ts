import { expect, test, type Page } from "@playwright/test";
import { useEmbeddedOwner } from "../support/workspace";
import {
  checkCompactNotes, checkEmailCodeLink, checkEmailOnlyDetails, checkEmptyNotes, checkLoginCodeLayout,
  checkLoginNoteFields, checkQuickMailboxLink, checkSavedMailboxLink, checkStoredCodeLink,
} from "@shared/test-fixtures/accountActions";

const revision = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const csrf = "a".repeat(64);
const account = {
  id: "01234567-89ab-4cde-8abc-0123456789ab", revision,
  label: "Fixture", method: "siwc", state: "connected", note: "",
  exportable: true, enabled: true, in_pool: false, pool_eligible: false, models_ready: false, health: "unknown",
  quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
  plan: null, expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
};
// Public SHA-1 reference vector, grouped as an authenticator might display it.
const seed = "gezd gnbv-gy3t qojq gezd gnbv-gy3t qojq";
const noteLabels = {
  getCode: "Получить код",
  email: "Почта", password: "Пароль", secret: "Секрет 2FA", link: "Ссылка почты", add: "Вставить ссылку",
  edit: "Изменить", done: "Готово", showPassword: "Показать: Пароль", copy: "Скопировать",
};
const envelope = (data: object) => ({ data, meta: { api_version: "1", request_id: revision } });

async function mountNotes(page: Page, strict = false, trusted = false) {
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route("**/api/hosted/v1/admin/overview", route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: csrf, connection_methods: ["api_key"],
    runtime_workspace: true, local_account_workspace: true,
    ...(strict && { desktop_auth: { strict, installation: revision,
      grants: trusted ? [{ id: account.id, public_key: "b".repeat(64) }] : [] } }),
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route("**/api/hosted/v1/admin/local-accounts", route =>
    route.fulfill({ json: envelope({ items: [account], sign_in_methods: ["siwc"] }) }));
  const notes = { email: "fixture@example.test", emailLink: "", password: "test-password", phone: "+15550000123", totpSecret: "" };
  const patches: Partial<typeof notes>[] = [];
  const emailCodeCalls: string[] = [];
  await page.route("**/api/hosted/v1/admin/local-accounts/email-code", route => {
    const request = route.request();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const { email } = request.postDataJSON() as { email: string };
    expect(request.postDataJSON()).toEqual({ email });
    emailCodeCalls.push(email);
    return route.fulfill({ json: envelope({
      code: "654321",
      link: `https://api.icmail.pro/api/free/v4/getcode?id=${encodeURIComponent(email).replace(/%40/g, "@")}`,
    }) });
  });
  await page.route(`**/api/hosted/v1/admin/local-accounts/${account.id}/notes`, route => {
    const request = route.request();
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    if (trusted) {
      expect(request.headers()["x-relay-challenge"]).toBe(revision);
      expect(request.headers()["x-relay-signature"]).toBe("c".repeat(128));
    }
    if (request.method() === "POST") return route.fulfill({ json: envelope(notes) });
    expect(request.method()).toBe("PATCH");
    const patch = request.postDataJSON() as Partial<typeof notes>;
    patches.push(patch);
    Object.assign(notes, patch);
    return route.fulfill({ status: 204 });
  });

  await page.goto("/admin/connections?tab=accounts");
  const open = async () => {
    await page.getByRole("article", { name: account.label }).getByRole("button", { name: `Действия: ${account.label}` }).click();
    await page.getByRole("menuitem", { name: "Заметки", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Заметки", exact: true });
    await expect(dialog.locator(".relay-form")).toHaveAttribute("aria-busy", "false");
    return dialog;
  };
  const edit = async () => {
    const dialog = await open();
    await dialog.getByRole("button", { name: noteLabels.edit, exact: true }).click();
    return dialog;
  };
  return { open, edit, patches, notes, emailCodeCalls };
}

async function openSignInDetails(page: Page) {
  const path = "**/api/hosted/v1/admin/local-accounts/sign-in";
  await page.route(path, route => route.fulfill({ json: envelope({
    id: revision, url: "https://auth.openai.com/api/accounts/authorize?state=fixture", expires_at_ms: Date.now() + 600_000,
  }) }));
  await page.route(`${path}/${revision}`, route => route.fulfill({ json: envelope({ status: "pending" }) }));
  await page.context().route("https://auth.openai.com/**", route => route.fulfill({ body: "Provider fixture" }));
  await page.getByRole("button", { name: "Действия: Fixture" }).click();
  await page.getByRole("menuitem", { name: "Войти заново", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти заново", exact: true });
  await expect(dialog.getByRole("timer")).toBeVisible();
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await expect(dialog.locator(".account-login-fields")).toHaveCount(1);
  await expect(dialog.locator(".account-login-fields input").first()).toBeEnabled();
  return dialog;
}

test("Embedded reauthentication reuses a bookmark saved on an otherwise empty card", async ({ page }) => {
  await useEmbeddedOwner(page);
  const { open, notes, patches, emailCodeCalls } = await mountNotes(page);
  notes.email = notes.password = "";
  const emailLink = "https://mail.example.test/order/123?view=latest";
  const editor = await open();
  await editor.getByLabel(noteLabels.link, { exact: true }).fill(emailLink);
  await page.keyboard.press("Escape");
  await expect(editor).toHaveCount(0);
  const dialog = await openSignInDetails(page);
  const link = dialog.getByLabel(noteLabels.link, { exact: true });
  await expect(link).toHaveValue(emailLink);
  await expect(link).toHaveAttribute("type", "password");
  await expect(dialog.getByRole("button", { name: `${noteLabels.copy}: ${noteLabels.link}`, exact: true })).toBeEnabled();
  await expect(dialog.locator(".account-login-codes")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(patches).toEqual([{ emailLink }]);
  expect(emailCodeCalls).toEqual([]);
});

test("reauthentication shows compact details for email alone without a lookup", async ({ page }) => {
  await useEmbeddedOwner(page);
  const { notes, emailCodeCalls } = await mountNotes(page);
  notes.password = "";
  const dialog = await openSignInDetails(page);
  await checkEmailOnlyDetails(dialog, expect, "Вставить ссылку");
  expect(emailCodeCalls).toEqual([]);
});

test("reauthentication shows compact masked details without editing saved notes", async ({ page }, info) => {
  await useEmbeddedOwner(page);
  const { notes, emailCodeCalls, patches } = await mountNotes(page);
  notes.totpSecret = seed;
  const dialog = await openSignInDetails(page);
  await checkCompactNotes(dialog, expect, info, noteLabels, "sign-in");
  expect(emailCodeCalls).toEqual([]);
  expect(patches).toEqual([]);
});

test("reauthentication offers a saved mailbox link and waits for an explicit code request", async ({ page }, info) => {
  await page.clock.install();
  await useEmbeddedOwner(page);
  const { notes, emailCodeCalls, patches } = await mountNotes(page);
  notes.emailLink = `https://api.icmail.pro/api/free/v4/getcode?id=${notes.email}`;
  notes.totpSecret = seed;
  const dialog = await openSignInDetails(page);
  await checkStoredCodeLink(dialog, notes.emailLink, expect, info, noteLabels);
  expect(emailCodeCalls).toEqual([notes.email]);
  expect(patches).toEqual([]);
});

for (const embedded of [false, true]) {
  test(`${embedded ? "embedded " : ""}card notes show compact details without writing back on close`, async ({ page }, info) => {
    if (embedded) await useEmbeddedOwner(page);
    const { open, emailCodeCalls, notes, patches } = await mountNotes(page);
    notes.totpSecret = seed;
    const dialog = await open();
    await expect(page.locator('[data-desktop-pane="true"]')).toHaveCount(embedded ? 1 : 0);
    await checkCompactNotes(dialog, expect, info, noteLabels, "notes");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    expect(emailCodeCalls).toEqual([]);
    expect(patches).toEqual([]);
  });
}

test("empty card notes open in edit mode and keep the first change", async ({ page }) => {
  const { open, patches, notes } = await mountNotes(page);
  notes.email = notes.password = "";
  const dialog = await open();
  await checkEmptyNotes(dialog, expect, noteLabels.done);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(patches).toEqual([{ email: "new@example.test" }]);
});

test("card notes save, mask and clear an order-only link without a lookup", async ({ page }) => {
  const { open, emailCodeCalls, patches } = await mountNotes(page);
  const emailLink = await checkSavedMailboxLink(open, expect, noteLabels);
  expect(emailCodeCalls).toEqual([]);
  expect(patches).toEqual([{ email: "changed@example.test" }, { emailLink }, { emailLink: "" }]);
});

test("pasting a link from compact embedded notes saves it and reopening waits for a click", async ({ page }, info) => {
  await page.clock.install();
  await useEmbeddedOwner(page);
  const { open, emailCodeCalls, notes, patches } = await mountNotes(page);
  notes.totpSecret = seed;
  const emailLink = await checkQuickMailboxLink(open, expect, info, noteLabels);
  expect(patches).toEqual([{ emailLink }]);
  expect(emailCodeCalls).toEqual([notes.email, notes.email]);
});

test("editing visible notes preserves the stored phone without sending it", async ({ page }) => {
  const { edit, patches, notes } = await mountNotes(page);
  const dialog = await edit();
  await checkLoginNoteFields(dialog, expect);
  await dialog.getByLabel("Пароль", { exact: true }).fill("fixture-updated");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(patches).toEqual([{ password: "fixture-updated" }]);
  expect(notes.phone).toBe("+15550000123");
});

test("email code updates require a matching mailbox link while notes are open", async ({ page }, info) => {
  await page.clock.install();
  const { edit, emailCodeCalls, notes, patches } = await mountNotes(page);
  notes.totpSecret = seed;
  const dialog = await edit();
  const emailLink = await checkEmailCodeLink(dialog, () => emailCodeCalls.length, expect, info.outputPath("codes.png"), "icmail");
  const link = dialog.locator('input[inputmode="url"]');
  const other = "https://mail.example.test/box?to=fixture@example.test";
  await link.fill(other);
  await link.blur();
  await expect(link).not.toHaveAttribute("aria-invalid", "true");
  const before = emailCodeCalls.length;
  await page.clock.fastForward(11_000);
  expect(emailCodeCalls).toHaveLength(before);
  await expect.poll(() => patches).toEqual([{ emailLink }, { emailLink: "" }, { emailLink: other }]);
});

test("email code refresh leaves the mailbox link and adjacent 2FA code in place", async ({ page }) => {
  const { edit, emailCodeCalls, notes } = await mountNotes(page);
  notes.totpSecret = seed;
  const dialog = await edit();
  const field = dialog.getByLabel("Ссылка почты", { exact: true });
  const row = dialog.locator(".account-email-code");
  const link = "https://api.icmail.pro/api/free/v4/getcode?id=fixture@example.test";
  await field.fill(link);
  await expect(row.locator("strong")).toHaveText("654321");
  expect(emailCodeCalls).toContain("fixture@example.test");
  const before = emailCodeCalls.length;
  await row.getByRole("button", { name: "Обновить код с почты", exact: true }).click();
  await expect.poll(() => emailCodeCalls.length).toBeGreaterThan(before);
  await expect(field).toHaveValue(link);
  await expect(row.getByRole("button", { name: "Скопировать: Код с почты", exact: true })).toBeEnabled();
  await checkLoginCodeLayout(dialog, expect);
});

test("trusted Embedded asks for separate approvals for reading and writing notes", async ({ page }) => {
  await page.addInitScript(() => {
    const webview = Object.assign(new EventTarget(), {
      postMessage(input: { id: string; kind: string }) {
        const value = input.kind === "desktop-auth-key" ? "b".repeat(64)
          : input.kind === "desktop-auth-approve" ? "c".repeat(128) : undefined;
        if (value) queueMicrotask(() => webview.dispatchEvent(new MessageEvent("message", {
          data: { kind: "desktop-auth-result", id: input.id, value },
        })));
      },
    });
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: {
      integrated: true, desktopAuthorization: 1, nativeAccountSignIn: 1, locale: "ru",
    } });
    const host = window as Window & { chrome?: object };
    Object.assign(host.chrome ??= {}, { webview });
  });
  const requests: string[] = [];
  await page.route("**/admin/desktop-auth/challenge", route => {
    const intent = route.request().postDataJSON();
    expect(intent.path).toBe(`admin/local-accounts/${account.id}/notes`);
    expect(intent.body_sha256).toMatch(/^[a-f0-9]{64}$/);
    expect(intent.grant).toBe(account.id);
    requests.push(intent.method);
    return route.fulfill({ json: envelope({
      ...intent, id: revision, origin: new URL(route.request().url()).origin, expires_at_ms: Date.now() + 30_000,
    }) });
  });
  const { open, patches } = await mountNotes(page, true, true);
  const dialog = await open();
  await expect(page.locator(".hosted-app")).toHaveAttribute("data-desktop-pane", "true");
  await expect(dialog.getByLabel("Пароль", { exact: true })).not.toBeEditable();
  await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveCount(0);
  await dialog.getByRole("button", { name: noteLabels.edit, exact: true }).click();
  expect(requests).toEqual(["POST"]);
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill(seed);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(requests).toEqual(["POST", "PATCH"]);
  expect(patches).toEqual([{ totpSecret: seed }]);
});

for (const locale of ["ru", "en"] as const) {
  test(`strict Hosted keeps management but removes browser credential actions (${locale})`, async ({ page }) => {
    await page.addInitScript(language => localStorage.setItem("relay-hosted-locale",language),locale);
    await mountNotes(page, true);
    const card = page.getByRole("article", { name: account.label });
    await expect(card).toBeVisible();
    await page.getByText(locale === "ru" ? "Доверенные приложения" : "Trusted apps", { exact: true }).click();
    await expect(page.getByText(/Relay Desktop.*Windows/)).toBeVisible();
    await expect(page.getByRole("button", { name: /Import|Импорт|Sign in|Войти/ })).toHaveCount(0);
    await card.getByRole("button", { name: /Fixture/ }).first().click();
    await expect(page.getByRole("menu")).toBeVisible();
    await expect(page.getByRole("menuitem", { name: /Notes|Заметки|Export|Экспорт|Sign in|Войти/ })).toHaveCount(0);
  });
}

test("account notes show and rotate a pasted 2FA code before saving", async ({ page, context }, info) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.clock.install({ time: 50_000 });
  await page.clock.pauseAt(56_000);
  const { edit, patches } = await mountNotes(page);
  const dialog = await edit();
  const secret = dialog.getByLabel("Секрет 2FA", { exact: true });
  const row = dialog.locator(".account-login-code");
  const code = row.locator("strong");
  await expect(row).toHaveCount(0);
  await expect(secret).toHaveAttribute("type", "password");
  await secret.fill(seed);
  await expect(code).toHaveText("287082");
  await expect(row.locator("small")).toHaveText("4 с");
  expect(patches).toEqual([]);
  await expect(dialog.getByRole("heading", { name: "Заметки" })).toBeVisible();
  const copy = row.getByRole("button");
  await page.clock.runFor(3_000);
  await expect(row.locator("small")).toHaveText("1 с");
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("287082");
  await expect(copy).toHaveAttribute("data-copied", "true");
  await page.clock.runFor(1_100);
  await expect(code).toHaveText("359152");
  await expect(row.locator("small")).toHaveText("30 с");
  await expect(copy).toHaveAttribute("data-copied", "false");
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("359152");
  await page.clock.runFor(1_600);
  await page.mouse.move(0, 0);
  await expect.poll(() => dialog.evaluate(element => {
    const rect = element.getBoundingClientRect();
    return rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight &&
      Array.from(element.querySelectorAll(".dialog-body, .account-login-fields, .account-login-code"))
        .every(node => node.scrollWidth <= node.clientWidth + 1);
  })).toBe(true);
  await dialog.screenshot({ path: info.outputPath("account-notes.png"), animations: "disabled" });

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(patches).toEqual([{ totpSecret: seed }]);
  await edit();
  await expect(secret).toHaveValue(seed);
  await expect(code).toHaveText("359152");
  await secret.fill("invalid0");
  await expect(code).toHaveText("—");
  await expect(copy).toHaveCount(0);
  await secret.fill("");
  await expect(row).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(patches).toEqual([{ totpSecret: seed }, { totpSecret: "" }]);
});

test("copy does not reuse a code after the browser clock moves to another period", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.clock.setFixedTime(59_000);
  const { edit } = await mountNotes(page);
  const dialog = await edit();
  const row = dialog.locator(".account-login-code");
  const code = row.locator("strong");
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill(seed);
  await expect(code).toHaveText("287082");

  await page.clock.setFixedTime(65_000);
  await row.getByRole("button").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("359152");
  await expect(code).toHaveText("359152");

  await page.clock.setFixedTime(59_000);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(code).toHaveText("287082");
});
