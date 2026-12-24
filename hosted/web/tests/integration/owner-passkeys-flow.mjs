import { expect } from "@playwright/test";
import { join } from "node:path";
import { setWorkspaceLanguage } from "./customer-shell.mjs";
import { openOwnerSection } from "./owner-navigation-flow.mjs";
import { signInOwner, signOutFromProfile, virtualOwnerKey } from "./owner-session.mjs";

export async function checkOwnerPasskeys(browser, origin, backup, originalKey) {
  const overview = origin + "/admin/overview";
  const profile = origin + "/admin/profile";
  const read = origin + "/api/hosted/v1/admin/overview";
  const list = origin + "/api/hosted/v1/admin/passkeys";
  const start = list + "/ceremonies";
  const finish = value => `${start}/${value.ceremony_id}`;
  const openPasskeys = async page => {
    await page.locator("#security .profile-setting-row").filter({ hasText: "Passkeys" })
      .getByRole("button", { name: "Manage", exact: true }).click();
    await expect(page.getByRole("dialog", { name: "Passkeys", exact: true })).toBeVisible();
  };
  const snapshot = async (page, url) => {
    const response = await page.request.get(url);
    expect(response.status()).toBe(200);
    return (await response.json()).data;
  };
  const session = async page => ({
    Origin: origin, "X-Relay-CSRF": (await snapshot(page, read)).csrf_token,
  });
  const post = (page, headers, url, data) => page.request.post(url, { headers, data });
  expect((await backup.request.get(list)).status()).toBe(401);
  expect((await post(backup, { Origin: origin }, start, { action: "add" })).status()).toBe(401);
  await backup.setViewportSize({ width: 320, height: 740 });
  await backup.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await backup.goto(profile);
  await expect(backup).toHaveURL(origin + "/admin/login?return=%2Fadmin%2Fprofile");
  await signInOwner(backup, origin, 200, "/admin/profile");
  await expect(backup.locator("#security")).toBeVisible();
  await backup.goto(overview);
  await openOwnerSection(backup, "Profile");
  await expect(backup).toHaveURL(profile);
  await expect(backup.locator("#security")).toBeVisible();
  const initial = (await snapshot(backup, list)).passkeys;
  expect(initial).toHaveLength(1);
  expect(Object.keys(initial[0]).sort()).toEqual(["created_ms", "current", "id", "label"]);
  const headers = await session(backup);
  const add = { action: "add", label: "Spare device" };
  const revoke = passkey_id => ({ action: "revoke", passkey_id });
  expect((await post(backup, { Origin: origin }, start, add)).status()).toBe(403);
  expect((await post(backup, { ...headers, Origin: "https://foreign.example" }, start, add)).status()).toBe(403);
  const last = await post(backup, headers, start, revoke(initial[0].id));
  expect(last.status()).toBe(409);
  expect((await last.json()).error.code).toBe("last_passkey");

  const started = await post(backup, headers, start, add);
  expect(started.status()).toBe(200);
  const spent = (await started.json()).data;
  expect(spent.step).toBe("create");
  expect((await post(backup, headers, finish(spent), {})).status()).toBe(400);
  expect((await post(backup, headers, finish(spent), {})).status()).toBe(409);
  expect((await snapshot(backup, list)).passkeys).toEqual(initial);

  await openPasskeys(backup);
  const panel = backup.locator("dialog:has(.owner-passkeys)");
  await expect(panel.getByRole("heading", { name: "Passkeys", exact: true })).toHaveCount(1);
  const addButton = panel.getByRole("button", { name: "Add passkey" });
  await addButton.click();
  await expect(panel.getByLabel("Name (optional)")).toBeFocused();
  await backup.keyboard.press("Escape");
  await expect(addButton).toBeFocused();
  await addButton.click();
  await panel.getByLabel("Name (optional)").fill(add.label);
  const creation = backup.waitForResponse(r => r.url() === start && r.status() === 200);
  await panel.locator("form").getByRole("button", { name: "Continue", exact: true }).click();
  const authorization = (await (await creation).json()).data;
  expect(authorization.step).toBe("create");
  const createOptions = authorization.options.publicKey;
  expect(createOptions.authenticatorSelection.residentKey).toBe("required");
  expect(createOptions.excludeCredentials).toHaveLength(1);
  const first = (await originalKey.cdp.send("WebAuthn.getCredentials", { authenticatorId: originalKey.authenticatorId })).credentials;
  expect(first.length).toBe(1);
  await originalKey.cdp.send("WebAuthn.removeVirtualAuthenticator", { authenticatorId: originalKey.authenticatorId });
  await virtualOwnerKey(backup, originalKey.cdp);
  await panel.getByRole("button", { name: "Create backup passkey" }).click();
  await expect(panel.getByRole("button", { name: "Verify new passkey" })).toBeFocused();
  expect((await snapshot(backup, list)).passkeys).toEqual(initial);
  await panel.getByRole("button", { name: "Verify new passkey" }).click();
  await expect(panel.getByRole("status")).toHaveText("Backup passkey added.");
  await expect(panel.getByText(add.label, { exact: true })).toBeVisible();
  const enrolled = (await snapshot(backup, list)).passkeys;
  expect(enrolled.map(key => key.current)).toEqual([true, false]);
  expect(await backup.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  await panel.getByRole("button", { name: "Close", exact: true }).click();
  await setWorkspaceLanguage(backup, "ru");
  await backup.locator("#security .profile-setting-row").filter({ hasText: "Ключи входа" })
    .getByRole("button", { name: "Управлять", exact: true }).click();
  expect(await backup.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const revokeButtons = panel.getByRole("button", { name: /^Отозвать ключ «/ });
  await expect(revokeButtons).toHaveCount(2);
  const actionEdges = await revokeButtons.evaluateAll(buttons => buttons.map(button => button.getBoundingClientRect().right));
  expect(actionEdges[0]).toBe(actionEdges[1]);
  if (shots) await panel.screenshot({ path: join(shots, "owner-passkeys-phone.png") });
  await panel.getByRole("button", { name: "Закрыть", exact: true }).click();
  await setWorkspaceLanguage(backup, "en");

  // New sessions must genuinely sign in with both stored credentials.
  await signOutFromProfile(backup, origin);
  expect((await backup.request.get(read)).status()).toBe(401);
  await signInOwner(backup, origin);
  await expect(backup).toHaveURL(overview);
  const original = await browser.newPage({ viewport: { width: 1080, height: 740 } });
  const { cdp, authenticatorId } = await virtualOwnerKey(original);
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: first[0] });
  await original.goto(overview);
  await signInOwner(original, origin);
  await original.goto(profile);
  await openPasskeys(original);
  const a = await session(original), b = await session(backup);
  expect((await snapshot(backup, list)).passkeys.map(key => key.current)).toEqual([false, true]);
  await expect(original.getByRole("button", { name: "Revoke Spare device" })).toBeVisible();
  if (shots) await original.locator(".owner-passkeys").screenshot({ path: join(shots, "owner-passkeys-desktop.png") });

  // A different session cannot advance a ceremony, and cannot remove its own key.
  const pending = (await (await post(original, a, start, add)).json()).data;
  expect(pending.step).toBe("create");
  expect((await post(backup, b, finish(pending), {})).status()).toBe(409);
  const current = await post(backup, b, start, revoke(enrolled[1].id));
  expect(current.status()).toBe(409);
  expect((await current.json()).error.code).toBe("different_passkey_required");

  await backup.goto(profile);
  await openPasskeys(backup);
  await panel.getByRole("button", { name: "Revoke Spare device" }).click();
  await panel.locator("form").getByRole("button", { name: "Revoke passkey", exact: true }).click();
  const reauth = backup.getByRole("dialog", { name: "Sign in again" });
  await expect(reauth).toBeVisible();
  const reauthLink = reauth.getByRole("link", { name: "Sign in again" });
  await expect(reauthLink).toHaveAttribute("href", "/admin/login?reauth=passkey&return=%2Fadmin%2Fprofile");
  const previous = await browser.newContext();
  try {
    await previous.addCookies(await backup.context().cookies(origin));
    await reauthLink.click();
    await expect(backup).toHaveURL(origin + "/admin/login?reauth=passkey&return=%2Fadmin%2Fprofile");
    await signInOwner(backup, origin, 200, "/admin/profile");
    await openPasskeys(backup);
    expect((await previous.request.get(read)).status()).toBe(401);
    expect((await snapshot(backup, list)).passkeys).toHaveLength(2);
  } finally { await previous.close(); }

  await panel.getByRole("button", { name: "Revoke Owner passkey" }).click();
  const confirmRevoke = panel.locator("form").getByRole("button", { name: "Revoke passkey", exact: true });
  await expect(confirmRevoke).toBeFocused();
  let firstRemoval;
  await backup.route(start, async route => {
    const [one, two] = await Promise.all([
      post(original, a, start, revoke(enrolled[1].id)),
      route.fetch(),
    ]);
    firstRemoval = one.status();
    await route.fulfill({ response: two });
  }, { times: 1 });
  const removeOriginal = backup.waitForResponse(r => r.url() === start && r.request().method() === "POST");
  await confirmRevoke.click();
  const secondRemoval = (await removeOriginal).status();
  expect([firstRemoval, secondRemoval].sort()).toEqual([200, 401]);
  const [surviving, revoked] = firstRemoval === 200 ? [original, backup] : [backup, original];
  expect((await revoked.request.get(read)).status()).toBe(401);
  const remaining = (await snapshot(surviving, list)).passkeys;
  expect(remaining).toHaveLength(1);
  expect(remaining[0].id).toBe(firstRemoval === 200 ? enrolled[0].id : enrolled[1].id);
  // Check the server redirect without competing with the UI's 401 redirect.
  const gate = await revoked.request.get(overview, { maxRedirects: 0 });
  expect(gate.status()).toBe(303);
  expect(gate.headers().location).toBe("/admin/login");
  if (revoked === original) await revoked.goto(origin + "/admin/login");
  await expect(revoked).toHaveURL(origin + "/admin/login");
  await signInOwner(revoked, origin, 401);
}
