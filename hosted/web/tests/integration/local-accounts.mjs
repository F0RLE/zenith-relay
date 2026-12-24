import { expect } from "@playwright/test";
import { join } from "node:path";
import { fixturePath } from "../../../test-support/files.mjs";
import { openOwnerSection } from "./owner-navigation-flow.mjs";
import { signInOwner } from "./owner-session.mjs";
import { checkLocalCabinet } from "./local-cabinet.mjs";

const route = "/admin/connections";
const api = "/api/hosted/v1/admin/local-accounts";
const plain = JSON.stringify({ format: "zenith", version: 2,
  proxies: ["http://fixture-proxy:synthetic-ignored-proxy-password@proxy.example.test:8888"], accounts: [
  {
    provider: "openai", name: "Imported fixture", oauth_client_kind: "siwc",
    auth: { type: "oauth", accessToken: "synthetic-local-access" },
    siwc: { issuer: "https://auth.openai.com", clientId: "oaiapp_fixture", subject: "fixture-plain",
      hostId: "fixture-host", scopes: ["resource.invoke", "chatgpt.tokens.use.direct"] },
    proxyIndex: 0,
  },
  {
    provider: "openai", name: "Excel fixture", oauth_client_kind: "excel_bps",
    auth: { type: "oauth", accessToken: "synthetic-excel-access" },
    identity: { accountId: "fixture-excel", userId: "fixture-user" },
  },
  {
    provider: "openai", name: "Codex fixture", oauth_client_kind: "codex",
    auth: { type: "oauth", accessToken: "synthetic-other-access" }, identity: { accountId: "fixture-codex" },
  },
  { provider: "openai", auth: { type: "oauth" } },
] });

export async function checkLocalAccounts(page, origin, exchange) {
  const header = page.locator("header.relay-workspace-header");
  const dialog = page.getByRole("dialog");
  const file = dialog.locator('input[type="file"]');
  const choose = () => file.setInputFiles({ name: "accounts.json", mimeType: "application/json", buffer: Buffer.from(plain) });
  const fetchStatus = (url, init) => page.evaluate(async ({ url, init }) => (await fetch(url, init)).status, { url, init });
  const identitiesUrl = `${api}/identities`;
  const catalogUrl = "/api/hosted/v1/admin/pools/model-display-order";
  const readIdentities = (ids, csrf) => ({
    method: "POST", headers: { "Content-Type": "application/json", ...(csrf && { "X-Relay-CSRF": csrf }) },
    body: JSON.stringify({ ids }),
  });
  const importButton = () => header.getByRole("button", { name: "Import", exact: true }).click();
  const addAccount = () => header.getByRole("button", { name: "Sign in", exact: true }).click();
  const card = name => page.getByRole("article", { name, exact: true });
  const reauthenticate = name => card(name).getByRole("button", { name: "Sign in again", exact: true });
  const cardMenu = name => card(name).getByRole("button", { name: `Actions: ${name}`, exact: true });
  const menu = name => page.getByRole("menu", { name: `Actions: ${name}`, exact: true });
  const menuItem = (name, action) => menu(name).getByRole("menuitem", { name: action, exact: true });
  const selectCard = name => card(name).getByRole("checkbox", { name: `Select: ${name}`, exact: true });
  const capture = process.env.RELAY_TEST_LOCAL_ACCOUNTS_CAPTURE;
  const screenshot = async name => {
    if (capture) await page.screenshot({ path: join(capture, `${name}.png`), animations: "disabled" });
  };
  async function checkImportedCard(name) {
    const item = card(name);
    await expect(item.getByRole("status")).toHaveText("Sign-in required");
    await expect(item.locator(".owner-account-quota").getByRole("button")).toHaveCount(0);
    await expect(item).toHaveAttribute("data-status", "error");
    const areas = item.locator("header");
    await expect(areas.getByRole("checkbox", { name: `Select: ${name}`, exact: true })).toBeEnabled();
    await expect(areas.locator(".owner-resource-header-actions > button:first-child")).toHaveAccessibleName(`Actions: ${name}`);
    await expect(item.locator("footer").getByRole("button")).toHaveCount(0);
    await cardMenu(name).press("ArrowDown");
    await expect(menuItem(name, "Notes")).toHaveAttribute("aria-haspopup", "dialog");
    await expect(menuItem(name, "Notes")).toBeFocused();
    await expect(menuItem(name, "Move to trash")).toBeEnabled();
    await expect(menuItem(name, "Sign in again")).toHaveCount(0);
    const menuBox = await menu(name).boundingBox();
    expect(menuBox.x).toBeGreaterThanOrEqual(8);
    expect(menuBox.x + menuBox.width).toBeLessThanOrEqual(page.viewportSize().width - 7);
    await screenshot(page.viewportSize().width === 320 ? "account-menu-320" : "account-menu-desktop");
    await page.keyboard.press("Escape");
    await expect(cardMenu(name)).toBeFocused();
    if (page.viewportSize().width === 320) {
      for (const control of [cardMenu(name), selectCard(name).locator("..")]) {
        const { width, height } = await control.boundingBox();
        expect(width).toBeGreaterThanOrEqual(44);
        expect(height).toBeGreaterThanOrEqual(44);
      }
    }
  }

  await page.goto(origin + route);
  expect(await fetchStatus(api)).toBe(401);
  expect(await fetchStatus(catalogUrl)).toBe(401);
  expect(await fetchStatus(identitiesUrl, readIdentities(["00000000-0000-4000-8000-000000000001"]))).toBe(401);
  expect(await fetchStatus(`${api}/00000000-0000-4000-8000-000000000001/member`)).toBe(401);
  await signInOwner(page, origin, 200, route);
  const accounts = header.getByRole("button", { name: "Accounts", exact: true });
  const apiSources = header.getByRole("button", { name: "API sources", exact: true });
  const toolbar = page.getByRole("region", { name: "Manage connections" });
  await expect(accounts).toHaveAttribute("aria-pressed", "true");
  await expect(header.getByRole("button", { name: "Import", exact: true })).toBeVisible();
  await expect(header.getByRole("button", { name: "Sign in", exact: true })).toHaveCount(0);
  await expect(toolbar.locator("dd")).toHaveText(["0", "0", "0", "0"]);
  await expect(toolbar.getByRole("combobox")).toHaveText(["Pool: All", "Subscription: All", "Sign-in: All"]);
  await expect(toolbar.getByRole("checkbox", { name: "Select all visible connections" })).toBeDisabled();
  await expect(toolbar.getByRole("button", { name: "Show account estimates" })).toHaveCount(0);
  await screenshot("account-toolbar-desktop");
  await checkLocalCabinet(page, origin, exchange);
  await page.goto(origin + route);
  await expect(page).toHaveURL(origin + route);
  expect(await fetchStatus(api)).toBe(200);
  expect(await fetchStatus(`${api}/sign-in`, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: "{}",
  })).toBe(403);

  await openOwnerSection(page, "Overview");
  await openOwnerSection(page, "Connections");
  await expect(page).toHaveURL(origin + route);
  await expect(accounts).toHaveAttribute("aria-pressed", "true");
  await apiSources.click();
  await expect(page).toHaveURL(`${origin}${route}?tab=api`);
  await page.reload();
  await expect(apiSources).toHaveAttribute("aria-pressed", "true");
  await page.goBack();
  await expect(accounts).toHaveAttribute("aria-pressed", "true");
  await page.goForward();
  await expect(apiSources).toHaveAttribute("aria-pressed", "true");
  await openOwnerSection(page, "Connections");
  await expect(page).toHaveURL(origin + route);

  await importButton();
  await choose();
  await expect(dialog.getByText("Imported fixture", { exact: true })).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: "Select: Imported fixture" })).toBeChecked();
  await expect(dialog.getByRole("checkbox", { name: "Select: Excel fixture" })).toBeChecked();
  await expect(dialog.getByText("Unavailable here")).toBeVisible();
  await expect(dialog.getByText("Invalid entry")).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: "Select: Codex fixture" })).toBeDisabled();
  await expect(dialog.getByRole("checkbox", { name: "Select: Item 4" })).toBeDisabled();
  await screenshot("account-import-desktop");
  const abandoned = page.waitForResponse(r => r.url().startsWith(`${origin}${api}/import/`) && r.request().method() === "DELETE");
  await page.keyboard.press("Escape");
  expect((await abandoned).status()).toBe(204);
  await expect(card("Imported fixture")).toHaveCount(0);

  await page.evaluate(text => {
    const target = document.querySelector("main");
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([text], "drop.json", { type: "application/json" }));
    target.dispatchEvent(new DragEvent("dragover", { dataTransfer, bubbles: true, cancelable: true }));
  }, plain);
  await expect(page.getByText("Drop files to import")).toBeVisible();
  await page.evaluate(text => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([text], "drop.json", { type: "application/json" }));
    document.querySelector("main").dispatchEvent(new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true }));
  }, plain);
  await dialog.getByRole("button", { name: "Import: 2" }).click();
  await checkImportedCard("Imported fixture");
  await expect(card("Excel fixture").getByRole("status")).toHaveText("Sign-in required");
  await expect(toolbar.locator("dd")).toHaveText(["2", "0", "2", "0"]);
  await screenshot("account-cards-desktop");
  const estimates = card("Imported fixture").locator(".owner-account-values");
  const estimateToggle = toolbar.getByRole("button", { name: "Show account estimates", exact: true });
  await expect(estimates).toBeVisible();
  await estimateToggle.click();
  await page.reload();
  await expect(estimateToggle).toHaveAttribute("aria-pressed", "false");
  await expect(estimates).toHaveCount(0);
  await estimateToggle.click();
  await page.reload();
  await expect(estimateToggle).toHaveAttribute("aria-pressed", "true");
  await expect(estimates).toBeVisible();
  const { items, sign_in_methods, member_rules } = await page.evaluate(async url => (await (await fetch(url)).json()).data, api);
  expect(member_rules).toBe(true);
  expect(sign_in_methods).toEqual(["codex", "siwc", "excel_bps"]);
  expect(items).toEqual([
    expect.objectContaining({ label: "Imported fixture", method: "siwc", state: "sign_in_required", exportable: false }),
    expect.objectContaining({ label: "Excel fixture", method: "excel_bps", state: "sign_in_required", exportable: false }),
  ]);
  const pool = toolbar.getByRole("combobox", { name: "Pool" });
  await pool.click();
  await page.getByRole("option", { name: "In pool", exact: true }).click();
  await expect(card("Imported fixture")).toHaveCount(0);
  await pool.click();
  await page.getByRole("option", { name: "Outside pool", exact: true }).click();
  await expect(card("Imported fixture")).toBeVisible();
  expect(JSON.stringify(items)).not.toContain("synthetic-");
  expect(items[0]).not.toHaveProperty("login_notes");
  expect(await fetchStatus(`${api}/${items[0].id}/member`)).toBe(404);
  const notesUrl = `${api}/${items[0].id}/notes`;
  const emailCodeCalls = [];
  await page.route(`${origin}${api}/email-code`, route => {
    const { email } = route.request().postDataJSON();
    emailCodeCalls.push(email);
    return route.fulfill({ json: { data: {
      code: "654321",
      link: `https://api.icmail.pro/api/free/v4/getcode?id=${encodeURIComponent(email).replace(/%40/g, "@")}`,
    }, meta: { api_version: "1", request_id: "00000000-0000-4000-8000-000000000001" } } });
  });
  expect(await fetchStatus(notesUrl, { method: "POST" })).toBe(403);

  const selection = selectCard("Imported fixture");
  await selection.check();
  await expect(card("Imported fixture")).toHaveAttribute("data-selected", "true");
  await expect(toolbar.getByText("Selected: 1", { exact: true })).toBeVisible();
  const exportSelected = toolbar.getByRole("button", { name: "Export", exact: true });
  await expect(exportSelected).toBeDisabled();
  await expect(exportSelected).toHaveAccessibleDescription("No selected SIWC accounts are available to export.");
  await toolbar.getByRole("button", { name: "Clear selection", exact: true }).click();
  await expect(selection).not.toBeChecked();
  const refreshed = page.waitForResponse(r => r.url() === origin + api && r.request().method() === "GET");
  const refreshInventory = toolbar.getByRole("button", { name: "Refresh connections", exact: true });
  await refreshInventory.click();
  expect((await refreshed).status()).toBe(200);
  await expect(refreshInventory).toBeEnabled();

  async function openCardNotes() {
    const reading = page.waitForResponse(r => r.url() === origin + notesUrl && r.request().method() === "POST");
    await cardMenu("Imported fixture").click();
    await menuItem("Imported fixture", "Notes").click();
    const response = await reading;
    expect(response.status()).toBe(200);
    expect(response.headers()["cache-control"]).toBe("no-store");
  }
  await openCardNotes();
  const cardNotes = page.getByRole("dialog", { name: "Notes", exact: true });
  const cardEmail = cardNotes.getByLabel("Email", { exact: true });
  const cardPassword = cardNotes.getByLabel("Password", { exact: true });
  const editCardNotes = cardNotes.getByRole("button", { name: "Edit", exact: true });
  await expect(cardEmail).toBeEditable();
  await expect(cardNotes.getByLabel("Phone", { exact: true })).toHaveCount(0);
  const closeNotes = cardNotes.getByRole("button", { name: "Close", exact: true });
  await expect(cardNotes.getByRole("button", { name: "Save", exact: true })).toHaveCount(0);
  await screenshot("account-notes-desktop");
  const endpoint = origin + notesUrl;
  const isNotesWrite = request => request.url() === endpoint && request.method() === "PATCH";
  const release = Promise.withResolvers();
  const patches = [];
  const emailLink = "https://api.icmail.pro/api/free/v4/getcode?id=card-note@example.test";
  const holdFirstWrite = async route => {
    if (isNotesWrite(route.request())) {
      patches.push(route.request().postDataJSON());
      if (patches.length === 1) await release.promise;
    }
    await route.fallback();
  };
  await page.route(endpoint, holdFirstWrite);
  try {
    await cardEmail.fill("card-note@example.test");
    const blurred = page.waitForRequest(isNotesWrite);
    await cardEmail.blur();
    await blurred;
    await expect(cardNotes).toBeVisible();
    await expect(cardNotes.locator(".account-email-code")).toHaveCount(0);
    expect(emailCodeCalls).toEqual([]);
    await cardNotes.getByLabel("Mailbox link", { exact: true }).fill(emailLink);
    await expect(cardNotes.locator(".account-email-code strong")).toHaveText("654321");
    expect(emailCodeCalls).toContain("card-note@example.test");
    await expect(cardPassword).toBeEnabled();
    await cardPassword.fill("fixture-queued");
    await page.keyboard.press("Escape");
    await expect(closeNotes).toBeDisabled();
    expect(patches).toEqual([{ email: "card-note@example.test" }]);
    release.resolve();
    await expect(cardNotes).toHaveCount(0);
    expect(patches).toEqual([{ email: "card-note@example.test" }, { emailLink, password: "fixture-queued" }]);
  } finally {
    release.resolve();
    await page.unroute(endpoint, holdFirstWrite);
  }
  await expect(cardMenu("Imported fixture")).toBeFocused();
  await openCardNotes();
  await expect(cardEmail).toHaveValue("card-note@example.test");
  await expect(cardPassword).toHaveValue("fixture-queued");
  await expect(cardNotes.getByLabel("Mailbox link", { exact: true })).toHaveValue(emailLink);
  await expect(cardNotes.getByRole("button", { name: "Get code", exact: true })).toBeVisible();
  await expect(cardPassword).not.toBeEditable();
  await editCardNotes.click();
  const unavailable = route => isNotesWrite(route.request()) ? route.fulfill({ status: 503 }) : route.fallback();
  await page.route(endpoint, unavailable);
  await cardPassword.fill("");
  await page.keyboard.press("Escape");
  await expect(cardNotes.getByRole("alert")).toHaveText("Couldn't save notes. Try again.");
  await expect(cardPassword).toHaveValue("");
  await expect(cardNotes.getByRole("button", { name: "Close without saving" })).toBeEnabled();
  await page.unroute(endpoint, unavailable);
  const cleared = page.waitForResponse(r => isNotesWrite(r.request()));
  await closeNotes.click();
  const saved = await cleared;
  expect(saved.status()).toBe(204);
  expect(saved.request().postDataJSON()).toEqual({ password: "" });
  await expect(cardMenu("Imported fixture")).toBeFocused();
  await openCardNotes();
  await expect(cardEmail).toHaveValue("card-note@example.test");
  await expect(cardPassword).toHaveCount(0);
  await editCardNotes.click();
  await expect(cardPassword).toHaveValue("");
  await page.keyboard.press("Escape");
  await expect(cardMenu("Imported fixture")).toBeFocused();

  await importButton();
  await choose();
  await expect(dialog.getByText("Duplicate", { exact: true })).toHaveCount(2);
  await expect(dialog.getByRole("button", { name: "Import: 0" })).toBeDisabled();
  await page.keyboard.press("Escape");

  await page.setViewportSize({ width: 320, height: 740 });
  await expect(toolbar.getByRole("button", { name: "Group by subscription" })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  await checkImportedCard("Imported fixture");
  await screenshot("account-toolbar-320");
  await openCardNotes();
  await expect(cardEmail).toHaveValue("card-note@example.test");
  await screenshot("account-notes-320");
  await page.keyboard.press("Escape");
  await expect(cardMenu("Imported fixture")).toBeFocused();
  await importButton();
  await file.setInputFiles(fixturePath(exchange, "accounts.json.age"));
  const password = dialog.getByLabel("File password");
  await password.fill("fixture-wrong-password");
  await dialog.getByRole("button", { name: "Review", exact: true }).click();
  await expect(dialog.getByRole("alert")).toHaveText("Wrong password or damaged export.", { timeout: 10000 });
  await password.fill("fixture-file-password");
  await dialog.getByRole("button", { name: "Review", exact: true }).click();
  await expect(dialog.getByText("Protected fixture", { exact: true })).toBeVisible({ timeout: 10000 });
  await screenshot("account-import-320");
  await dialog.getByRole("button", { name: "Import: 1" }).click();
  await expect(card("Protected fixture")).toBeVisible();
  // Exercise the compatibility launcher for this document only; the next reload is standalone.
  const embedded = await page.addInitScript(() => {
    Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { integrated: true, locale: "en" } });
  });
  await page.reload();
  await embedded.dispose();
  const action = reauthenticate("Imported fixture");
  await expect(action).toHaveAttribute("aria-haspopup", "dialog");
  const [head, button] = await Promise.all([card("Imported fixture").locator("header").boundingBox(), action.boundingBox()]);
  expect(button.y).toBeGreaterThan(head.y + head.height);
  expect(button.x).toBeGreaterThan(head.x);
  expect(button.x + button.width).toBeLessThan(head.x + head.width);
  expect(button.height).toBeGreaterThanOrEqual(44);
  await reauthenticate("Protected fixture").click();
  const notes = dialog.getByRole("button", { name: "Sign-in details", exact: true });
  const editNotes = dialog.getByRole("button", { name: "Edit", exact: true });
  await notes.click();
  await expect(dialog.getByLabel("Email", { exact: true })).toHaveValue("protected-notes@example.test");
  await expect(dialog.getByLabel("Phone", { exact: true })).toHaveCount(0);
  await expect(dialog.getByLabel("Password", { exact: true })).toHaveValue("synthetic-protected-note");
  await expect(dialog.getByLabel("2FA secret", { exact: true })).toHaveCount(0);
  await editNotes.click();
  await expect(dialog.getByLabel("2FA secret", { exact: true })).toHaveValue("GEZDGNBVGY3TQOJQ");
  const listed = await page.evaluate(async path => (await fetch(path)).text(), api);
  for (const value of ["protected-notes@example.test", "+12025550187", "synthetic-protected-note", "GEZDGNBVGY3TQOJQ"]) {
    expect(listed).not.toContain(value);
  }
  await notes.click();
  await page.keyboard.press("Escape");

  const context = page.context();
  const provider = "https://auth.openai.com/**";
  const providerFixture = route => route.fulfill({ contentType: "text/plain", body: "Provider sign-in fixture" });
  await context.route(provider, providerFixture);
  async function startMethod(launch) {
    const newTab = context.waitForEvent("page");
    const starting = page.waitForResponse(r => r.url() === `${origin}${api}/sign-in` && r.request().method() === "POST");
    await launch();
    const response = await starting;
    expect(response.status()).toBe(200);
    const providerTab = await newTab;
    await expect(providerTab.getByText("Provider sign-in fixture")).toBeVisible();
    const authUrl = new URL(providerTab.url());
    const callback = new URL(authUrl.searchParams.get("redirect_uri"));
    callback.searchParams.set("state", authUrl.searchParams.get("state"));
    callback.searchParams.set("error", "access_denied");
    return { authUrl, callback, providerTab, response, id: (await response.json()).data.id };
  }
  const continueWith = label => dialog.getByRole("button", { name: `Continue with ${label} (opens in a new tab)`, exact: true });
  const signIn = continueWith("SIWC");
  const link = dialog.getByRole("link", { name: "Open link (opens in a new tab)", exact: true });
  const reopen = dialog.getByRole("link", { name: "Reopen sign-in (opens in a new tab)", exact: true });
  const timer = dialog.getByRole("timer");
  const { authUrl, providerTab, response: started } = await startMethod(() => reauthenticate("Imported fixture").press("Enter"));
  await expect(reopen).toHaveAttribute("href", authUrl.href);
  await expect(signIn).toHaveCount(0);
  await expect(timer).toHaveText(/Link expires in\s*\d+:\d{2}/);
  await expect(dialog.getByRole("button", { name: "Copy sign-in link", exact: true })).toHaveCount(0);
  expect(authUrl.origin).toBe("https://auth.openai.com");
  expect(authUrl.searchParams.get("client_id")).toBe("oaiapp_fixture");
  const callback = new URL(authUrl.searchParams.get("redirect_uri"));
  expect([callback.protocol, callback.hostname, callback.pathname]).toEqual(["http:", "127.0.0.1", "/auth/callback"]);
  expect(await providerTab.evaluate(() => [window.opener === null, document.referrer])).toEqual([true, ""]);
  await providerTab.close();
  await expect(page).toHaveURL(origin + route);
  await expect(dialog.locator(".oauth-page")).toHaveCount(0);
  await expect(dialog.getByText("Confirm access in ChatGPT, then return here.")).toHaveCount(0);
  const csrf = started.request().headers()["x-relay-csrf"];
  expect(await fetchStatus(identitiesUrl, readIdentities([items[0].id]))).toBe(403);
  expect(await fetchStatus(identitiesUrl, readIdentities([], csrf))).toBe(400);
  const references = await page.evaluate(async ({ url, init }) => {
    const response = await fetch(url, init);
    return { status: response.status, cache: response.headers.get("cache-control"), data: (await response.json()).data };
  }, { url: identitiesUrl, init: readIdentities(items.map(item => item.id), csrf) });
  expect(references).toEqual({ status: 200, cache: "no-store", data: { items: [] } });
  expect(started.request().postDataJSON()).toEqual({ method: "siwc", target: items[0].id });
  const switchBody = { method: "excel_bps", revision: items[0].revision };
  const switchPath = `${api}/${items[0].id}/route`;
  expect(await fetchStatus(switchPath, { method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify(switchBody) })).toBe(403);
  expect(await fetchStatus(switchPath, { method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify(switchBody) })).toBe(409);

  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await expect(dialog.locator(".oauth-network-hint dt, .oauth-network-hint dd")).toHaveText(["Proxy in export", "proxy.example.test:8888"]);
    expect(await dialog.locator(".oauth-network-hint dd").evaluate(node => {
      const text = document.createRange();
      text.selectNodeContents(node);
      return text.getClientRects().length;
    })).toBe(1);
  const revealed = page.waitForResponse(r => r.url() === origin + notesUrl && r.request().method() === "POST");
  await notes.click();
  const initialNotes = await revealed;
  expect(initialNotes.status()).toBe(200);
  expect(initialNotes.headers()["cache-control"]).toBe("no-store");
  const email = dialog.getByLabel("Email", { exact: true });
  const pass = dialog.getByLabel("Password", { exact: true });
  const secret = dialog.getByLabel("2FA secret", { exact: true });
  await editNotes.click();
  await email.fill("fixture@example.test");
  await pass.fill("fixture-note-password");
  await expect(dialog.getByLabel("Phone", { exact: true })).toHaveCount(0);
  await secret.fill("TESTFIXTURESECRET");
  await dialog.getByRole("button", { name: "Show: Password", exact: true }).click();
  await expect(pass).toHaveAttribute("type", "text");
  await notes.click();
  await notes.click();
  await expect(pass).toHaveValue("fixture-note-password");
  await expect(pass).toHaveAttribute("type", "password");
  await editNotes.click();
  await expect(secret).toHaveAttribute("type", "password");
  expect(await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))).not.toContain("fixture-note-password");

  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin });
  const paste = async (field, text, expectValue = true) => {
    await page.bringToFront();
    await page.evaluate(value => navigator.clipboard.writeText(value), text);
    await field.press("Control+V");
    await page.evaluate(() => navigator.clipboard.writeText(""));
    if (expectValue) await expect(field).toHaveValue(text);
  };
  await pass.fill("");
  await paste(pass, "fixture-after-start");
  const bounds = await dialog.boundingBox();
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(320);
  await screenshot("account-sign-in-320");
  const canceled = page.waitForResponse(r => r.url().startsWith(`${origin}${api}/sign-in/`) && r.request().method() === "DELETE");
  await page.keyboard.press("Escape");
  const cancel = await canceled;
  expect(cancel.status()).toBe(204);
  await expect(reauthenticate("Imported fixture")).toBeFocused();
  const readStatus = url => page.evaluate(async url => (await (await fetch(url)).json()).data.status, url);
  expect(await readStatus(cancel.url())).toBe("canceled");

  // Simulate a tab that was closed before it received the start response.
  const abandonedSignIn = await page.evaluate(async ({ url, csrf }) => {
    const reply = await fetch(url, {
      method: "POST", headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf }, body: "{}",
    });
    if (!reply.ok) throw new Error(`Could not prepare abandoned attempt: ${reply.status}`);
    return (await reply.json()).data.id;
  }, { url: `${api}/sign-in`, csrf });
  const abandonedSignInUrl = `${api}/sign-in/${abandonedSignIn}`;
  expect(await readStatus(abandonedSignInUrl)).toBe("pending");
  const darkTheme = page.getByRole("button", { name: "Dark theme", exact: true });
  const changeTheme = capture && await darkTheme.isVisible();
  if (changeTheme) await darkTheme.click();
  const restored = page.waitForResponse(r => r.url() === origin + notesUrl && r.request().method() === "POST");
  const restoredSignIn = await startMethod(() => reauthenticate("Imported fixture").click());
  await restoredSignIn.providerTab.close();
  await expect(notes).toHaveAttribute("aria-expanded", "true");
  expect((await restored).status()).toBe(200);
  await expect(pass).toHaveCount(0);
  await editNotes.click();
  await expect(pass).toBeEnabled();
  await expect(pass).toHaveValue("");
  await notes.click();
  await page.keyboard.press("Escape");
  await addAccount();
  await expect(notes).toHaveAttribute("aria-expanded", "false");
  await expect(dialog.getByRole("radio")).toHaveCount(3);
  await expect(dialog.getByRole("radio", { name: "Codex", exact: true })).toBeChecked();
  await dialog.getByText("SIWC", { exact: true }).click();
  await expect(dialog.getByRole("radio", { name: "SIWC", exact: true })).toBeChecked();
  await signIn.hover();
  await expect(dialog.getByRole("tooltip")).toHaveText("Opens in a new tab");
  await page.evaluate(() => {
    const original = window.open;
    window.open = () => { window.open = original; return null; };
  });
  await signIn.click();
  await expect(link).toBeFocused();
  await expect(dialog.getByRole("button", { name: "Copy sign-in link", exact: true })).toBeVisible();
  await expect(link).toHaveCSS("text-decoration-line", "none");
  expect(await readStatus(abandonedSignInUrl)).toBe("canceled");
  await expect(link).toHaveAttribute("target", "_blank");
  await expect(link).toHaveAttribute("rel", "noopener noreferrer");
  const fallback = context.waitForEvent("page");
  await link.press("Enter");
  const fallbackTab = await fallback;
  await expect(fallbackTab.getByText("Provider sign-in fixture")).toBeVisible();
  const retryAuthorization = new URL(fallbackTab.url());
  expect(retryAuthorization.searchParams.get("client_id")).toBe("dynamic_agent_client");
  const denied = new URL(retryAuthorization.searchParams.get("redirect_uri"));
  denied.searchParams.set("error", "access_denied");
  denied.searchParams.set("state", "wrong-state");
  expect((await fallbackTab.goto(denied.href)).status()).toBe(400);
  denied.searchParams.set("state", retryAuthorization.searchParams.get("state"));
  expect((await fallbackTab.goto(denied.href)).status()).toBe(200);
  await fallbackTab.close();
  await expect(dialog.getByRole("alert")).toHaveText("Sign-in wasn’t completed. Try again.");
  await expect(signIn).toBeEnabled();
  await expect(timer).toHaveCount(0);
  if (capture) {
    await page.setViewportSize({ width: 1280, height: 900 });
    await expect(page.locator(".hosted-app")).toHaveAttribute("data-theme", "dark");
    await screenshot("account-sign-in-desktop");
    await page.setViewportSize({ width: 320, height: 740 });
  }
  await page.keyboard.press("Escape");
  await addAccount();
  const codex = await startMethod(() => continueWith("Codex").click());
  expect(codex.authUrl.pathname).toBe("/oauth/authorize");
  expect([codex.callback.protocol, codex.callback.hostname, codex.callback.pathname]).toEqual(["http:", "localhost", "/auth/callback"]);
  expect(["1455", "1457"]).toContain(codex.callback.port);
  expect((await codex.providerTab.goto(codex.callback.href)).status()).toBe(200);
  await codex.providerTab.close();
  await expect(dialog.getByRole("alert")).toHaveText("Sign-in wasn’t completed. Try again.");
  await dialog.getByText("Excel", { exact: true }).click();
  const excel = await startMethod(() => continueWith("Excel").click());
  expect(excel.authUrl.pathname).toBe("/api/accounts/authorize");
  expect(excel.callback.origin).toBe("https://bps.openai.com");
  expect(excel.callback.pathname).toMatch(/^\/basispoints\/extension\/[^/]+\/auth\/callback$/);
  await excel.providerTab.close();
  const excelEndpoint = `${api}/sign-in/${excel.id}/callback`;
  const returnLink = dialog.getByLabel("Return link", { exact: true });
  const complete = dialog.getByRole("button", { name: "Finish sign-in", exact: true });
  const body = JSON.stringify({ url: excel.callback.href });
  expect(await fetchStatus(excelEndpoint, { method: "POST", headers: { "Content-Type": "application/json" }, body })).toBe(403);
  await returnLink.fill("https://example.test/auth/callback");
  await complete.click();
  await expect(dialog.getByRole("alert")).toHaveText("That isn’t the return link for this sign-in.");
  expect(await readStatus(`${api}/sign-in/${excel.id}`)).toBe("pending");
  await screenshot("account-sign-in-excel-320");
  const accepted = page.waitForResponse(r => r.url() === origin + excelEndpoint && r.request().method() === "POST");
  await paste(returnLink, excel.callback.href, false);
  expect((await accepted).status()).toBe(204);
  await expect(dialog.getByRole("alert")).toHaveText("Sign-in wasn’t completed. Try again.");
  expect(await readStatus(`${api}/sign-in/${excel.id}`)).toBe("failed");
  expect(await fetchStatus(excelEndpoint, { method: "POST", headers: {
    "Content-Type": "application/json", "X-Relay-CSRF": csrf,
  }, body })).toBe(400);
  await page.keyboard.press("Escape");
  const target = items[1].id;
  const writeHeaders = { "Content-Type": "application/json", "X-Relay-CSRF": csrf };
  const catalog = await page.evaluate(async url => {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`Account catalog returned ${response.status}`);
    return (await response.json()).data;
  }, catalogUrl);
  expect(catalog).toMatchObject({ has_custom_order: false, items: [] });
  const catalogEdit = {
    method: "PUT",
    body: JSON.stringify({ expected_revision: catalog.revision, model_display_order: [] }),
  };
  expect(await fetchStatus(catalogUrl, { ...catalogEdit, headers: { "Content-Type": "application/json" } })).toBe(403);
  expect(await fetchStatus(catalogUrl, { ...catalogEdit, headers: writeHeaders })).toBe(200);
  expect(await fetchStatus(catalogUrl, { ...catalogEdit, headers: writeHeaders,
    body: JSON.stringify({ expected_revision: catalog.revision, model_display_order: ["unknown-model"] }),
  })).toBe(400);
  expect(await fetchStatus(`${api}/${target}/settings`, {
    method: "POST", headers: writeHeaders, body: JSON.stringify({
      action: "quota_limit", revision: items[1].revision, window: "week", basis_points: 8_000, expected_basis_points: 10_000,
    }),
  })).toBe(409);
  expect(await fetchStatus(`${api}/sign-in`, {
    method: "POST", headers: writeHeaders, body: JSON.stringify({ method: "codex", target }),
  })).toBe(404);
  const retry = await startMethod(() => reauthenticate("Excel fixture").click());
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await notes.click();
  await retry.providerTab.close();
  await paste(email, "pasted@example.test");
  const excelNotes = `${api}/${target}/notes`;
  const changes = { email: "pasted@example.test" };
  expect(await fetchStatus(excelNotes, {
    method: "PATCH", headers: { "Content-Type": "application/json" }, body: JSON.stringify(changes),
  })).toBe(403);
  const signInStatus = `${origin}${api}/sign-in/${retry.id}`;
  // Simulate only the successful status; the notes patch still goes to the real server.
  await page.route(signInStatus, route => route.request().method() === "GET"
    ? route.fulfill({ json: { meta: { api_version: "1", request_id: target }, data: { status: "completed", account_id: target } } })
    : route.fallback());
  const patched = await page.waitForResponse(r => r.url() === origin + excelNotes && r.request().method() === "PATCH");
  expect(patched.status()).toBe(204);
  expect(patched.request().postDataJSON()).toEqual(changes);
  await expect(dialog).toHaveCount(0);
  await page.unroute(signInStatus);
  expect(await fetchStatus(signInStatus, { method: "DELETE", headers: writeHeaders })).toBe(204);
  const reopened = await startMethod(() => reauthenticate("Excel fixture").click());
  await reopened.providerTab.close();
  await expect(email).toHaveValue(changes.email);
  await page.keyboard.press("Escape");
  await context.unroute(provider, providerFixture);
  if (changeTheme) await page.getByRole("button", { name: "Light theme", exact: true }).click();
  await expect(reauthenticate("Imported fixture")).toBeVisible();
  expect(await fetchStatus(`${api}/export`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Relay-CSRF": csrf },
    body: JSON.stringify({ ids: [items[0].id], password: "fixture-file-password" }),
  })).toBe(404);

  const membership = { accounts: [{ id: items[0].id, revision: items[0].revision }], in_pool: true };
  expect(await fetchStatus(`${api}/membership`, {
    method: "POST", headers: writeHeaders, body: JSON.stringify(membership),
  })).toBe(409);

  const settings = `${api}/${items[0].id}/settings`;
  const disable = { action: "enabled", enabled: false, revision: items[0].revision };
  expect(await fetchStatus(settings, {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(disable),
  })).toBe(403);
  const name = items[0].label;
  await cardMenu(name).click();
  await menuItem(name, "Disable").click();
  await expect(card(name)).toHaveAttribute("data-status", "disabled");
  await page.reload();
  await expect(card(name)).toHaveAttribute("data-status", "disabled");
  await cardMenu(name).click();
  await menuItem(name, "Enable").click();
  await expect(card(name)).toHaveAttribute("data-status", "error");

  await cardMenu(name).click();
  await menuItem(name, "Proxy: Direct").click();
  await dialog.getByRole("radio", { name: "Add a new proxy", exact: true }).check();
  await dialog.getByLabel("Proxy URL", { exact: true }).fill("http://fixture-user:fixture-password@proxy.example.test:8888");
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(cardMenu(name)).toBeFocused();
  const savedRoute = await page.evaluate(async path => (await (await fetch(path)).json()).data.items[0], api);
  expect(savedRoute.proxy_endpoint).toBe("http://proxy.example.test:8888");
  expect(savedRoute.revision).not.toBe(items[0].revision);
  expect(JSON.stringify(savedRoute)).not.toContain("fixture-password");
  expect(await fetchStatus(settings, {
    method: "POST", headers: writeHeaders, body: JSON.stringify(disable),
  })).toBe(409);
  await cardMenu(name).click();
  await menuItem(name, "Proxy: proxy.example.test:8888").click();
  await dialog.getByRole("radio", { name: "No proxy", exact: true }).check();
  await dialog.getByRole("button", { name: "Save", exact: true }).click();
  await expect(dialog).toBeHidden();

  const disposition = `${api}/${items[0].id}/disposition`;
  function sendDisposition(command, headers = writeHeaders) {
    return fetchStatus(disposition, { method: "POST", headers, body: JSON.stringify(command) });
  }
  const ready = await page.evaluate(async path => (await (await fetch(path)).json()).data.items[0], api);
  const currentTrash = { action: "trash", revision: ready.trash_revision ?? ready.revision };
  expect(await sendDisposition({ action: "trash" })).toBe(422);
  expect(await sendDisposition({ action: "trash", revision: items[0].revision })).toBe(409);
  expect(await sendDisposition(currentTrash, { "Content-Type": "application/json" })).toBe(403);
  expect(await sendDisposition({ action: "purge", trash_id: items[0].id })).toBe(409);
  await expect(card("Imported fixture")).toBeVisible();
  async function moveToTrash() {
    await cardMenu("Imported fixture").click();
    await menuItem("Imported fixture", "Move to trash").click();
    await expect(card("Imported fixture")).toHaveCount(0);
    await expect(accounts).toBeFocused();
    const { trashed } = await page.evaluate(async url => (await (await fetch(url)).json()).data, api);
    expect(trashed).toEqual([{
      id: items[0].id, label: items[0].label, trash_id: expect.any(String), trashed_at_ms: expect.any(Number),
    }]);
    return trashed[0].trash_id;
  }
  const trashId = await moveToTrash();
  expect(await fetchStatus(notesUrl, { method: "POST", headers: writeHeaders })).toBe(404);
  expect(await fetchStatus(`${api}/sign-in`, {
    method: "POST", headers: writeHeaders, body: JSON.stringify({ method: "siwc", target: items[0].id }),
  })).toBe(404);
  const trash = header.getByRole("button", { name: "Trash", exact: true });
  const trashSearch = page.getByRole("region", { name: "Trash", exact: true }).getByRole("searchbox");
  await trash.click();
  await page.reload();
  await expect(card("Imported fixture")).toHaveAttribute("data-kind", "account");
  await card("Imported fixture").getByRole("button", { name: "Restore", exact: true }).click();
  await expect(card("Imported fixture")).toHaveCount(0);
  await expect(trashSearch).toBeFocused();
  expect(await sendDisposition(currentTrash)).toBe(409);
  await accounts.click();
  await openCardNotes();
  await expect(cardEmail).toHaveValue("card-note@example.test");
  await page.keyboard.press("Escape");
  expect(await moveToTrash()).not.toBe(trashId);
  expect(await sendDisposition({ action: "purge", trash_id: trashId })).toBe(409);
  await trash.click();
  const erase = card("Imported fixture").getByRole("button", { name: "Delete permanently", exact: true });
  await erase.click();
  await expect(dialog.getByRole("button", { name: "Cancel", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(erase).toBeFocused();
  await erase.click();
  await dialog.getByRole("button", { name: "Yes, delete", exact: true }).click();
  await expect(dialog).toBeHidden();
  await expect(card("Imported fixture")).toHaveCount(0);
  await expect(trashSearch).toBeFocused();
  await accounts.click();
  await expect(card("Imported fixture")).toHaveCount(0);
  await expect(card("Excel fixture")).toBeVisible();

  await checkExportSelectionUi(page, origin, exchange, screenshot);
}

async function checkExportSelectionUi(page, origin, exchange, screenshot) {
  // Only the browser selection uses a connected fixture; no provider sign-in is simulated on the server.
  const first = { id: "00000000-0000-4000-8000-000000000001", label: "First fixture", note: "Account note fixture",
    revision: "00000000-0000-4000-8000-000000000010", enabled: true, in_pool: false, pool_eligible: true, models_ready: false,
    health: "healthy", expires_at_ms: null, subscription_until_ms: null, proxy_endpoint: null,
    quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
    method: "siwc", state: "connected", plan: "plus", exportable: true };
  const second = { ...first, id: "00000000-0000-4000-8000-000000000002", label: "Second fixture", note: "" };
  const awaiting = { ...first, id: "00000000-0000-4000-8000-000000000003", label: "Awaiting sign-in",
    method: "excel_bps", plan: "pro", state: "sign_in_required", pool_eligible: false, exportable: false };
  await page.route(origin + api, request => request.fulfill({
    json: { meta: { api_version: "1", request_id: first.id }, data: { items: [first, second, awaiting], trashed: [], sign_in_methods: ["siwc"] } },
  }));
  let submitted;
  await page.route(`${origin}${api}/export`, async request => {
    submitted = request.request().postDataJSON().ids;
    await request.fulfill({
      path: fixturePath(exchange, "accounts.json.age"),
      contentType: "application/octet-stream",
    });
  });
  await page.reload();
  const toolbar = page.getByRole("region", { name: "Manage connections" });
  await expect(toolbar.locator("dd")).toHaveText(["3", "0", "1", "0"]);
  const connected = page.getByRole("article", { name: first.label });
  await expect(connected.getByText(first.note, { exact: true })).toBeVisible();
  const more = connected.locator("header").getByRole("button", { name: `Actions: ${first.label}` });
  const menu = page.getByRole("menu", { name: `Actions: ${first.label}` });
  await more.press("ArrowDown");
  await expect(menu.getByRole("menuitem")).toHaveText(["Notes", "Proxy: Direct", "Export", "Disable", "Move to trash"]);
  await expect(menu.getByRole("menuitem", { name: "Notes" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Proxy: Direct" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Export" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(more).toBeFocused();
  await expect(connected.locator("header").getByRole("checkbox", { name: `Select: ${first.label}` })).toBeEnabled();
  await expect(connected.locator("footer").getByRole("button").nth(0)).toHaveAccessibleName("Add to pool");
  await expect(connected.locator("footer").getByRole("button").nth(1)).toHaveAccessibleName("Refresh");
  const unsupported = page.getByRole("article", { name: awaiting.label });
  await expect(unsupported).toHaveAttribute("data-status", "error");
  await expect(unsupported.getByText("Sign-in required", { exact: true })).toBeVisible();
  await expect(unsupported.getByRole("button", { name: "Sign-in required", exact: true })).toHaveCount(0);
  await unsupported.getByRole("button", { name: `Actions: ${awaiting.label}` }).click();
  const limitedMenu = page.getByRole("menu", { name: `Actions: ${awaiting.label}` });
  await expect(limitedMenu.getByRole("menuitem")).toHaveText(["Notes", "Proxy: Direct", "Disable", "Move to trash"]);
  await page.keyboard.press("Escape");
  const waitingSelection = unsupported.getByRole("checkbox", { name: `Select: ${awaiting.label}` });
  await expect(waitingSelection).toBeEnabled();
  const select = async (facet, value) => {
    await toolbar.getByRole("combobox", { name: facet, exact: true }).click();
    await page.getByRole("option", { name: value, exact: true }).click();
  };
  await select("Sign-in", "Excel");
  await expect(page.locator(".local-account-card")).toHaveCount(1);
  await expect(page.getByRole("article", { name: awaiting.label })).toBeVisible();
  await select("Sign-in", "All");
  await select("Subscription", "Plus");
  await expect(page.locator(".local-account-card")).toHaveCount(2);
  await select("Subscription", "All");
  await select("Pool", "With errors");
  await expect(page.getByRole("article", { name: awaiting.label })).toBeVisible();
  await expect(page.locator(".local-account-card")).toHaveCount(1);
  await select("Pool", "All");
  await toolbar.getByRole("button", { name: "Group by subscription" }).click();
  await expect(page.locator(".owner-connection-plan-heading")).toHaveText(["Plus 2", "Pro 200 1"]);
  await page.getByRole("checkbox", { name: "Select all visible connections" }).check();
  await expect(waitingSelection).toBeChecked();
  await expect(toolbar.getByText("Selected: 3", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Export", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Export accounts" });
  const firstBox = dialog.getByRole("checkbox", { name: "Select: First fixture" });
  const secondBox = dialog.getByRole("checkbox", { name: "Select: Second fixture" });
  await expect(firstBox).toBeChecked();
  await expect(secondBox).toBeChecked();
  await expect(dialog.getByText("Awaiting sign-in")).toHaveCount(0);
  const save = dialog.getByRole("button", { name: "Download .age", exact: true });
  await expect(save).toBeDisabled();
  const bounds = await dialog.boundingBox();
  expect(bounds.x).toBeGreaterThanOrEqual(0);
  expect(bounds.x + bounds.width).toBeLessThanOrEqual(320);
  await screenshot("account-export-320");
  if (process.env.RELAY_TEST_LOCAL_ACCOUNTS_CAPTURE) {
    await page.setViewportSize({ width: 1280, height: 720 });
    await screenshot("account-export-desktop");
    await page.setViewportSize({ width: 320, height: 740 });
  }
  await dialog.getByLabel("File password").fill("fixture-file-password");
  await firstBox.uncheck();
  await secondBox.uncheck();
  await expect(save).toBeDisabled();
  expect(submitted).toBeUndefined();
  await secondBox.check();
  const download = page.waitForEvent("download");
  await save.click();
  const file = await download;
  expect(file.suggestedFilename()).toBe("zenith.json.age");
  expect(await file.failure()).toBeNull();
  expect(submitted).toEqual([second.id]);
  await expect(dialog).toHaveCount(0);
}
