import { expect } from "@playwright/test";
import { join } from "node:path";
import { checkOwnerNavigation } from "./owner-navigation-flow.mjs";
import { expectEmptyUsageCharts } from "./usage-chart.mjs";

export async function virtualOwnerKey(page, existingSession) {
  const cdp = existingSession ?? await page.context().newCDPSession(page);
  if (!existingSession) await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true,
    isUserVerified: true, automaticPresenceSimulation: true,
  } });
  return { cdp, authenticatorId };
}

export async function signInOwner(page, origin, status = 200, destination = "/admin/overview") {
  const reply = page.waitForResponse(r => r.url() === origin + "/api/hosted/v1/auth/admin/sign-in/verify");
  await page.getByRole("button", { name: "Sign in with a passkey" }).click();
  expect((await reply).status()).toBe(status);
  if (status === 200) await expect(page).toHaveURL(origin + destination);
}

export function ownerAssertion(page, options) {
  return page.evaluate(async publicKey => {
    const key = await navigator.credentials.get({ publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey) });
    return key.toJSON();
  }, options.publicKey);
}

export async function recentOwnerConfirmation(response) {
  expect(response.status()).toBe(200);
  expect(response.headers()["cache-control"]).toBe("no-store");
  const { data } = await response.json();
  expect(data).toEqual({ confirmation_id: expect.stringMatching(/^[a-f0-9-]{36}$/), method: "recent_verification" });
  return data;
}

export async function signOutFromProfile(page, origin) {
  if (new URL(page.url()).pathname !== "/admin/profile") await page.goto(origin + "/admin/profile");
  const action = page.locator("#security").getByRole("button", { name: "Sign out", exact: true });
  await expect(action).toBeVisible();
  await action.click();
  await page.getByRole("dialog").getByRole("button", { name: "Sign out", exact: true }).click();
  await expect(page).toHaveURL(origin + "/admin/login");
}

export async function setCustomerApiAccess(request, origin, from, enabled) {
  const api = `${origin}/api/hosted/v1/admin/`;
  const access = async () => {
    const response = await request.get(api + "api-access");
    expect(response.status()).toBe(200);
    return (await response.json()).data.enabled;
  };
  expect(await access()).toBe(from);
  const { data } = await (await request.get(api + "overview")).json();
  const changed = await request.patch(api + "api-access", {
    headers: { Origin: origin, "X-Relay-CSRF": data.csrf_token }, data: { enabled },
  });
  expect(changed.status()).toBe(200);
  expect((await changed.json()).data.enabled).toBe(enabled);
  expect(await access()).toBe(enabled);
}

export async function openDesktopAccess(page) {
  const connections = new URL("/admin/connections?tab=api#desktop-access", page.url());
  if (page.url() !== connections.href) await page.goto(connections.href);
  const panel = page.getByRole("region", { name: "Desktop", exact: true });
  await expect(panel).toBeVisible();
  return panel;
}

export async function renewOwnerSession(page, origin) {
  await signOutFromProfile(page, origin);
  await signInOwner(page, origin);
  await expect(page).toHaveURL(origin + "/admin/overview");
}

export async function forkOwnerSession(page, origin) {
  const context = await page.context().browser().newContext();
  try {
    await context.addCookies(await page.context().cookies(origin));
    await page.context().clearCookies({ name: "__Host-relay_admin" });
    await page.goto(origin + "/admin/login");
    await signInOwner(page, origin);
    return context;
  } catch (error) {
    await context.close();
    throw error;
  }
}

export async function checkOwnerSession(origin, owner, foreign) {
  const api = origin + "/api/hosted/v1/";
  const verify = api + "auth/admin/sign-in/verify";
  const options = api + "auth/admin/sign-in/options";
  const read = api + "admin/overview";
  const logout = api + "auth/admin/logout";
  const profile = "/admin/profile";
  const loginFor = target => "/admin/login?" + new URLSearchParams({ return: target });
  const opts = { headers: { Origin: origin } };
  const ctx = owner.context(), request = ctx.request;
  const login = (page, status) => signInOwner(page, origin, status);
  await foreign.goto(origin + "/admin/overview");
  await login(foreign, 401);
  await expect(foreign.getByRole("alert")).toHaveText("Sign-in wasn’t confirmed. Try again.");
  await expect(foreign.getByRole("button", { name: "Sign in with a passkey" })).toBeEnabled();
  expect((await foreign.context().request.get(read)).status()).toBe(401);

  await owner.setViewportSize({ width: 320, height: 740 });
  await owner.goto(origin + "/admin");
  await expect(owner).toHaveURL(origin + "/admin/login");
  const passkeyButton = owner.getByRole("button", { name: "Sign in with a passkey" });
  await expect(passkeyButton).toBeInViewport({ ratio: 1 });
  expect(await passkeyButton.evaluate(button => button.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
  expect(await owner.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  if (shots) await owner.screenshot({ path: join(shots, "owner-login.png") });
  const start = await request.post(options, opts);
  expect(start.status()).toBe(200);
  const attempt = (await ctx.cookies()).find(c => c.name === "__Host-relay_admin_attempt");
  expect(!!attempt && attempt.httpOnly && attempt.secure && attempt.sameSite === "Strict").toBe(true);
  // A failed verification consumes this attempt, not just a valid assertion.
  expect((await request.post(verify, { ...opts, data: {} })).status()).toBe(401);
  expect((await request.post(verify, { ...opts, data: {} })).status()).toBe(401);
  // A signed assertion must not work in a different browser, with a wrong signature,
  // or after that first verification consumed the one-use state.
  let replay, attemptCookie;
  await owner.route(verify, async route => {
    replay = route.request().postDataJSON();
    attemptCookie = (await ctx.cookies()).find(c => c.name === "__Host-relay_admin_attempt");
    const other = await foreign.context().request.post(verify, { ...opts, data: replay });
    expect(other.status()).toBe(401);
    const foreignOrigin = await request.post(verify, { headers: { Origin: "https://foreign.example" }, data: replay });
    expect(foreignOrigin.status()).toBe(403);
    await route.continue({ postData: JSON.stringify({ ...replay, response: { ...replay.response, signature: "AA" } }) });
  }, { times: 1 });
  await login(owner, 401);
  expect((await request.post(verify, { ...opts, data: replay })).status()).toBe(401);
  expect((await request.get(read)).status()).toBe(401);

  await owner.goto(origin + profile);
  await expect(owner).toHaveURL(origin + loginFor(profile));
  await expect(owner.locator("#security")).toHaveCount(0);
  const proof = owner.waitForRequest(r => r.url() === verify);
  const cookieAtStart = owner.waitForResponse(r => r.url() === options).then(async () => {
    return (await ctx.cookies()).find(c => c.name === "__Host-relay_admin_attempt");
  });
  await signInOwner(owner, origin, 200, profile);
  await expect(owner.locator("#security").getByText("Passkeys", { exact: true })).toBeVisible();
  await owner.goto(origin + "/admin");
  await expect(owner).toHaveURL(origin + "/admin/overview");
  await expect(owner.locator(".owner-overview-notice")).toHaveCount(0);
  await expectEmptyUsageCharts(owner, true);
  await expect(owner.getByText("No requests found", { exact: true })).toHaveCount(0);
  await expect(owner.locator(".relay-sidebar a[href='/admin/overview']")).toHaveAttribute("aria-current", "page");
  expect(await owner.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await owner.setViewportSize({ width: 1080, height: 720 });
  if (shots) await owner.screenshot({ path: join(shots, "owner-overview.png") });
  const active = (await ctx.cookies()).find(c => c.name === "__Host-relay_admin");
  expect(!!active && active.httpOnly && active.secure && active.sameSite === "Strict" && active.path === "/").toBe(true);
  expect(await owner.evaluate(() => document.cookie.includes("relay_admin"))).toBe(false);
  const used = await cookieAtStart;
  expect(!!used && used.value !== attemptCookie.value).toBe(true);
  await ctx.addCookies([used]);
  const again = await request.post(verify, {
    ...opts, data: (await proof).postDataJSON(),
  });
  expect(again.status()).toBe(401);
  await owner.reload();
  await expect(owner.getByRole("button", { name: "Sign out", exact: true })).toHaveCount(0);
  await owner.goto(origin + "/admin");
  await expect(owner).toHaveURL(origin + "/admin/overview");
  const projection = (await (await request.get(read)).json()).data;
  expect(Object.keys(projection).sort()).toEqual(["connection_methods", "csrf_token", "desktop_auth", "service_mode", "session_window"]);
  expect(projection.desktop_auth).toEqual({
    installation: expect.stringMatching(/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/),
    strict: true,
    grants: [],
  });
  expect(projection.session_window.idle_remaining_ms).toBeGreaterThan(0);
  expect(projection.session_window.absolute_remaining_ms).toBeLessThanOrEqual(8 * 60 * 60_000);
  expect(projection.connection_methods).toEqual([]);
  expect(projection.service_mode).toBe("setup");
  for (const headers of [{ Origin: origin }, { Origin: origin, "X-Relay-CSRF": "0".repeat(64) },
    { Origin: "https://foreign.example", "X-Relay-CSRF": projection.csrf_token }]) {
    expect((await request.post(logout, { headers })).status()).toBe(403);
  }
  expect((await request.get(read)).status()).toBe(200);
  expect((await request.post(origin + "/v1/responses", opts)).status()).toBe(404);
  expect((await request.post(api + "payments", opts)).status()).toBe(401);
  await checkOwnerNavigation(owner, origin, shots);
  await expect(owner.locator('#hosted-sidebar a[href="/admin/profile"]')).toHaveAttribute("aria-current", "page");
  const exit = owner.locator("#security").getByRole("button", { name: "Sign out", exact: true });
  const dialog = owner.getByRole("dialog", { name: "Sign out of your account?", exact: true });
  const confirm = dialog.getByRole("button", { name: "Sign out", exact: true });
  await exit.click();
  const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
  await expect(cancel).toBeFocused();
  await cancel.click();
  await expect(exit).toBeFocused();
  expect((await request.get(read)).status()).toBe(200);
  if (shots) await owner.screenshot({ path: join(shots, "owner-profile.png") });
  await owner.route(logout, async route => {
    expect(route.request().headers()["x-relay-csrf"]).toBe(projection.csrf_token);
    await route.fulfill({ status: 503 });
  }, { times: 1 });
  await exit.click();
  await confirm.click();
  await expect(dialog.getByRole("alert")).toContainText("Sign-out was not confirmed.");
  expect((await request.get(read)).status()).toBe(200);
  await confirm.click();
  await expect(owner).toHaveURL(origin + "/admin/login");
  expect((await ctx.cookies()).some(c => c.name === active.name)).toBe(false);
  await ctx.addCookies([active]);
  expect((await request.get(read)).status()).toBe(401);
  await owner.goto(origin + "/admin/overview");
  await expect(owner).toHaveURL(origin + "/admin/login");
  const to = Date.now(), from = to - 3600000;
  const query = `?from_ms=${from}&to_ms=${to}&tab=errors`;
  const usage = "/admin/usage" + query;
  const detail = "/admin/usage/requests/00000000-0000-4000-8000-000000000018" + query;
  await owner.goto(origin + detail);
  await expect(owner).toHaveURL(origin + loginFor(detail));
  expect((await request.get(read)).status()).toBe(401);
  await signInOwner(owner, origin, 200, detail);
  const details = owner.getByRole("dialog", { name: "Request details", exact: true });
  await expect(details.getByText("Request not found in retained history.")).toBeVisible();
  await details.getByRole("button", { name: "Close", exact: true }).click();
  await expect(owner).toHaveURL(origin + usage);
  await expect(owner.getByText("No requests requiring attention in this interval", { exact: true })).toBeVisible();
  await expect(owner.getByRole("combobox", { name: "Issues", exact: true })).toHaveText("Only requests with issues");
  const { csrf_token: caseSession } = (await (await request.get(read)).json()).data;
  const endedInOtherTab = await request.post(logout, { headers: { Origin: origin, "X-Relay-CSRF": caseSession } });
  expect(endedInOtherTab.status()).toBe(200);
  await owner.getByRole("button", { name: "Refresh usage" }).click();
  await expect(owner).toHaveURL(origin + loginFor(usage));
  // Keep a new, still-valid session across a real process restart in the Rust harness.
  await signInOwner(owner, origin, 200, usage);
  expect((await request.get(read)).status()).toBe(200);
  const resume = await request.get(origin + loginFor(detail), { maxRedirects: 0 });
  expect(resume.status()).toBe(303);
  expect(resume.headers().location).toBe(detail);
  const reject = await request.get(origin + loginFor("//other.example/admin/usage"), { maxRedirects: 0 });
  expect(reject.status()).toBe(303);
  expect(reject.headers().location).toBe("/admin/overview");
}
