import { expect, test, type Locator, type Page } from "../../support/bun-playwright";
import {
  checkCompactNotes, checkEmailCodeLink, checkEmptyNotes, checkLoginNoteFields, checkNotesAcrossSignInPage,
  checkQuickMailboxLink, checkSavedMailboxLink, checkStoredCodeLink,
} from "@shared/test-fixtures/accountActions";
import type { EditableLoginNotes } from "@shared/accounts/sign-in/loginNotes";
import type { AccountLoginDraft } from "@/features/relay/accountLoginDraft";
import type { OAuthClientKind } from "@/features/relay/api/types";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

type NotesMockState = {
  browserClipboardWrites: number;
  updates: AccountLoginDraft[];
  updatedAccounts: string[];
  failSave: boolean;
  failAttachment?: boolean;
  previewFailures: number;
  previewCalls: number;
  previewCode: string;
  emailCodeCalls: number;
  lastEmailRequest?: Record<string, unknown> | undefined;
  emailCodeFailures: number;
  emailCode: string | null;
  emailCodeWait?: Promise<void>;
  releaseEmailCode?: () => void;
  resolveLoad: () => void;
  pendingPreviews: Array<{ secret: string; resolve: (preview: { code: string | null; expiresAtMs: number | null }) => void }>;
};

type NotesTestWindow = Window & { __LOGIN_NOTES_TEST__: NotesMockState };
type StoredDraft = { revision: string; fields: EditableLoginNotes };

async function installNotesMock(page: Page, {
  values = {},
  theme = "dark",
  loading = "ready",
  deferredPreview = false,
  previewFailures = 0,
  reauthentication = false,
  populated = true,
  oauthCompletionError = false,
  accountRouteKinds,
  oauthCompletedRouteKind,
}: {
  values?: Partial<AccountLoginDraft>;
  theme?: "dark" | "light" | "system";
  loading?: "ready" | "pending" | "failed";
  deferredPreview?: boolean;
  previewFailures?: number;
  reauthentication?: boolean;
  populated?: boolean;
  oauthCompletionError?: boolean;
  accountRouteKinds?: OAuthClientKind[];
  oauthCompletedRouteKind?: OAuthClientKind;
} = {}) {
  await installTauriMock(page, {
    mode: "local", locale: "ru", theme, populated, oauthCompletionError,
    ...(accountRouteKinds ? { accountRouteKinds, usageActive: false } : {}),
    ...(oauthCompletedRouteKind ? { oauthCompletedRouteKind } : {}),
    ...(reauthentication ? { accountAuthReason: "invalid_grant", quotaRefreshStatus: "requires_reauth" } : {}),
  });
  // Model native storage outside the WebView, including across reloads.
  let draft: StoredDraft | null = null;
  let sequence = 0;
  await page.exposeFunction("__readDraft", () => draft);
  await page.exposeFunction("__writeDraft", (fields: EditableLoginNotes | null) => {
    draft = fields && Object.values(fields).some(value => value.trim())
      ? { revision: `draft-${++sequence}`, fields } : null;
    return draft?.revision ?? null;
  });
  await page.addInitScript(({ values, loading, deferredPreview, previewFailures, reauthentication }) => {
    const testWindow = window as unknown as NotesTestWindow & {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> };
      __readDraft: () => Promise<StoredDraft | null>;
      __writeDraft: (fields: EditableLoginNotes | null) => Promise<string | null>;
    };
    const stored = { email: "person@example.test", emailLink: "", phone: "", password: "", totpSecret: "", ...values };
    const details = () => ({ accountId: "account_synthetic", ...stored, totpCode: null, totpExpiresAtMs: null });
    let resolveLoad = () => {};
    const load = loading === "pending" ? new Promise<void>((resolve) => { resolveLoad = resolve; }) : Promise.resolve();
    const state: NotesMockState = {
      browserClipboardWrites: 0, updates: [], updatedAccounts: [], failSave: false,
      previewFailures, previewCalls: 0, previewCode: "123456", emailCodeCalls: 0, emailCodeFailures: 0,
      emailCode: "654321", resolveLoad, pendingPreviews: [],
    };
    testWindow.__LOGIN_NOTES_TEST__ = state;
    const invoke = testWindow.__TAURI_INTERNALS__.invoke.bind(testWindow.__TAURI_INTERNALS__);
    testWindow.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (reauthentication && command === "start_codex_oauth") {
        const started = await invoke(command, args, options) as object;
        return { ...started, signInNetwork: { fromFile: false, hint: { kind: "last_sign_in", countryCode: "US" } } };
      }
      if (command === "reveal_local_login_draft") {
        if (loading === "failed") throw new Error("Synthetic draft load failure");
        await load;
        return testWindow.__readDraft();
      }
      if (command === "save_local_login_draft") {
        if (state.failSave) throw new Error("Synthetic draft save failure");
        return testWindow.__writeDraft(args!.input as EditableLoginNotes);
      }
      if (command === "complete_codex_oauth" && args?.draftRevision) {
        const completed = await invoke(command, args, options) as { account: { id: string } };
        const draft = await testWindow.__readDraft();
        if (state.failAttachment || !draft || draft.revision !== args.draftRevision) {
          return { ...completed, notesSaveFailed: true };
        }
        for (const field of ["email", "emailLink", "password", "totpSecret"] as const) {
          if (draft.fields[field]) stored[field] = draft.fields[field];
        }
        state.updates.push({ ...stored });
        state.updatedAccounts.push(completed.account.id);
        await testWindow.__writeDraft(null);
        return completed;
      }
      if (command === "reveal_local_account_login") {
        if (loading === "failed") throw new Error("Synthetic notes load failure");
        await load;
        return details();
      }
      if (command === "update_local_account_login") {
        if (state.failSave) throw new Error("Synthetic notes save failure");
        const { email, emailLink, phone, password, totpSecret } = args!.input as AccountLoginDraft;
        const values = { email, emailLink, phone, password, totpSecret };
        state.updates.push(values);
        state.updatedAccounts.push(String((args!.input as { accountId: string }).accountId));
        Object.assign(stored, values);
        return details();
      }
      if (command === "fetch_login_email_code") {
        state.emailCodeCalls += 1;
        state.lastEmailRequest = args;
        const code = state.emailCode;
        if (state.emailCodeWait) await state.emailCodeWait;
        if (state.emailCodeFailures > 0) {
          state.emailCodeFailures -= 1;
          throw new Error("Synthetic email code failure");
        }
        return code;
      }
      if (command === "preview_totp_code") {
        state.previewCalls += 1;
        if (state.previewFailures > 0) {
          state.previewFailures -= 1;
          throw new Error("Synthetic preview failure");
        }
        if (deferredPreview) {
          return new Promise((resolve) => state.pendingPreviews.push({ secret: String(args!.secret), resolve }));
        }
        return { code: state.previewCode, expiresAtMs: Date.now() + 30_000 };
      }
      return invoke(command, args, options);
    };
  }, { values, loading, deferredPreview, previewFailures, reauthentication });
  return () => draft;
}

const noteLabels = {
  getCode: "Получить код",
  email: "Почта", password: "Пароль", secret: "Секрет 2FA", link: "Ссылка почты", add: "Вставить ссылку",
  edit: "Изменить", done: "Готово", showPassword: "Показать: Пароль", copy: "Копировать",
};

async function openNotes(page: Page) {
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.locator(".account-card .account-row-menu summary").first().click();
  await page.getByRole("menuitem", { name: "Заметки", exact: true }).click();
  return page.getByRole("dialog", { name: "Заметки", exact: true });
}

async function editNotes(page: Page) {
  const dialog = await openNotes(page);
  await dialog.getByRole("button", { name: noteLabels.edit, exact: true }).click();
  return dialog;
}

async function holdNextNotesSave(page: Page) {
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __settleNotesSave?: (fail: boolean) => void;
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let first = true;
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "update_local_account_login" && first) {
        first = false;
        await new Promise<void>((resolve, reject) => {
          host.__settleNotesSave = (fail) => fail ? reject(new Error("Synthetic delayed save failure")) : resolve();
        });
      }
      return invoke(command, args, options);
    };
  });
}

async function blockClipboardPermissionApi(page: Page) {
  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, "writeText", { configurable: true, value: async () => {
      (window as NotesTestWindow).__LOGIN_NOTES_TEST__.browserClipboardWrites += 1;
      throw new Error("Synthetic Clipboard API permission denied");
    } });
  });
}

test("card notes show compact details without writing back on close", async ({ page }, info) => {
  await installNotesMock(page, { values: { password: "synthetic-password", totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await checkCompactNotes(dialog, expect, info, noteLabels, "notes");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBe(0);
});

test("empty card notes open in edit mode and keep the first change", async ({ page }) => {
  await installNotesMock(page, { values: { email: "", phone: "+15550000123" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await checkEmptyNotes(dialog, expect, noteLabels.done);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([
    { email: "new@example.test", emailLink: "", phone: "+15550000123", password: "", totpSecret: "" },
  ]);
});

test("card notes save, mask and clear an order-only link without a lookup", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  const link = await checkSavedMailboxLink(() => openNotes(page), expect, noteLabels);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.map(n => n.emailLink)))
    .toEqual(["", link, ""]);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBe(0);
});

test("pasting a link from compact notes saves it and reopening waits for a click", async ({ page }, info) => {
  await page.clock.install();
  await installNotesMock(page, { values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const link = await checkQuickMailboxLink(() => openNotes(page), expect, info, noteLabels);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.map(n => n.emailLink)))
    .toEqual([link]);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBe(2);
});

test("adding a bookmark below an email alone keeps the first row in place", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  const dialog = await openNotes(page);
  const email = dialog.getByLabel(noteLabels.email, { exact: true });
  await expect(email).toHaveValue("person@example.test");
  const before = await email.boundingBox();
  await dialog.getByRole("button", { name: noteLabels.add, exact: true }).click();
  const link = dialog.getByLabel(noteLabels.link, { exact: true });
  await expect(link).toBeFocused();
  expect(await email.boundingBox()).toEqual(before);
  await link.fill("https://mail.example.test/latest?to=person@example.test");
  await link.press("Enter");
  await expect(link).not.toBeEditable();
  expect(await email.boundingBox()).toEqual(before);
});

test("notes copy email, password and 2FA code without offering a copy action for the seed", async ({ page }) => {
  const passwordValue = "synthetic-password";
  const totpValue = "JBSWY3DPEHPK3PXP";
  const emailLink = "https://mail.example.test/key?orderNo=fixture";
  await installNotesMock(page, { values: { emailLink, password: passwordValue, totpSecret: totpValue } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await blockClipboardPermissionApi(page);
  await expect(dialog.getByRole("button", { name: /^Копировать: Секрет 2FA/ })).toHaveCount(0);
  await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Копировать: Почта", exact: true }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("person@example.test");
  for (const [label, value] of [["Пароль", passwordValue], ["Ссылка почты", emailLink]] as const) {
    const field = dialog.getByLabel(label, { exact: true });
    await expect(field).toHaveAttribute("type", "password");
    await field.focus();
    await field.press("ControlOrMeta+A");
    await field.press("ControlOrMeta+C");
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(value);
    await expect(field).toBeFocused();
    expect(await field.evaluate((input: HTMLInputElement) => [input.selectionStart, input.selectionEnd])).toEqual([0, value.length]);

    await field.evaluate((input: HTMLInputElement) => input.setSelectionRange(2, 8));
    await field.press("ControlOrMeta+C");
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(value.slice(2, 8));
    expect(await field.evaluate((input: HTMLInputElement) => [input.selectionStart, input.selectionEnd])).toEqual([2, 8]);
    await field.evaluate((input: HTMLInputElement) => input.setSelectionRange(3, 3));
    await field.press("ControlOrMeta+C");
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(value.slice(2, 8));

    await dialog.getByRole("button", { name: new RegExp(`^Копировать: ${label}`) }).click();
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(value);
    await expect(field).toHaveAttribute("type", "password");
    await expect(field).toHaveValue(value);
    await expect(dialog.getByRole("button", { name: `Показать: ${label}`, exact: true })).toHaveAttribute("aria-pressed", "false");
  }
  await dialog.locator(".account-login-copy").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("123456");
  await expectSecretGeometry(dialog);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.browserClipboardWrites)).toBe(0);
  await expect(page.locator("body > textarea[aria-hidden='true']")).toHaveCount(0);
  await expect(page.locator(".app-context-menu")).toHaveCount(0);
});

test("email code updates require a matching mailbox link while notes are open", async ({ page }, info) => {
  await page.clock.install();
  await installNotesMock(page, { values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await editNotes(page);
  const calls = () => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls);
  const url = await checkEmailCodeLink(dialog, calls, expect, info.outputPath("codes.png"), "HTTPS");
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.map(n => n.emailLink)))
    .toEqual([url, ""]);
});

test("a new link invalidates the old response and a mismatched bookmark stops lookups", async ({ page }) => {
  await page.clock.install();
  await installNotesMock(page, { values: { password: "synthetic-password" } });
  await page.goto("/");
  const dialog = await editNotes(page);
  const field = dialog.getByLabel("Ссылка почты", { exact: true });
  const row = dialog.locator(".account-email-code");
  const lastRequest = () => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.lastEmailRequest);
  await page.evaluate(() => {
    const state = (window as NotesTestWindow).__LOGIN_NOTES_TEST__;
    state.emailCodeWait = new Promise<void>(resolve => { state.releaseEmailCode = resolve; });
  });
  const first = "https://mail.example.test/box/person%40example.test";
  const second = "https://another.example.test/latest?to=person@example.test&format=json";
  await field.fill(first);
  await expect.poll(lastRequest).toEqual({ email: "person@example.test", link: first });
  await page.evaluate(() => {
    const state = (window as NotesTestWindow).__LOGIN_NOTES_TEST__;
    delete state.emailCodeWait;
    state.emailCode = "001234";
  });
  await field.fill(second);
  await expect(row.locator("strong")).toHaveText("001234");
  expect(await lastRequest()).toEqual({ email: "person@example.test", link: second });
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.releaseEmailCode!());
  await page.clock.fastForward(11_000);
  await expect(row.locator("strong")).toHaveText("001234");
  expect(await lastRequest()).toEqual({ email: "person@example.test", link: second });
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCode = null; });
  await row.getByRole("button", { name: "Обновить код с почты" }).click();
  await expect(row.getByRole("status")).toHaveText("Нет кода");
  await expect(row.locator(".account-login-copy")).toHaveCount(0);
  const other = "https://another.example.test/latest?to=other@example.test";
  await field.fill(other);
  await field.blur();
  await expect(field).not.toHaveAttribute("aria-invalid", "true");
  await expect(row).toHaveCount(0);
  await page.clock.fastForward(11_000);
  expect(await lastRequest()).toEqual({ email: "person@example.test", link: second });
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.map(n => n.emailLink)))
    .toEqual([second, other]);
});

test("a slow background lookup keeps the current code steady and cannot restart after clearing the link", async ({ page }) => {
  await page.clock.install();
  await installNotesMock(page);
  await page.goto("/");
  const dialog = await editNotes(page);
  const field = dialog.getByLabel("Ссылка почты", { exact: true });
  const row = dialog.locator(".account-email-code");
  const calls = () => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls);
  await field.fill("https://api.icmail.pro/api/free/v4/getcode?id=person@example.test");
  await expect(row.locator("strong")).toHaveText("654321");
  await page.evaluate(() => {
    const state = (window as NotesTestWindow).__LOGIN_NOTES_TEST__;
    state.emailCode = "111222";
    state.emailCodeWait = new Promise<void>(resolve => { state.releaseEmailCode = resolve; });
  });
  await page.clock.fastForward(10_100);
  expect(await calls()).toBe(2);
  await expect(row.locator("strong")).toHaveText("654321");
  await expect(row.locator(".spin")).toHaveCount(0);
  await page.clock.fastForward(21_000);
  expect(await calls()).toBe(2);
  await field.fill("");
  await expect(row).toHaveCount(0);
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.releaseEmailCode!());
  await page.clock.fastForward(21_000);
  expect(await calls()).toBe(2);
  await expect(row).toHaveCount(0);
});

test("email code refresh and copy leave the mailbox link untouched", async ({ page }) => {
  await page.clock.install();
  await installNotesMock(page, { values: { email: "person@example.test" } });
  await page.goto("/");
  const dialog = await editNotes(page);
  const field = dialog.getByLabel("Ссылка почты", { exact: true });
  const link = "https://api.icmail.pro/api/free/v4/getcode?id=person@example.test";
  const row = dialog.locator(".account-email-code");
  await field.fill(link);
  await expect(row.locator("strong")).toHaveText("654321");
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBeGreaterThanOrEqual(1);
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCode = "111222"; });
  await row.getByRole("button", { name: "Обновить код с почты", exact: true }).click();
  await expect(row.locator("strong")).toHaveText("111222");
  await expect(field).toHaveValue(link);
  await row.getByRole("button", { name: "Копировать: Код с почты", exact: true }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("111222");
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeFailures = 1; });
  await row.getByRole("button", { name: "Обновить код с почты", exact: true }).click();
  const error = row.getByRole("status");
  await expect(error).toHaveText("Нет кода");
  await expect(error).not.toHaveAttribute("title");
  await error.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Не удалось получить код с почты");
  await expect(field).toHaveValue(link);
  const calls = () => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls);
  const failedAt = await calls();
  await page.clock.fastForward(21_000);
  expect(await calls()).toBe(failedAt);
  await row.getByRole("button", { name: "Обновить код с почты", exact: true }).click();
  await expect(row.locator("strong")).toHaveText("111222");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  const reopened = await editNotes(page);
  await expect(reopened.getByLabel("Ссылка почты", { exact: true })).toHaveValue(link);
  await expect(reopened.locator(".account-email-code")).toHaveCount(0);
});

test("a selected masked secret also copies through the app context menu", async ({ page }) => {
  await installNotesMock(page, { values: { password: "synthetic-context-password" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await blockClipboardPermissionApi(page);
  const password = dialog.getByLabel("Пароль", { exact: true });
  await password.focus();
  await password.press("ControlOrMeta+A");
  await password.click({ button: "right" });
  const copy = page.getByRole("menu").getByRole("menuitem", { name: "Копировать", exact: true });
  await expect(copy).toBeEnabled();
  await copy.click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("synthetic-context-password");
  await expect(password).toHaveAttribute("type", "password");
  await expect(password).toBeFocused();
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.browserClipboardWrites)).toBe(0);
});

test("copy failure never opens the Clipboard API or reports copied and removes the temporary field", async ({ page }) => {
  await installNotesMock(page, { values: { password: "synthetic-password" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await blockClipboardPermissionApi(page);
  await page.evaluate(() => { document.execCommand = () => false; });
  await dialog.getByRole("button", { name: "Копировать: Пароль", exact: true }).click();
  await expect(dialog.getByRole("button", { name: "Копировать: Пароль: Не удалось скопировать", exact: true })).toHaveAttribute("data-copied", "false");
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
  await expect(page.locator("body > textarea[aria-hidden='true']")).toHaveCount(0);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.browserClipboardWrites)).toBe(0);
});

async function expectSecretGeometry(container: Locator) {
  expect(await container.locator(".secret-field").evaluateAll((fields) => fields.every((field) => {
    const input = field.querySelector("input")!;
    const buttons = Array.from(field.querySelectorAll("button"));
    const inputBox = input.getBoundingClientRect();
    const style = getComputedStyle(input);
    const boxes = buttons.map((button) => button.getBoundingClientRect());
    return boxes.length > 0 && boxes.every((buttonBox) => buttonBox.width >= 32 && buttonBox.height >= 32
      && buttonBox.left >= inputBox.left && buttonBox.right <= inputBox.right
      && buttonBox.top >= inputBox.top && buttonBox.bottom <= inputBox.bottom)
      && (boxes.length !== 2 || boxes[0].right <= boxes[1].left)
      && Number.parseFloat(style.paddingRight) >= boxes.reduce((sum, box) => sum + box.width, 0) + 10
      && style.borderTopLeftRadius === style.borderTopRightRadius;
  }))).toBe(true);
}

async function expectNeutralSelection(field: Locator, dark: boolean) {
  await field.focus();
  await field.press("ControlOrMeta+A");
  await expect.poll(() => field.evaluate((element) => getComputedStyle(element).backgroundColor)).toBe(dark ? "rgb(32, 32, 32)" : "rgb(238, 238, 238)");
  const selected = await field.evaluate((element: HTMLInputElement | HTMLTextAreaElement) => {
    const style = getComputedStyle(element, "::selection");
    const luminance = (color: string) => color.match(/\d+/g)!.slice(0, 3).map(Number).map((channel) => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    }).reduce((sum, value, index) => sum + value * [0.2126, 0.7152, 0.0722][index], 0);
    const contrast = (left: string, right: string) => {
      const a = luminance(left), b = luminance(right);
      return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    };
    return {
      background: style.backgroundColor,
      color: style.color,
      selected: element.selectionStart === 0 && element.selectionEnd === element.value.length && element.value.length > 0,
      textContrast: contrast(style.color, style.backgroundColor),
      selectionContrast: contrast(style.backgroundColor, getComputedStyle(element).backgroundColor),
    };
  });
  expect(selected.background).toBe(dark ? "rgb(56, 56, 56)" : "rgb(216, 216, 216)");
  expect(selected.color).toBe(dark ? "rgb(242, 240, 235)" : "rgb(32, 43, 41)");
  expect(selected.selected).toBe(true);
  expect(selected.textContrast).toBeGreaterThanOrEqual(4.5);
  expect(selected.selectionContrast).toBeGreaterThanOrEqual(1.1);
  expect(selected.selectionContrast).toBeLessThanOrEqual(1.7);
}

for (const appearance of [
  { theme: "dark", colorScheme: "light", dark: true },
  { theme: "light", colorScheme: "dark", dark: false },
  { theme: "system", colorScheme: "dark", dark: true },
  { theme: "system", colorScheme: "light", dark: false },
] as const) {
  test(`text selection and focused fields are neutral gray in ${appearance.theme}/${appearance.colorScheme}`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: appearance.colorScheme });
    await installNotesMock(page, { theme: appearance.theme, values: { phone: "+15550000123", password: "synthetic-password", totpSecret: "JBSWY3DPEHPK3PXP" } });
    await page.goto("/");
    const dialog = await editNotes(page);
    await expect(dialog.getByLabel("Почта", { exact: true })).toBeEnabled();
    await dialog.getByLabel("Ссылка почты", { exact: true }).fill("https://api.icmail.pro/api/free/v4/getcode?id=person@example.test");
    for (const field of await dialog.locator("input").all()) await expectNeutralSelection(field, appearance.dark);
    const email = dialog.getByLabel("Почта", { exact: true });
    await expectNeutralSelection(email, appearance.dark);
    await page.mouse.move(0, 0);
    await dialog.screenshot({ path: `output/playwright/neutral-selection-${appearance.theme}-${appearance.colorScheme}.png` });
    await dialog.getByRole("button", { name: "Закрыть", exact: true }).click();
    await page.getByRole("button", { name: "Импорт", exact: true }).click();
    await page.getByRole("menuitem", { name: "Вставить текст" }).click();
    const textarea = page.locator(".import-start textarea");
    await textarea.fill("synthetic import selection");
    await expectNeutralSelection(textarea, appearance.dark);
  });
}

for (const theme of ["dark", "light"] as const) {
  for (const width of [1160, 840, 390]) {
    test(`notes use masked fields without clipping in ${theme} at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: width === 840 ? 560 : 760 });
      await installNotesMock(page, { theme });
      await page.goto("/");
      const dialog = await editNotes(page);
      const password = dialog.getByLabel("Пароль", { exact: true });
      const secret = dialog.getByLabel("Секрет 2FA", { exact: true });
      await expect(password).toBeEnabled();
      await checkLoginNoteFields(dialog, expect);
      await expect(password).toHaveAttribute("type", "password");
      await expect(secret).toHaveAttribute("type", "password");
      await expect(dialog.locator(".account-login-code")).toHaveCount(0);
      await expect(dialog.getByRole("button", { name: "Показать: Пароль", exact: true })).toBeVisible();
      await expect(dialog.getByRole("button", { name: "Показать: Секрет 2FA", exact: true })).toBeVisible();
      await expect(dialog.locator("footer")).toHaveCount(0);
      await expect(dialog.getByRole("button", { name: "Закрыть", exact: true })).toHaveCount(1);
      await expect(dialog.locator(".account-login-feedback")).toHaveCount(0);
      await expectSecretGeometry(dialog);
      expect(await dialog.evaluate((element) => {
        const body = element.querySelector(".relay-dialog-body")!;
        const fields = element.querySelector(".account-login-fields")!;
        const box = element.getBoundingClientRect();
        return body.scrollWidth <= body.clientWidth && fields.scrollWidth <= fields.clientWidth
          && box.left >= 0 && box.right <= innerWidth && box.top >= 36 && box.bottom <= innerHeight;
      })).toBe(true);
      const spacing = await dialog.evaluate((element) => {
        const body = element.querySelector(".relay-dialog-body")!;
        const content = element.querySelector(".account-login-notes")!.lastElementChild!.getBoundingClientRect();
        return {
          bottomGap: body.getBoundingClientRect().bottom - content.bottom,
          bodyScrolls: body.scrollHeight > body.clientHeight + 1,
        };
      });
      expect(spacing.bottomGap).toBeGreaterThanOrEqual(8);
      expect(spacing.bottomGap).toBeLessThanOrEqual(24);
      expect(spacing.bodyScrolls).toBe(false);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `output/playwright/login-notes-${theme}-${width}.png` });
    });
  }
}

test("revealing and saving notes preserves other fields and resets visibility on reopen", async ({ page }) => {
  await installNotesMock(page, { values: { phone: "+15550000123" } });
  await page.goto("/");
  let dialog = await editNotes(page);
  const password = dialog.getByLabel("Пароль", { exact: true });
  await password.fill("synthetic-password");
  const beforeSave = await dialog.boundingBox();
  await dialog.getByRole("button", { name: "Показать: Пароль", exact: true }).click();
  await expect(password).toHaveAttribute("type", "text");
  await expect(dialog.getByRole("button", { name: "Скрыть: Пароль", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([{
    email: "person@example.test", emailLink: "", phone: "+15550000123", password: "synthetic-password", totpSecret: "",
  }]);
  await expect(dialog.getByText("Сохранено", { exact: true })).toHaveCount(0);
  await expect(dialog.getByRole("status")).toHaveCount(0);
  expect(await dialog.boundingBox()).toEqual(beforeSave);
  await dialog.getByRole("button", { name: "Скрыть: Пароль", exact: true }).click();
  await expect(password).toHaveAttribute("type", "password");

  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill("GEZDGNBVGY3TQOJQ");
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  await expectSecretGeometry(dialog);
  await dialog.locator(".account-login-copy").click();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("123456");
  const copy = dialog.locator(".account-login-copy");
  await expect(copy).toHaveAttribute("aria-label", "Скопировано");
  await expect(copy).toHaveAttribute("data-copied", "true");
  await expect(copy).toHaveText("");
  await expect(copy).toHaveCSS("width", "32px");
  await expect(copy).toHaveCSS("height", "32px");
  await dialog.getByLabel("Пароль", { exact: true }).fill("synthetic-new-password");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.at(-1))).toEqual({
    email: "person@example.test", emailLink: "", phone: "+15550000123", password: "synthetic-new-password", totpSecret: "GEZDGNBVGY3TQOJQ",
  });

  dialog = await editNotes(page);
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-new-password");
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
  await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveAttribute("type", "password");
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill("");
  await expect(dialog.locator(".account-login-code")).toHaveCount(0);
  await dialog.getByLabel("Почта", { exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.at(-1)?.totpSecret)).toBe("");
});

test("notes disable both secret controls until loading finishes", async ({ page }) => {
  await installNotesMock(page, { loading: "pending", values: { password: "synthetic-password", totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.getByLabel("Пароль", { exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Показать: Пароль", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Показать: Секрет 2FA", exact: true })).toHaveCount(0);
  await expect(dialog.locator(".account-login-edit")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Копировать: Пароль", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Копировать: Секрет 2FA", exact: true })).toHaveCount(0);
  await expectSecretGeometry(dialog);
  const email = dialog.getByLabel("Почта", { exact: true });
  const before = await email.boundingBox();
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.resolveLoad());
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-password");
  await expect(dialog.getByRole("button", { name: "Показать: Пароль", exact: true })).toBeEnabled();
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  expect(await email.boundingBox()).toEqual(before);
  await dialog.getByRole("button", { name: noteLabels.add, exact: true }).click();
  await dialog.getByLabel("Ссылка почты", { exact: true }).fill("https://api.icmail.pro/api/free/v4/getcode?id=person@example.test");
  await dialog.getByLabel("Ссылка почты", { exact: true }).press("Enter");
  await expect(dialog.locator(".account-email-code strong")).toHaveText("654321");
  expect(await email.boundingBox()).toEqual(before);
});

test("a notes load failure disables editing and reveal", async ({ page }) => {
  await installNotesMock(page, { loading: "failed" });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.getByRole("alert")).toHaveText("Не удалось загрузить заметки");
  await expect(dialog.getByLabel("Пароль", { exact: true })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "Показать: Пароль", exact: true })).toBeDisabled();
  await expect(dialog.getByRole("status")).toHaveCount(0);
  await page.keyboard.press("Escape");
});

test("a notes save failure keeps the edited value for retry", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  const dialog = await editNotes(page);
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.failSave = true; });
  await dialog.getByLabel("Пароль", { exact: true }).fill("synthetic-password");
  await dialog.getByLabel("Почта", { exact: true }).click();
  await expect(dialog.getByRole("alert")).toHaveText("Не удалось сохранить заметки");
  await expect(dialog.getByRole("status")).toHaveCount(0);
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-password");
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.failSave = false; });
  await dialog.getByLabel("Пароль", { exact: true }).click();
  await dialog.getByLabel("Почта", { exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.at(-1)?.password)).toBe("synthetic-password");
  await expect(dialog.getByRole("status")).toHaveCount(0);
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});

test("2FA preview recovers after a transient command failure", async ({ page }) => {
  await installNotesMock(page, { previewFailures: 1, values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456", { timeout: 10_000 });
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.previewCalls)).toBeGreaterThanOrEqual(2);
});

test("2FA copy refreshes the code after a wall-clock jump", async ({ page }) => {
  await installNotesMock(page, { values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  await page.evaluate(() => {
    const now = Date.now;
    Date.now = () => now() + 60_000;
    (window as NotesTestWindow).__LOGIN_NOTES_TEST__.previewCode = "654321";
  });
  await dialog.locator(".account-login-copy").click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe("654321");
  await expect(dialog.locator(".account-login-code strong")).toHaveText("654321");
});

test("2FA preview refreshes when the application regains focus", async ({ page }) => {
  await installNotesMock(page, { values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  await page.evaluate(() => {
    (window as NotesTestWindow).__LOGIN_NOTES_TEST__.previewCode = "654321";
    window.dispatchEvent(new Event("focus"));
  });
  await expect(dialog.locator(".account-login-code strong")).toHaveText("654321");
});

test("2FA copy handles clipboard failure without an unhandled rejection", async ({ page }) => {
  await installNotesMock(page, { values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await blockClipboardPermissionApi(page);
  await page.evaluate(() => { document.execCommand = () => false; });
  await dialog.locator(".account-login-copy").click();
  await expect(dialog.locator(".account-login-copy")).toHaveAccessibleName("Копировать: Не удалось скопировать");
  await page.mouse.move(0, 0);
  await dialog.locator(".account-login-copy").hover();
  await expect(page.getByRole("tooltip")).toHaveText("Не удалось скопировать");
  await expect(dialog.locator(".account-login-copy")).toHaveAttribute("data-copied", "false");
  expect(errors).toEqual([]);
});

test("2FA copy discards an in-flight result after changing the secret", async ({ page }) => {
  await installNotesMock(page, { deferredPreview: true, values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await editNotes(page);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.shift()!.resolve({
    code: "123456", expiresAtMs: Date.now() + 30_000,
  }));
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  await page.evaluate(() => navigator.clipboard.writeText("synthetic-unchanged-clipboard"));
  await dialog.locator(".account-login-copy").click();
  await expect(dialog.locator(".account-login-copy")).toBeDisabled();
  await page.evaluate(() => {
    window.dispatchEvent(new Event("focus"));
    window.dispatchEvent(new Event("focus"));
  });
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill("JBSWY3DPEHPK3PXP");
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(2);
  await page.evaluate(() => {
    const state = (window as NotesTestWindow).__LOGIN_NOTES_TEST__;
    state.pendingPreviews.shift()!.resolve({ code: "111111", expiresAtMs: Date.now() + 30_000 });
    state.pendingPreviews.shift()!.resolve({ code: "654321", expiresAtMs: Date.now() + 30_000 });
  });
  await expect(dialog.locator(".account-login-code strong")).toHaveText("654321");
  await expect(dialog.locator(".account-login-copy")).toBeEnabled();
  await expect(dialog.locator(".account-login-copy")).toHaveAttribute("data-copied", "false");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("synthetic-unchanged-clipboard");
});

test("2FA preview discards an already expired response and retries", async ({ page }) => {
  await installNotesMock(page, { deferredPreview: true, values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await openNotes(page);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.shift()!.resolve({
    code: "123456", expiresAtMs: Date.now() - 1,
  }));
  await expect(dialog.locator(".account-login-code strong")).toHaveText("—");
  await expect(dialog.locator(".account-login-copy")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.shift()!.resolve({
    code: "654321", expiresAtMs: Date.now() + 30_000,
  }));
  await expect(dialog.locator(".account-login-code strong")).toHaveText("654321");
});

test("changing a 2FA secret clears the old code while the new preview is pending", async ({ page }) => {
  await installNotesMock(page, { deferredPreview: true, values: { totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  const dialog = await editNotes(page);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.shift()!.resolve({
    code: "123456", expiresAtMs: Date.now() + 30_000,
  }));
  await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill("JBSWY3DPEHPK3PXP");
  await expect(dialog.locator(".account-login-code strong")).toHaveText("—");
  await expect(dialog.locator(".account-login-copy")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.length)).toBe(1);
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill("");
  await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.pendingPreviews.shift()!.resolve({
    code: "654321", expiresAtMs: Date.now() + 30_000,
  }));
  await expect(dialog.locator(".account-login-code")).toHaveCount(0);
});

for (const fail of [false, true]) {
  test(`reverting a password during a pending save survives fail=${fail}`, async ({ page }) => {
    await installNotesMock(page, { values: { password: "synthetic-original" } });
    await page.goto("/");
    const dialog = await editNotes(page);
    await holdNextNotesSave(page);
    const password = dialog.getByLabel("Пароль", { exact: true });
    const email = dialog.getByLabel("Почта", { exact: true });
    await password.fill("synthetic-intermediate");
    await email.click();
    await password.fill("synthetic-original");
    await email.click();
    await page.evaluate((fail) => (window as unknown as { __settleNotesSave: (fail: boolean) => void }).__settleNotesSave(fail), fail);
    if (fail) {
      await expect(dialog.getByRole("alert")).toBeVisible();
      await password.click();
      await email.click();
    }
    await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.at(-1)?.password))
      .toBe("synthetic-original");
    await expect(dialog.getByRole("alert")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect((await openNotes(page)).getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-original");
  });
}

test("saved login notes survive a failed follow-up snapshot without an unhandled rejection", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  const dialog = await editNotes(page);
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
      __notesSnapshotFailures: number;
    };
    host.__notesSnapshotFailures = 0;
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      if (command === "get_local_runtime_state") {
        host.__notesSnapshotFailures += 1;
        throw new Error("Synthetic notes snapshot failure");
      }
      return invoke(command, args, options);
    };
  });
  await dialog.getByLabel("Почта", { exact: true }).fill("updated@example.test");
  await dialog.getByLabel("Пароль", { exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.at(-1)?.email))
    .toBe("updated@example.test");
  await expect.poll(() => page.evaluate(() => (window as unknown as { __notesSnapshotFailures: number }).__notesSnapshotFailures)).toBeGreaterThan(0);
  await page.waitForTimeout(100);
  expect(errors).toEqual([]);
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});

test("retrying failed notes saves only the newest queued password", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  const dialog = await editNotes(page);
  await holdNextNotesSave(page);
  const password = dialog.getByLabel("Пароль", { exact: true });
  const email = dialog.getByLabel("Почта", { exact: true });
  await password.fill("synthetic-first");
  await email.click();
  await password.fill("synthetic-second");
  await email.click();
  await password.fill("synthetic-latest");
  await page.evaluate(() => (window as unknown as { __settleNotesSave: (fail: boolean) => void }).__settleNotesSave(true));
  await expect(dialog.getByRole("alert")).toBeVisible();
  await email.click();
  await expect(dialog.getByRole("alert")).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates.map((value) => value.password)))
    .toEqual(["synthetic-latest"]);
  await page.keyboard.press("Escape");
  const reopened = await openNotes(page);
  await expect(reopened.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-latest");
});

for (const client of ["Codex", "SIWC", "Excel"]) {
  test(`new ${client} sign-in keeps pre-login notes and attaches them only after completion`, async ({ page }, testInfo) => {
    if (client === "Excel") await page.setViewportSize({ width: 390, height: 560 });
    await installNotesMock(page, { populated: false });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.getByRole("button", { name: "Войти", exact: true }).first().click();
    const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
    await dialog.getByText(client, { exact: true }).click();
    const details = dialog.getByRole("button", { name: "Данные для входа", exact: true });
    await details.click();
    const values = { email: "manual@example.test", emailLink: "", phone: "", password: "synthetic-password", totpSecret: "GEZDGNBVGY3TQOJQ" };
    await dialog.getByLabel("Почта", { exact: true }).fill(values.email);
    await checkLoginNoteFields(dialog, expect);
    await dialog.getByLabel("Пароль", { exact: true }).fill(values.password);
    await dialog.getByLabel("Секрет 2FA", { exact: true }).fill(values.totpSecret);
    await expect(dialog.locator(".account-login-code strong")).toHaveText("123456");
    await expectSecretGeometry(dialog);
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
    await details.click();
    await details.click();
    await expect(dialog.getByLabel("Почта", { exact: true })).toHaveValue(values.email);
    await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveCount(0);
    await dialog.getByRole("button", { name: "Изменить", exact: true }).click();
    await expect(dialog.locator('input[type="tel"]')).toHaveCount(0);
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue(values.password);
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
    await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveValue(values.totpSecret);
    expect(await dialog.evaluate((element) => {
      const box = element.getBoundingClientRect();
      const body = element.querySelector(".relay-dialog-body")!;
      return box.left >= 0 && box.right <= innerWidth && box.top >= 36 && box.bottom <= innerHeight
        && body.scrollWidth <= body.clientWidth;
    })).toBe(true);
    await page.screenshot({ path: testInfo.outputPath("pre-login-notes.png") });
    await dialog.getByRole("button", { name: "Открыть форму", exact: true }).click();
    await expect(dialog.getByRole("timer")).toBeVisible();
    await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([values]);
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updatedAccounts)).toEqual(["account_synthetic"]);
    const saved = await editNotes(page);
    await expect(saved.getByLabel("Почта", { exact: true })).toHaveValue(values.email);
    await expect(saved.getByLabel("Пароль", { exact: true })).toHaveValue(values.password);
    await expect(saved.getByLabel("Секрет 2FA", { exact: true })).toHaveValue(values.totpSecret);
  });
}

test("finishing sign-in saves notes from before the method change", async ({ page }) => {
  await installNotesMock(page);
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let attempt = 0;
    host.__TAURI_INTERNALS__.invoke = async (command, args, options) => {
      const result = await invoke(command, args, options);
      return command === "start_codex_oauth" ? { ...result as object, loginId: `oauth_synthetic_${++attempt}` } : result;
    };
  });
  await page.getByRole("button", { name: "Войти", exact: true }).first().click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  const password = dialog.getByLabel("Пароль", { exact: true });
  await password.fill("synthetic-before-switch");
  await dialog.getByText("SIWC", { exact: true }).click();
  await dialog.getByRole("button", { name: "Открыть форму", exact: true }).click();
  await expect(password).toHaveValue("synthetic-before-switch");
  await expect(dialog.getByRole("timer")).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic_1", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  const saved = await openNotes(page);
  await expect(saved.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-before-switch");
});

test("cancelling keeps the draft separate from the card until explicitly cleared", async ({ page }) => {
  const readDraft = await installNotesMock(page, { values: { password: "synthetic-stored-password" } });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("button", { name: "Войти", exact: true }).first().click();
  let dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("");
  await dialog.getByLabel("Пароль", { exact: true }).fill("synthetic-cancelled-password");
  await dialog.locator("header > button").click();
  await expect(dialog).toHaveCount(0);
  await page.getByRole("button", { name: "Войти", exact: true }).first().click();
  dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await expect(dialog.getByRole("button", { name: "Данные для входа", exact: true })).toHaveAttribute("aria-expanded", "true");
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-cancelled-password");
  await dialog.getByRole("button", { name: "Изменить", exact: true }).click();
  await dialog.getByLabel("Пароль", { exact: true }).fill("");
  await expect.poll(readDraft).toBeNull();
  await dialog.getByRole("button", { name: "Открыть форму", exact: true }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
  const saved = await openNotes(page);
  await expect(saved.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-stored-password");
});

async function newSignIn(page: Page) {
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.getByRole("button", { name: "Войти", exact: true }).first().click();
  return page.getByRole("dialog", { name: "Войти", exact: true });
}

async function completeSignIn(page: Page, dialog: Locator) {
  await dialog.getByRole("button", { name: "Открыть форму", exact: true }).click();
  await expect(dialog.getByRole("timer")).toBeVisible();
  await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
  await expect(dialog).toHaveCount(0);
}

test("a paste is saved without blur, restored after reload and consumed even if folded after review", async ({ page }) => {
  const readDraft = await installNotesMock(page, { populated: false });
  await page.goto("/");
  const dialog = await newSignIn(page);
  const notes = dialog.getByRole("button", { name: "Данные для входа", exact: true });
  await notes.click();
  const email = "draft@example.test";
  const fields = { email, emailLink: `https://mail.example.test/latest?to=${encodeURIComponent(email)}`,
    password: "synthetic-paste", totpSecret: "JBSWY3DPEHPK3PXP" };
  await dialog.getByLabel("Почта", { exact: true }).fill(fields.email);
  await dialog.getByLabel("Секрет 2FA", { exact: true }).fill(fields.totpSecret);
  await dialog.getByLabel("Ссылка почты", { exact: true }).fill(fields.emailLink);
  await expect(dialog.locator(".account-email-code strong")).toHaveText("654321");
  const password = dialog.getByLabel("Пароль", { exact: true });
  await password.fill(fields.password);
  await expect.poll(() => readDraft()?.fields).toEqual(fields);
  await expect(password).toBeFocused();
  const browserState = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]));
  for (const value of Object.values(fields)) expect(browserState).not.toContain(value);
  await page.reload();
  await newSignIn(page);
  await expect(password).toHaveValue(fields.password);
  await expect(password).toHaveAttribute("type", "password");
  await expect(dialog.getByLabel("Почта", { exact: true })).toHaveValue(fields.email);
  await dialog.getByRole("button", { name: "Изменить", exact: true }).click();
  await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveValue(fields.totpSecret);
  await expect(dialog.getByLabel("Ссылка почты", { exact: true })).toHaveValue(fields.emailLink);
  await expect(dialog.locator(".account-email-code")).toHaveCount(0);
  await notes.click();
  await completeSignIn(page, dialog);
  await expect.poll(readDraft).toBeNull();
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates))
    .toEqual([{ ...fields, phone: "" }]);
});

test("an unopened folded draft is not silently attached to another sign-in", async ({ page }) => {
  const readDraft = await installNotesMock(page);
  await page.goto("/");
  const dialog = await newSignIn(page);
  const notes = dialog.getByRole("button", { name: "Данные для входа", exact: true });
  await notes.click();
  await dialog.getByLabel("Пароль", { exact: true }).fill("synthetic-previous");
  await notes.click();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await newSignIn(page);
  await expect(notes).toHaveAttribute("aria-expanded", "false");
  await completeSignIn(page, dialog);
  expect(readDraft()?.fields.password).toBe("synthetic-previous");
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
});

test("a failed autosave never attaches the older draft and the latest edit can be retried", async ({ page }) => {
  const readDraft = await installNotesMock(page);
  await page.goto("/");
  const dialog = await newSignIn(page);
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  const password = dialog.getByLabel("Пароль", { exact: true });
  await password.fill("synthetic-old");
  await expect.poll(() => readDraft()?.fields.password).toBe("synthetic-old");
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.failSave = true; });
  await password.fill("synthetic-latest");
  await expect(dialog.getByRole("alert")).toHaveText("Не удалось сохранить заметки");
  await completeSignIn(page, dialog);
  await expect(page.getByText(/Аккаунт сохранён, но заметки не перенесены/).first()).toBeVisible();
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
  expect(readDraft()?.fields.password).toBe("synthetic-old");
  await newSignIn(page);
  await expect(password).toHaveValue("synthetic-latest");
  await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.failSave = false; });
  await dialog.getByRole("button", { name: "Изменить", exact: true }).click();
  await password.focus();
  await password.press("Tab");
  await expect.poll(() => readDraft()?.fields.password).toBe("synthetic-latest");
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});

for (const failure of ["oauth", "attachment"] as const) {
  test(`${failure} failure leaves the draft recoverable and never overwrites the saved password`, async ({ page }) => {
    const readDraft = await installNotesMock(page, { oauthCompletionError: failure === "oauth", values: { password: "synthetic-old" } });
    await page.goto("/");
    const dialog = await newSignIn(page);
    await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
    await dialog.getByLabel("Пароль", { exact: true }).fill("synthetic-recover");
    await expect.poll(() => readDraft()?.fields.password).toBe("synthetic-recover");
    if (failure === "attachment") await page.evaluate(() => { (window as NotesTestWindow).__LOGIN_NOTES_TEST__.failAttachment = true; });
    await completeSignIn(page, dialog);
    if (failure === "oauth") {
      await page.locator(".oauth-failure").getByRole("button", { name: "Закрыть", exact: true }).last().click();
    } else {
      await expect(page.getByText(/Аккаунт сохранён, но заметки не перенесены/).first()).toBeVisible();
    }
    await newSignIn(page);
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-recover");
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
  });
}

test("reauthentication lets the user request a code from the saved link without rewriting notes", async ({ page }, info) => {
  await page.clock.install();
  const emailLink = "https://mail.example.test/box/person%40example.test";
  await installNotesMock(page, { reauthentication: true, values: { emailLink, password: "synthetic", totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.locator(".account-card").first().getByRole("button", { name: "Требуется вход", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await checkStoredCodeLink(dialog, emailLink, expect, info, noteLabels);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBe(1);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
});

test("reauthentication shows compact masked details and leaves unedited notes intact", async ({ page }, info) => {
  await installNotesMock(page, { reauthentication: true, values: { password: "synthetic-password", totpSecret: "GEZDGNBVGY3TQOJQ" } });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.locator(".account-card").first().getByRole("button", { name: "Требуется вход", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  const details = dialog.getByRole("button", { name: "Данные для входа", exact: true });
  await details.click();
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue("synthetic-password");
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
  await expectSecretGeometry(dialog);
  await checkNotesAcrossSignInPage(dialog, dialog.locator(".oauth-link-actions .primary"), expect, false);
  await expect(dialog.getByLabel("Почта", { exact: true })).toHaveValue("person@example.test");
  const hint = dialog.locator(".oauth-network-hint");
  await expect(hint).toHaveText("Последний вход через прокси · Соединенные Штаты");
  const box = (await dialog.locator(".oauth-notes").boundingBox())!;
  expect((await hint.boundingBox())!.y - box.y - box.height).toBeLessThanOrEqual(16);
  await checkCompactNotes(dialog, expect, info, noteLabels, "sign-in");
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.emailCodeCalls)).toBe(0);
  await dialog.getByRole("button", { name: "Показать: Пароль", exact: true }).click();
  await details.click();
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
  await details.click();
  await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
});

for (const [source, target, label] of [
  ["codex", "siwc", "SIWC"],
  ["siwc", "excel_bps", "Excel"],
  ["excel_bps", "codex", "Codex"],
] as const) {
  test(`adding ${target} to ${source} shows and edits the original card notes without reusing its grant`, async ({ page }) => {
    const values = { email: "person@example.test", emailLink: "", phone: "+15550000123", password: "synthetic-source-password", totpSecret: "GEZDGNBVGY3TQOJQ" };
    await installNotesMock(page, { values, accountRouteKinds: [source], oauthCompletedRouteKind: target });
    await page.goto("/");
    await page.getByRole("button", { name: "Подключения", exact: true }).click();
    await page.locator(".account-route-selector > button").click();
    await page.getByRole("option", { name: `${label} · Подключить`, exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
    const details = dialog.getByRole("button", { name: "Данные для входа", exact: true });
    await details.click();
    await expect(dialog.getByLabel("Почта", { exact: true })).toHaveValue(values.email);
    await dialog.getByRole("button", { name: "Изменить", exact: true }).click();
    await expect(dialog.getByLabel("Телефон", { exact: true })).toHaveCount(0);
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue(values.password);
    await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveValue(values.totpSecret);
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveAttribute("type", "password");
    await expect(dialog.getByLabel("Секрет 2FA", { exact: true })).toHaveAttribute("type", "password");
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
    const updatedPassword = "synthetic-updated-password";
    await dialog.getByLabel("Пароль", { exact: true }).fill(updatedPassword);
    await details.click();
    await expect.poll(() => page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updatedAccounts)).toEqual(["account_synthetic_1"]);
    await details.click();
    await expect(dialog.getByLabel("Пароль", { exact: true })).toHaveValue(updatedPassword);
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([
      { ...values, password: updatedPassword },
    ]);
    const started = await page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: Array<{ command: string; args: Record<string, unknown> }> }).__TAURI_TEST_INVOKES__.find((call) => call.command === "start_codex_oauth"));
    expect(started?.args.clientKind).toBe(target);
    expect(started?.args.accountId).toBeUndefined();
    await emitTauriEvent(page, "relay-oauth-status", { loginId: "oauth_synthetic", status: "callback_received" });
    await expect(dialog).toHaveCount(0);
    await expect(page.locator(".account-route-selector > button")).toHaveAttribute("data-value", target);
    expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updatedAccounts)).toEqual(["account_synthetic_1"]);
    const saved = await openNotes(page);
    await expect(saved.getByLabel("Пароль", { exact: true })).toHaveValue(updatedPassword);
    await expect(saved.getByLabel("Телефон", { exact: true })).toHaveCount(0);
  });
}

test("a route notes load failure leaves stored notes untouched and fields disabled", async ({ page }) => {
  await installNotesMock(page, { loading: "failed", accountRouteKinds: ["siwc"] });
  await page.goto("/");
  await page.getByRole("button", { name: "Подключения", exact: true }).click();
  await page.locator(".account-route-selector > button").click();
  await page.getByRole("option", { name: "Codex · Подключить", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Войти", exact: true });
  await dialog.getByRole("button", { name: "Данные для входа", exact: true }).click();
  await expect(dialog.getByRole("alert")).toBeVisible();
  await expect(dialog.getByLabel("Пароль", { exact: true })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(await page.evaluate(() => (window as NotesTestWindow).__LOGIN_NOTES_TEST__.updates)).toEqual([]);
});
