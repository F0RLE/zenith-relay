import { expect } from "@playwright/test";
import { join } from "node:path";
import { signInOwner } from "./owner-session.mjs";
import { fresh } from "./owner-totp-flow.mjs";

const methods = {
  Google: ["google", "https://accounts.google.com/o/oauth2/v2/auth"],
  Telegram: ["telegram", "https://oauth.telegram.org/auth"],
};

export async function checkOwnerFederation({ browser, origin, page }) {
  const api = origin + "/api/hosted/v1/";
  const login = origin + "/admin/login";
  const overview = origin + "/admin/overview";
  const finish = api + "auth/admin/identity/finish";
  const request = page.context().request;
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  const callbackFor = name => api + `auth/admin/${methods[name][0]}/callback`;
  const signedIn = async ctx => (await ctx.request.get(api + "admin/overview")).status() === 200;
  const selector = (p, name) => p.getByRole("button", { name: `Continue with ${name}` });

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
    await button.click();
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
    return page.getByRole("region", { name: "Owner security", exact: true });
  }

  await page.goto(login);
  expect((await (await request.get(api + "auth/admin/methods")).json()).data.methods).toEqual([]);
  await expect(selector(page, "Google")).toHaveCount(0);
  expect((await request.post(api + "auth/admin/google/begin", { headers: { Origin: origin } })).status()).toBe(401);
  expect((await request.post(api + "auth/admin/google/begin", { headers: { Origin: "https://other.example" } })).status()).toBe(403);

  for (const name of Object.keys(methods)) {
    await signInOwner(page, origin);
    const settings = (await security()).getByRole("region", { name: "Linked sign-in methods" });
    await expect(settings.getByRole("button", { name: `Link ${name}` })).toBeVisible();
    const missingCsrf = await request.post(api + "admin/identity-links/options", {
      headers: { Origin: origin }, data: { provider: methods[name][0], action: "link" },
    });
    expect(missingCsrf.status()).toBe(403);
    if (shots && name === "Telegram") await settings.screenshot({ path: join(shots, "owner-linked-method-settings.png") });
    await fixtureRedirect(page, name, settings.getByRole("button", { name: `Link ${name}` }));
    await expect(page).toHaveURL(login + "?security=changed");
    expect(await signedIn(page.context())).toBe(false);
    await expect(selector(page, name)).toBeVisible();
  }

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
    await page.getByRole("button", { name: "Publish", exact: true }).click();
    await page.getByRole("button", { name: "Confirm publication" }).click();
    const reauth = page.getByRole("dialog", { name: "Sign in again" });
    await expect(reauth).toBeVisible();
    await reauth.getByRole("button", { name: "Cancel" }).click();
    await expect(reauth).toHaveCount(0);

    const totp = (await security()).getByRole("region", { name: "Authenticator app" });
    await totp.getByRole("button", { name: "Set up 2FA" }).click();
    await reauth.getByRole("link", { name: "Sign in again" }).click();
    await signInOwner(page, origin, 200, "/admin/profile");
    await totp.getByRole("button", { name: "Set up 2FA" }).click();
    const secretText = totp.locator("code");
    await expect(secretText).toBeVisible();
    const secret = await secretText.textContent();
    const initial = await fresh(secret);
    await totp.getByLabel("Authenticator code", { exact: true }).fill(initial.code);
    await totp.getByRole("button", { name: "Enable 2FA" }).click();
    await expect(page).toHaveURL(login + "?security=changed");
    await fixtureRedirect(page, "Google", selector(page, "Google"));
    const field = page.getByLabel("Authenticator code", { exact: true });
    await expect(field).toBeFocused();
    expect(await signedIn(page.context())).toBe(false);
    const second = await fresh(secret, initial.step);
    await field.fill(second.code);
    await page.getByRole("button", { name: "Verify and sign in" }).click();
    await expect(page).toHaveURL(overview);

    const telegram = await browser.newContext();
    try {
      const p = await telegram.newPage();
      await p.goto(login);
      await fixtureRedirect(p, "Telegram", selector(p, "Telegram"));
      const telegramCode = p.getByLabel("Authenticator code", { exact: true });
      await expect(telegramCode).toBeFocused();
      expect(await signedIn(telegram)).toBe(false);
      const third = await fresh(secret, second.step);
      await telegramCode.fill(third.code);
      await p.getByRole("button", { name: "Verify and sign in" }).click();
      await expect(p).toHaveURL(overview);
      expect(await signedIn(telegram)).toBe(true);

      // Start another browser's 2FA, then revoke both a live session and that attempt.
      await foreign.clearCookies({ name: "__Host-relay_owner_oidc" });
      await fixtureRedirect(other, "Telegram", selector(other, "Telegram"));
    await expect(other.getByLabel("Authenticator code", { exact: true })).toBeFocused();
    expect(await signedIn(foreign)).toBe(false);
    const settings = (await security()).getByRole("region", { name: "Linked sign-in methods" });
    await settings.getByRole("button", { name: "Unlink Telegram", exact: true }).click();
    await settings.locator("form").getByRole("button", { name: "Unlink Telegram", exact: true }).click();
    await expect(page).toHaveURL(login + "?security=changed");
    await expect(selector(page, "Google")).toBeVisible();
    await expect(selector(page, "Telegram")).toHaveCount(0);
    expect(await signedIn(page.context())).toBe(false);
    expect(await signedIn(telegram)).toBe(false);
    const reply = await foreign.request.post(api + "auth/admin/second-factor/verify", {
      headers: { Origin: origin }, data: { code: third.code },
    });
    expect(reply.status()).toBe(409);
    expect(await signedIn(foreign)).toBe(false);
    } finally { await telegram.close(); }
  } finally { await foreign.close(); }
}
