import { expect } from "@playwright/test";
import { setWorkspaceLanguage } from "./customer-shell.mjs";
import { join } from "node:path";

export async function checkCustomerSessions({ a, b, secondA, ownerHttp, origin, api, login, pageFor, issue, wait }) {
  const url = api + "account/sessions";
  const read = async (client, path) => {
    const response = await client.get(path);
    expect(response.status()).toBe(200);
    return (await response.json()).data;
  };
  const list = async client => (await read(client, url)).sessions;
  const csrf = async client => (await read(client, api + "account")).csrf_token;
  const end = (client, id, token, from = origin) =>
    client.delete(`${url}/${id}`, { headers: { Origin: from, "X-Relay-CSRF": token } });
  const [alice, remote, bob] = [a.request, secondA.request, b.request];
  const aliceToken = await csrf(alice);
  const [here, idle] = await list(alice);
  const [foreign] = await list(bob);
  expect(here.current && !idle.current && foreign.current).toBe(true);
  expect(new Set([here.id, idle.id, foreign.id]).size).toBe(3);
  expect((await list(remote)).map(row => [row.id, row.current])).toEqual([[idle.id, true], [here.id, false]]);
  expect((await read(alice, url + "?workspace_id=" + (await read(bob, api + "account")).workspace_id)).sessions
    .map(row => row.id)).toEqual([here.id, idle.id]);
  expect(Object.keys(here).sort()).toEqual(["created_at_s", "current", "id", "last_seen_at_s"]);
  expect(here.created_at_s).toBeLessThanOrEqual(here.last_seen_at_s);
  expect((await alice.get(url)).headers()["cache-control"]).toBe("no-store");
  expect((await ownerHttp.get(url)).status()).toBe(401);
  expect((await end(ownerHttp, idle.id, aliceToken)).status()).toBe(401);
  expect((await end(alice, idle.id, await csrf(remote))).status()).toBe(403);
  expect((await end(alice, idle.id, aliceToken, "https://elsewhere.invalid")).status()).toBe(403);
  expect((await end(alice, "invalid", aliceToken)).status()).toBe(400);
  const unavailableTargets = await Promise.all([foreign.id, crypto.randomUUID()].map(id => end(alice, id, aliceToken)));
  for (const response of unavailableTargets) {
    expect(response.status()).toBe(404);
    expect((await response.json()).error.code).toBe("not_found");
  }

  issue("age-customer-session", idle.id);
  await wait("customer-session-aged");
  expect((await list(alice)).map(row => row.id)).toEqual([here.id]);
  expect((await remote.get(url)).status()).toBe(401);
  expect((await end(alice, idle.id, aliceToken)).status()).toBe(404);
  await login(secondA);
  await expect(secondA.locator(".hosted-tools .hosted-balance")).toBeVisible();

  const thirdA = await pageFor("alice");
  try {
    await login(thirdA);
    await expect(thirdA.locator(".hosted-tools .hosted-balance")).toBeVisible();
    const [second, third] = await Promise.all([list(remote), list(thirdA.request)]);
    const [secondToken, thirdToken] = await Promise.all([csrf(remote), csrf(thirdA.request)]);
    const pair = await Promise.all([
      end(remote, third[0].id, secondToken),
      end(thirdA.request, second[0].id, thirdToken),
    ]);
    expect(pair.map(response => response.status()).sort()).toEqual([200, 401]);
    const winning = pair[0].ok() ? 0 : 1;
    const survivor = winning === 0 ? remote : thirdA.request;
    const survivorId = winning === 0 ? second[0].id : third[0].id;
    expect((await pair[winning].json()).data).toEqual({
      id: winning === 0 ? third[0].id : second[0].id, revoked: true, signed_out: false,
    });
    expect((await list(alice)).map(row => row.id)).toEqual([here.id, survivorId]);

    const wallet = (await read(alice, api + "account")).wallet;
    const keys = await read(alice, api + "keys");
    const panel = a.getByRole("region", { name: "Browser sessions", exact: true });
    const otherRow = panel.getByRole("listitem").filter({ hasText: /Browser session/ });
    const button = otherRow.getByRole("button", { name: /^End session started / });
    await a.route(url, route => route.fulfill({ status: 503, json: { error: { code: "customer_unavailable" } } }), { times: 1 });
    await a.goto(origin + "/app/profile#security");
    const identity = a.getByRole("region", { name: "Account & security", exact: true });
    await expect(identity).toBeFocused();
    await identity.getByRole("button", { name: "Change password", exact: true }).click();
    const password = a.getByRole("dialog", { name: "Change password", exact: true });
    await expect(password.getByRole("link")).toHaveCount(0);
    await password.getByRole("button", { name: "Done", exact: true }).click();
    await identity.getByRole("button", { name: "Link email", exact: true }).click();
    const email = a.getByRole("dialog", { name: "Link email", exact: true });
    await expect(email).toContainText("Email is linked.");
    await email.getByRole("button", { name: "Done", exact: true }).click();
    const edit = a.getByRole("dialog", { name: "Edit name", exact: true });
    const name = edit.getByRole("textbox", { name: "Name", exact: true });
    const save = edit.getByRole("button", { name: "Save", exact: true });
    await identity.getByRole("button", { name: "Edit name", exact: true }).click();
    await a.route(api + "account/profile", route => route.fulfill({ status: 503, json: { error: { code: "customer_unavailable" } } }), { times: 1 });
    await name.fill("  Alice Fixture  ");
    await save.click();
    await expect(edit.getByRole("alert")).toHaveText("Could not save your name. Try again.");
    await expect(name).toHaveValue("  Alice Fixture  ");
    await save.click();
    await expect(identity.getByText("Alice Fixture", { exact: true })).toBeVisible();
    expect((await read(survivor, api + "account")).display_name).toBe("Alice Fixture");
    expect((await read(bob, api + "account")).display_name).toBeNull();
    await expect(panel.getByRole("alert")).toBeVisible();
    await expect(panel.getByRole("listitem")).toHaveCount(0);
    const refresh = panel.getByRole("button", { name: "Refresh sessions" });
    await refresh.click();
    await expect(panel.getByText("Current session", { exact: true })).toBeVisible();
    await expect(panel.getByRole("listitem")).toHaveCount(2);
    await a.goto(origin + "/app/profile?login_link=finish#security");
    const link = a.getByRole("dialog", { name: "Confirm link", exact: true });
    await expect(link.getByRole("alert")).toHaveText("Confirmation expired. Start again.");
    await expect(link.getByRole("button", { name: "Confirm link", exact: true })).toHaveCount(0);
    await link.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(a).toHaveURL(origin + "/app/profile#security");
    await checkEmailConfirmation(a, origin, api, aliceToken);
    await a.goto(origin + "/app/overview?panel=account");
    await expect(a.getByRole("heading", { name: "Balance & profile", level: 1, exact: true })).toBeVisible();
    const factor = a.getByRole("heading", { name: "Two-factor authentication", exact: true });
    await expect(factor).toBeInViewport({ ratio: 1 });
    await expect(panel.getByRole("listitem")).toHaveCount(2);
    const gate = Promise.withResolvers();
    const payments = api + "payments/methods";
    await a.route(payments, async route => {
      await gate.promise;
      await route.fulfill({ json: { meta: { api_version: "1", request_id: here.id }, data: { items: [{
        id: "4dfdd000-0f29-4bb3-8a30-e20000000001", label: "Fixture checkout", custom_amount: true,
        min_credit_micro_usd: "1000000", max_credit_micro_usd: "100000000", quick_credit_micro_usd: ["10000000"],
      }] } } });
    }, { times: 1 });
    try {
      await a.goto(origin + "/app/profile?tab=security");
      await expect(identity).toBeFocused();
    } finally { gate.resolve(); }
    await expect(a.getByRole("heading", { name: "Top up balance", exact: true })).toBeVisible();
    await expect(factor).toBeInViewport({ ratio: 1 });

    for (const [width, theme] of [[1024, "light"], [320, "dark"]]) {
      await a.setViewportSize({ width, height: 760 });
      await a.emulateMedia({ colorScheme: theme });
      await a.reload();
      await expect(button).toBeVisible();
      if (width === 320) {
        for (const [locale, title, section] of [["ru", "Баланс и профиль", "Аккаунт и безопасность"], ["zh-CN", "余额与个人资料", "账户与安全"], ["en", "Balance & profile", "Account & security"]]) {
          await setWorkspaceLanguage(a, locale);
          await expect(a.getByRole("heading", { name: title, level: 1, exact: true })).toBeVisible();
          await expect(a.getByRole("heading", { name: section, level: 2, exact: true })).toBeVisible();
          expect(await a.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
        }
      }
      await button.press("Enter");
      await expect(otherRow.getByRole("button", { name: "Cancel", exact: true })).toBeFocused();
      await expect(otherRow.getByRole("button", { name: "Cancel", exact: true })).toBeInViewport({ ratio: 1 });
      expect(await a.evaluate(() => document.documentElement.scrollWidth <= innerWidth
        && [...document.querySelectorAll(".account-sessions button,.hosted-tools .icon-button")].every(element => {
          const rect = element.getBoundingClientRect();
          return element.getClientRects().length === 0 || (rect.left >= 0 && rect.right <= innerWidth && rect.height >= 40);
        }))).toBe(true);
      const dir = process.env.RELAY_TEST_SESSION_UI_CAPTURE;
      if (dir) await a.screenshot({ path: join(dir, `account-sessions-${width}-${theme}.png`), fullPage: true });
      await a.keyboard.press("Escape");
      await expect(button).toBeFocused();
      await expect(otherRow.getByRole("button", { name: "Yes, end session" })).toHaveCount(0);
    }
    expect((await list(survivor))[0].id).toBe(survivorId);

    // Losing the acknowledgement must initiate a read, not a second DELETE.
    let sends = 0;
    const cut = async route => {
      if (++sends > 1) return route.continue();
      const committed = await route.fetch();
      expect(committed.status()).toBe(200);
      await committed.dispose();
      await route.abort("failed");
    };
    await a.route(url + "/" + survivorId, cut);
    try {
      await button.click();
      await otherRow.getByRole("button", { name: "Yes, end session" }).click();
      await expect(panel.getByRole("alert")).toHaveText("Could not confirm the change. Refresh the list to check.");
      await refresh.click();
      await expect(panel.getByText("Current session", { exact: true })).toBeVisible();
      await expect(panel.getByRole("listitem")).toHaveCount(1);
    } finally {
      await a.unroute(url + "/" + survivorId, cut);
    }
    expect(sends).toBe(1);
    expect((await survivor.get(api + "account")).status()).toBe(401);
    expect((await survivor.get(api + "keys")).status()).toBe(401);
    expect((await alice.get(api + "account")).status()).toBe(200);

    await expect(panel.getByRole("button", { name: "Sign out", exact: true })).toHaveCount(0);
    await identity.getByRole("button", { name: "Sign out", exact: true }).click();
    const exit = a.getByRole("dialog", { name: "Sign out of your account?", exact: true });
    const signOut = exit.getByRole("button", { name: "Sign out", exact: true });
    await a.route(api + "auth/customer/logout", route => route.fulfill({ status: 503, json: { error: { code: "customer_unavailable" } } }), { times: 1 });
    await signOut.click();
    await expect(exit.getByRole("alert")).toHaveText("Could not sign out. Try again.");
    expect((await alice.get(api + "account")).status()).toBe(200);
    await signOut.click();
    await expect(a).toHaveURL(origin + "/login");
    expect((await alice.get(url)).status()).toBe(401);
    expect((await a.context().cookies()).some(cookie => cookie.name === "__Host-relay_customer")).toBe(false);
    await login(a);
    await expect(a.locator(".hosted-tools .hosted-balance")).toBeVisible();
    expect((await list(alice)).map(row => row.id)).not.toContain(here.id);
    expect((await read(alice, api + "account")).display_name).toBe("Alice Fixture");
    expect((await read(alice, api + "account")).wallet).toEqual(wallet);
    expect(await read(alice, api + "keys")).toEqual(keys);
    expect((await list(bob)).map(row => row.id)).toEqual([foreign.id]);
    expect((await ownerHttp.get(api + "admin/overview")).status()).toBe(200);
    await a.setViewportSize({ width: 1024, height: 760 });
    await a.emulateMedia({ colorScheme: null });
  } finally {
    await thirdA.context().close();
  }
}

async function checkEmailConfirmation(page, origin, api, csrf) {
  const confirmation = crypto.randomUUID();
  const methods = api + "account/login-methods";
  const query = `?confirmation=${confirmation}`;
  const envelope = data => ({ meta: { api_version: "1", request_id: crypto.randomUUID() }, data });
  let submitted = 0;
  await page.route(methods + query, route => route.fulfill({
    json: envelope({ linked: ["google"], recent_login: true, pending: "oidc" }),
  }), { times: 1 });
  await page.route(methods + "/finish" + query, route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    submitted++;
    return route.fulfill({ json: envelope({ linked: "oidc" }) });
  }, { times: 1 });
  await page.goto(`${origin}/app/profile?login_link=finish&link_confirmation=${confirmation}#security`);
  const dialog = page.getByRole("dialog", { name: "Confirm link", exact: true });
  await expect(dialog).toContainText("Add this sign-in method: Email.");
  await expect(page).toHaveURL(origin + "/app/profile#security");
  expect(submitted).toBe(0);
  await dialog.getByRole("button", { name: "Confirm link", exact: true }).click();
  await expect(dialog.getByRole("status")).toHaveText("Email is linked.");
  expect(submitted).toBe(1);
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(dialog).toHaveCount(0);
}
