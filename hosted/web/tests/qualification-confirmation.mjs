import { expect } from "@playwright/test";
import { join } from "node:path";
import { recentOwnerConfirmation, signInOwner } from "./owner-session.mjs";
import { openOwnerSection } from "./owner-navigation-flow.mjs";

export async function checkQualificationConfirmation({ browser, owner, customer, origin, issuer, candidates, beforeApproval, thorough }) {
  const api = origin + "/api/hosted/v1/";
  const path = api + "admin/operations/service/transitions";
  const options = path + "/options", readiness = api + "admin/operations/readiness";
  const verify = state => `${path}/${state.confirmation_id}/verify`;
  const ownerHttp = owner.request;
  const read = async client => {
    const response = await client.get(api + "admin/overview");
    expect(response.status()).toBe(200);
    return (await response.json()).data;
  };
  let csrf = (await read(ownerHttp)).csrf_token;
  const post = (url, data, client = ownerHttp, token = csrf, site = origin) =>
    client.post(url, { headers: { Origin: site, "X-Relay-CSRF": token }, data });
  const request = { operation_id: crypto.randomUUID(), expected_revision: "1", target: "qualification",
    reason_code: "verify_customer_access", candidate_ids: candidates };
  const code = async (response, status, error) => {
    expect(response.status()).toBe(status);
    expect((await response.json()).error.code).toBe(error);
  };
  expect((await fetch(readiness)).status).toBe(401);
  await code(await customer.get(readiness), 401, "admin_unauthorized");

  for (const url of [path, options]) {
    expect((await post(url, request, customer)).status()).toBe(401);
    expect((await post(url, request, ownerHttp, "0".repeat(64))).status()).toBe(403);
    expect((await post(url, request, ownerHttp, csrf, issuer)).status()).toBe(403);
    expect((await post(url, { ...request, candidate_ids: [crypto.randomUUID()] })).status()).toBe(400);
    expect((await post(url, { ...request, target: "live" })).status()).toBe(400);
  }
  // A recent session still has to confirm the exact transition.
  await code(await post(path, request), 403, "owner_confirmation_required");
  if (thorough) {
    const begin = async (data, client, token) => recentOwnerConfirmation(await post(options, data, client, token));
    const second = await browser.newContext();
    try {
      await second.addCookies(await owner.context().cookies(origin));
      await owner.context().clearCookies({ name: "__Host-relay_admin" });
      await owner.goto(origin + "/admin/login");
      await signInOwner(owner, origin);
      await expect(owner).toHaveURL(origin + "/admin/overview");
      csrf = (await read(ownerHttp)).csrf_token;
      const foreign = (await read(second.request)).csrf_token;
      const smaller = { ...request, operation_id: crypto.randomUUID(), candidate_ids: candidates.slice(0, 1) };
      const limited = await begin(smaller);
      await code(await post(verify(limited), {}, second.request, foreign), 409, "owner_confirmation_expired");
      expect((await post(verify(limited), {}, ownerHttp, csrf, issuer)).status()).toBe(403);
      await code(await post(verify(limited), { candidate_ids: candidates }), 400, "owner_totp_invalid");
      const obsolete = await begin(smaller, second.request, foreign);
      const cookie = await second.cookies(origin);
      expect((await post(api + "auth/admin/logout", undefined, second.request, foreign)).status()).toBe(200);
      await second.addCookies(cookie);
      expect((await post(verify(obsolete), {}, second.request, foreign)).status()).toBe(401);
      expect((await read(ownerHttp)).service_mode).toBe("setup");
    } finally { await second.close(); }
  }
  await owner.goto(origin + "/admin/overview");
  await openOwnerSection(owner, "Profile");
  await owner.getByRole("link", { name: "Service readiness" }).click();
  await expect(owner).toHaveURL(origin + "/admin/operations/setup");
  const openItems = owner.getByRole("region", { name: "Launch checklist" }).getByRole("listitem");
  await expect(openItems).toHaveCount(9);
  await expect(openItems.filter({ hasText: "Public entry" })).toContainText("Not configured");
  const snapshot = await ownerHttp.get(readiness);
  expect(snapshot.headers()["cache-control"]).toBe("no-store");
  expect((await snapshot.json()).data).toMatchObject({ mode: "setup", revision: "1",
    identity_configured: true, checks: expect.arrayContaining([
      expect.objectContaining({ check_id: "database", status: "passed" }),
      expect.objectContaining({ check_id: "test_access", status: "pending" }),
      expect.objectContaining({ check_id: "funded_journey", status: "pending" }),
    ]) });
  await beforeApproval();
  await code(await post(path, request), 403, "owner_confirmation_required");
  const apply = owner.getByRole("button", { name: "Approve 24-hour access" });
  const command = owner.waitForRequest(r => r.url() === options);
  if (thorough) {
    await owner.route(`${path}/*/verify`, async route => {
      const response = await route.fetch();
      expect(response.status()).toBe(200);
      await response.dispose();
      await code(await post(route.request().url(), route.request().postDataJSON()), 409, "owner_confirmation_expired");
      await route.abort("failed");
    }, { times: 1 });
  }
  await owner.getByLabel("Review IDs (one per tester)").fill(candidates.join(", "));
  await apply.click();
  const approved = (await command).postDataJSON();
  if (thorough) {
    await expect(owner.getByRole("alert")).toHaveText("Access change not confirmed. Try again.");
    const receipt = owner.waitForResponse(r => r.url() === options);
    await apply.click();
    expect((await (await receipt).json()).data).toEqual({ operation_id: approved.operation_id, applied: true });
  }
  await expect(owner.getByRole("button", { name: "Enter maintenance" })).toBeVisible();
  const scope = (await (await ownerHttp.get(readiness)).json()).data.checks.find(c => c.check_id === "test_access");
  expect(scope).toMatchObject({ status: "passed", reason_code: "test_access_approved" });
  expect(scope.valid_until_ms - scope.checked_at_ms).toBe(24 * 3600 * 1000);
  if (thorough) {
    for (const [width, locale, theme, title] of [[320, "ru", "dark", "Готовность сервиса"],
      [1120, "en", "light", "Service readiness"]]) {
      const preview = await browser.newContext({ viewport: { width, height: 760 }, colorScheme: theme });
      try {
        await preview.addCookies(await owner.context().cookies(origin));
        await preview.addInitScript(lang => localStorage.setItem("relay-hosted-locale", lang), locale);
        const page = await preview.newPage();
        await page.goto(origin + "/admin/operations/setup");
        await expect(page.getByRole("heading", { name: title, exact: true })).toBeVisible();
        await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
        await expect(page.locator(".readiness-checks li")).toHaveCount(9);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth &&
          [...document.querySelectorAll(".owner-readiness li, .owner-readiness time, .owner-readiness button")]
            .every(node => { const r = node.getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth; }))).toBe(true);
        if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
          await page.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `owner-readiness-${width}-${locale}-${theme}.png`), fullPage: true });
      } finally { await preview.close(); }
    }
  }
  expect((await read(ownerHttp)).csrf_token === csrf).toBe(true);
  expect((await post(path, { ...approved, candidate_ids: [...candidates].reverse() })).status()).toBe(200);
  expect((await post(path, { ...approved, candidate_ids: candidates.slice(0, 1) })).status()).toBe(409);
  expect((await post(path, request)).status()).toBe(409);
  await openOwnerSection(owner, "Overview");
  await expect(owner.locator(".owner-overview-notice")).toHaveCount(0);
}
