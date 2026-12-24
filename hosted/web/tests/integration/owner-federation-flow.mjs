import { expect } from "@playwright/test";
import { join } from "node:path";
import { signInOwner } from "./owner-session.mjs";
import { fresh, incorrect } from "./owner-totp-flow.mjs";

const methods = {
  Google: ["google", "https://accounts.google.com/o/oauth2/v2/auth"],
  Telegram: ["telegram", "https://oauth.telegram.org/auth"],
};

export async function checkOwnerFederation({ browser, origin, page }) {
  const api = origin + "/api/hosted/v1/";
  const login = origin + "/admin/login";
  const overview = origin + "/admin/overview";
  const finish = api + "auth/admin/identity/finish";
  const verify = api + "auth/admin/second-factor/verify";
  const request = page.context().request;
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  const callbackFor = name => api + `auth/admin/${methods[name][0]}/callback`;
  const signedIn = async ctx => (await ctx.request.get(api + "admin/overview")).status() === 200;
  const selector = (p, name) => p.getByRole("button", { name: `Continue with ${name}` });
  const codeField = p => p.getByLabel("Authenticator code", { exact: true });
  const verifyCode = (ctx, code) => ctx.request.post(verify, { headers: { Origin: origin }, data: { code } });
  const listMethods = async () => (await (await request.get(api + "auth/admin/methods")).json()).data.methods;

  async function fixtureRedirect(p, name, button, scenario = "ok") {
    const [, authorize] = methods[name];
    // This is a real top-level cross-site navigation in the disposable browser.
    // The route is fulfilled locally; these hosts never receive any traffic.
    await p.route(authorize + "?*", async route => {
      const params = new URL(route.request().url()).searchParams;
      expect(params.get("scope")).toBe(name === "Google" ? "openid email" : "openid");
      expect(params.get("response_type")).toBe("code");
      expect(params.get("code_challenge_method")).toBe("S256");
      expect(params.get("redirect_uri")).toBe(callbackFor(name));
      expect(params.has("nonce")).toBe(name === "Google");
      const callback = new URL(scenario === "provider" ? callbackFor("Telegram") : callbackFor(name));
      callback.searchParams.set("state", scenario === "state" ? "0".repeat(64) : params.get("state"));
      if (scenario === "cancel") callback.searchParams.set("error", "access_denied");
      else callback.searchParams.set("code", `${scenario}.${params.get("code_challenge")}.${params.get("nonce") ?? "none"}`);
      await route.fulfill({ contentType: "text/html", body: `<a href="${callback.href.replaceAll("&", "&amp;")}">Return to Relay</a>` });
    }, { times: 1 });
    if (typeof button === "function") await button();
    else await button.click();
    const back = p.getByRole("link", { name: "Return to Relay" });
    await expect(back).toBeVisible();
    const cookies = await p.context().cookies(origin);
    const attempt = cookies.find(c => c.name === "__Host-relay_owner_oidc");
    expect(Boolean(attempt?.secure && attempt.httpOnly && attempt.sameSite === "Lax")).toBe(true);
    const href = await back.getAttribute("href");
    await back.click();
    return href;
  }

  async function security() {
    await page.goto(origin + "/admin/profile");
    const panel = page.getByRole("region", { name: "Account & security", exact: true });
    await panel.locator(".profile-setting-row").filter({ hasText: "Passkeys" })
      .getByRole("button", { name: "Manage", exact: true }).click();
  }

  await page.goto(login);
  expect(await listMethods()).toEqual([]);
  await expect(selector(page, "Google")).toHaveCount(0);
  expect((await request.post(api + "auth/admin/google/begin", { headers: { Origin: origin } })).status()).toBe(401);
  expect((await request.post(api + "auth/admin/google/begin", { headers: { Origin: "https://other.example" } })).status()).toBe(403);

  for (const name of Object.keys(methods)) {
    await signInOwner(page, origin);
    const change = { provider: methods[name][0], action: "link" };
    const missingCsrf = await request.post(api + "admin/identity-links/options", {
      headers: { Origin: origin }, data: change,
    });
    expect(missingCsrf.status()).toBe(403);
    await fixtureRedirect(page, name, async () => {
      const read = await request.get(api + "admin/overview");
      const headers = { Origin: origin, "X-Relay-CSRF": (await read.json()).data.csrf_token };
      const proof = await request.post(api + "admin/identity-links/options", { headers, data: change });
      expect(proof.status()).toBe(200);
      const { confirmation_id, method } = (await proof.json()).data;
      expect(method).toBe("recent_verification");
      const linked = await request.post(api + `admin/identity-links/${confirmation_id}/verify`, { headers, data: {} });
      expect(linked.status()).toBe(200);
      await page.goto((await linked.json()).data.authorization_url);
    });
    await expect(page).toHaveURL(login + "?security=changed");
    expect(await signedIn(page.context())).toBe(false);
    expect(await listMethods()).toEqual([]);
    await expect(selector(page, name)).toHaveCount(0);
    const disabled = await request.post(api + `auth/admin/${methods[name][0]}/begin`, { headers: { Origin: origin } });
    expect(disabled.status()).toBe(401);
  }

  // Linking is allowed, but a linked provider cannot start sign-in until 2FA is on.
  await signInOwner(page, origin);
  await security();
  const passkeysDialog = page.getByRole("dialog", { name: "Passkeys", exact: true });
  const settings = passkeysDialog.getByRole("region", { name: "Linked sign-in methods" });
  await expect(settings.getByText("Enable 2FA to sign in", { exact: true })).toHaveCount(2);
  if (shots) await settings.screenshot({ path: join(shots, "owner-linked-method-settings.png") });
  await passkeysDialog.getByRole("button", { name: "Close", exact: true }).click();
  await page.locator("#security .profile-security-factor").getByRole("button", { name: "Set up", exact: true }).click();
  const totp = page.locator("dialog.owner-factor-dialog");
  await totp.getByRole("button", { name: "Manual key" }).click();
  const secretText = totp.locator("code");
  await expect(secretText).toBeVisible();
  const secret = await secretText.textContent();
  const initial = await fresh(secret);
  await totp.getByRole("button", { name: "Continue", exact: true }).click();
  await codeField(totp).fill(initial.code);
  await totp.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page).toHaveURL(login + "?security=changed");
  expect(await listMethods()).toEqual(["google", "telegram"]);

  await page.setViewportSize({ width: 320, height: 740 });
  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await expect(selector(page, "Telegram")).toBeInViewport();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  if (shots) await page.locator(".owner-login-panel").screenshot({ path: join(shots, "owner-linked-method-login.png") });
  const foreign = await browser.newContext();
  try {
    const other = await foreign.newPage();
    await other.goto(login);
    for (const scenario of ["cancel", "state", "issuer", "audience", "nonce", "subject"]) {
      const href = await fixtureRedirect(other, "Google", selector(other, "Google"), scenario);
      await expect(other.getByRole("alert")).toHaveText("Could not sign in. Try again or use a passkey.");
      expect(await signedIn(foreign)).toBe(false);
      const replay = await foreign.request.get(href, { maxRedirects: 0 });
      expect(replay.headers().location).toBe("/admin/login?identity=failed");
      await other.reload();
    }

    const wrongRealm = await browser.newContext();
    try {
      const p = await wrongRealm.newPage();
      await p.goto(login);
      await fixtureRedirect(p, "Google", selector(p, "Google"), "provider");
      await expect(p.getByRole("alert")).toHaveText("Could not sign in. Try again or use a passkey.");
      expect(await signedIn(wrongRealm)).toBe(false);
    } finally { await wrongRealm.close(); }

    const target = "/admin/usage?hours=24&tab=errors";
    await page.goto(origin + target);
    const href = await fixtureRedirect(page, "Google", selector(page, "Google"));
    await expect(codeField(page)).toBeFocused();
    expect(await signedIn(page.context())).toBe(false);
    expect((await verifyCode(page.context(), incorrect(secret))).status()).toBe(400);
    expect(await signedIn(page.context())).toBe(false);
    const second = await fresh(secret, initial.step);
    await codeField(page).fill(second.code);
    await page.getByRole("button", { name: "Verify and sign in" }).click();
    await expect(page).toHaveURL(origin + target);
    expect((await request.get(api + "admin/usage/requests")).status()).toBe(200);
    expect((await request.get(api + "admin/pools/model-rules")).status()).toBe(200);
    expect((await request.get(api + "account")).status()).toBe(401);
    const replay = await request.get(href, { maxRedirects: 0 });
    expect(replay.headers().location).toBe("/admin/login?identity=failed");
    expect((await request.post(finish, { headers: { Origin: origin } })).status()).toBe(401);
    expect((await foreign.request.get(href, { maxRedirects: 0 })).headers().location).toBe("/admin/login?identity=failed");
    const csrf = (await (await request.get(api + "admin/overview")).json()).data.csrf_token;
    expect((await request.post(api + "admin/identity-links/00000000-0000-4000-8000-000000000001/verify", {
      headers: { Origin: origin, "X-Relay-CSRF": csrf }, data: {},
    })).status()).toBe(409);
    await page.goto(overview);
    const passkeys = (await (await request.get(api + "admin/passkeys")).json()).data.passkeys;
    expect(passkeys.every(key => key.current === false)).toBe(true);

    const [builder] = await Promise.all([
      page.waitForResponse(api + "admin/payment-methods"),
      page.goto(origin + "/admin/payment-methods"),
    ]);
    expect(builder.status(), "Read the checkout draft after linked sign-in").toBe(200);
    expect((await builder.json()).data?.editable).toBe(true);
    await page.getByRole("button", { name: "Check draft" }).click();
    await expect(page.getByText("Check complete.", { exact: false })).toBeVisible();

    const telegram = await browser.newContext();
    try {
      const p = await telegram.newPage();
      await p.goto(login);
      await fixtureRedirect(p, "Telegram", selector(p, "Telegram"));
      const telegramCode = codeField(p);
      await expect(telegramCode).toBeFocused();
      expect(await signedIn(telegram)).toBe(false);
      expect((await verifyCode(telegram, second.code)).status()).toBe(400);
      const third = await fresh(secret, second.step);
      await telegramCode.fill(third.code);
      await p.getByRole("button", { name: "Verify and sign in" }).click();
      await expect(p).toHaveURL(overview);
      expect(await signedIn(telegram)).toBe(true);

      // Start another browser's 2FA, then revoke both a live session and that attempt.
      await foreign.clearCookies({ name: "__Host-relay_owner_oidc" });
      await fixtureRedirect(other, "Telegram", selector(other, "Telegram"));
      await expect(codeField(other)).toBeFocused();
      expect(await signedIn(foreign)).toBe(false);
      await security();
      await settings.getByRole("button", { name: "Unlink Telegram", exact: true }).click();
      await settings.locator("form").getByRole("button", { name: "Unlink Telegram", exact: true }).click();
      await expect(page).toHaveURL(login + "?security=changed");
      await expect(selector(page, "Google")).toBeVisible();
      await expect(selector(page, "Telegram")).toHaveCount(0);
      expect(await signedIn(page.context())).toBe(false);
      expect(await signedIn(telegram)).toBe(false);
      expect((await verifyCode(foreign, third.code)).status()).toBe(409);
      expect(await signedIn(foreign)).toBe(false);
    } finally { await telegram.close(); }
  } finally { await foreign.close(); }
}
