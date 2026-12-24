import { expect } from "@playwright/test";
import { join } from "node:path";
import messages from "../../src/i18n/messages/en.json" with { type: "json" };
import { navigateCustomer } from "./customer-shell.mjs";

export async function checkCustomerAccess({ owner, a, b, api, origin, login, signOwner, account, funded }) {
  const workspace = (await account(a)).workspace_id, other = (await account(b)).workspace_id;
  const path = `/admin/customers/${workspace}`;
  const endpoint = api + path.slice(1), otherEndpoint = api + `admin/customers/${other}`;
  const ownerHttp = await signOwner();
  const csrf = (await (await ownerHttp.get(api + "admin/overview")).json()).data.csrf_token;
  const headers = { Origin: origin, "X-Relay-CSRF": csrf };
  const customerHeaders = { Origin: origin, "X-Relay-CSRF": (await account(a)).csrf_token };
  const keyList = async (query = "") => (await (await a.request.get(api + "keys" + query)).json()).data.keys;
  const previous = await keyList();
  expect(previous.length).toBeGreaterThan(0);
  const state = async (url = endpoint) => (await (await ownerHttp.get(url)).json()).data;
  const command = (action, reason, expected) => ({
    action, reason_code: reason, expected_revision: expected, operation_id: crypto.randomUUID(),
  });
  const verifyMatch = url => url.pathname.startsWith("/api/hosted/v1/admin/customers/confirmations/") && url.pathname.endsWith("/verify");
  const status = value => owner.locator(".customer-case-status").getByText(value, { exact: true });
  const confirmChange = page => page.getByRole("button", { name: "Confirm change", exact: true });

  await navigateCustomer(a, "Profile");
  const closureButton = a.getByRole("region", { name: "Account & security", exact: true })
    .getByRole("button", { name: "Close account", exact: true });
  await closureButton.click();
  const closure = a.getByRole("dialog", { name: "Close account", exact: true });
  await expect(closure.getByRole("link", { name: "Contact support" })).toHaveAttribute("href", "https://docs.example.org/support");
  await expect(closure.locator(".profile-closure-reference dd")).toHaveText(workspace);
  await closure.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(closureButton).toBeFocused();
  expect(await state()).toMatchObject({ workspace_id: workspace, state: "active", revision: "1", last_change: null });
  const closeStale = command("close", "verified_customer_request", "1");
  expect((await a.request.get(endpoint)).status()).toBe(401);
  expect((await a.request.post(endpoint + "/options", { headers: customerHeaders, data: closeStale })).status()).toBe(401);
  expect((await ownerHttp.get(api + "admin/customers")).status()).toBe(404);
  expect((await ownerHttp.get(api + `admin/customers/${crypto.randomUUID()}`)).status()).toBe(404);
  expect((await ownerHttp.post(endpoint + "/options", { data: closeStale })).status()).toBe(403);
  expect((await ownerHttp.post(endpoint + "/options", {
    headers: { ...headers, Origin: "http://127.0.0.1:1" }, data: closeStale,
  })).status()).toBe(403);
  expect((await ownerHttp.post(endpoint, { headers, data: closeStale })).status()).toBe(403);
  expect((await ownerHttp.post(endpoint + "/options", {
    headers, data: { ...closeStale, reason_code: "policy_review" },
  })).status()).toBe(400);

  if (!funded) {
    await owner.goto(origin + "/admin/payments");
    await owner.getByRole("link", { name: `Open customer case ${workspace}` }).first().click();
  } else {
    await owner.goto(origin + `/admin/usage?workspace_id=${workspace}`);
    await owner.getByRole("link", { name: `Open customer case ${workspace}` }).click();
  }
  await expect(owner).toHaveURL(origin + path);
  await expect(status("Active")).toBeVisible();
  const suspend = owner.getByRole("button", { name: "Suspend access" });
  await suspend.click();
  await expect(owner.getByLabel("Reason")).toBeFocused();
  await expect(confirmChange(owner)).toBeDisabled();
  await owner.keyboard.press("Escape");
  await expect(suspend).toBeFocused();
  await suspend.click();
  await owner.getByLabel("Reason").selectOption("security_review");
  const confirmed = owner.waitForResponse(r => verifyMatch(new URL(r.url())));
  await confirmChange(owner).click();
  const confirmation = await confirmed;
  expect(confirmation.status()).toBe(200);
  expect(confirmation.request().postDataJSON()).toEqual({});
  await expect(status("Suspended")).toBeVisible();
  expect((await ownerHttp.post(endpoint + "/options", { headers, data: closeStale })).status()).toBe(409);
  expect((await a.request.get(api + "account")).status()).toBe(401);
  expect((await b.request.get(api + "account")).status()).toBe(200);
  await login(a);
  await expect(a.getByRole("alert")).toHaveText(messages["customer.signInFailed"]);

  await owner.getByRole("button", { name: "Reinstate access" }).click();
  await confirmChange(owner).click();
  await expect(status("Active")).toBeVisible();
  expect((await a.request.get(api + "account")).status()).toBe(401);
  await login(a);
  await expect(a.locator(".hosted-tools .hosted-balance")).toBeVisible();
  const activeAccount = await account(a);
  expect(await keyList()).toEqual([]);
  for (const key of previous) {
    expect(await keyList("?operation_id=" + key.operation_id)).toMatchObject([{ id: key.id, status: "revoked" }]);
  }
  const freshHeaders = { Origin: origin, "X-Relay-CSRF": activeAccount.csrf_token };
  const reissue = await a.request.post(api + "keys", {
    headers: freshHeaders,
    data: { name: previous[0].name, operation_id: crypto.randomUUID(), replaces_key_id: previous[0].id,
      expected_operation_id: previous[0].operation_id },
  });
  expect(reissue.status()).toBe(409);
  const newKey = await a.request.post(api + "keys", {
    headers: freshHeaders, data: { name: "New key", operation_id: crypto.randomUUID() },
  });
  expect(newKey.status()).toBe(200);
  expect((await newKey.json()).data.key.status).toBe("active");

  const closeButton = owner.getByRole("button", { name: "Close account" });
  if (!funded) {
    const capture = process.env.RELAY_TEST_CUSTOMER_ACCESS_CAPTURE;
    const panel = owner.locator(".customer-case-panel");
    for (const [width, theme] of [[1200, "light"], [1200, "dark"], [320, "light"], [320, "dark"]]) {
      await owner.setViewportSize({ width, height: 820 });
      await owner.evaluate(theme => localStorage.setItem("relay-hosted-theme", theme), theme);
      await owner.reload();
      await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
      await closeButton.click();
      await expect(panel.getByRole("button", { name: "Cancel" })).toBeFocused();
      await owner.keyboard.press("Tab");
      const confirm = confirmChange(panel);
      await expect(confirm).toBeFocused();
      await expect(confirm).toHaveCSS("outline-style", "solid");
      expect(await panel.evaluate(el => document.documentElement.scrollWidth <= innerWidth &&
        [el, ...el.querySelectorAll("button, code")].every(child => {
          const rect = child.getBoundingClientRect();
          return rect.left >= 0 && rect.right <= innerWidth;
        }))).toBe(true);
      if (capture) await owner.screenshot({ path: join(capture, `close-${width}-${theme}.png`), fullPage: true });
    }
  } else await closeButton.click();
  const options = owner.waitForRequest(r => r.url() === endpoint + "/options");
  let sentProof;
  await owner.route(verifyMatch, async route => {
    sentProof = { url: route.request().url(), body: route.request().postDataJSON() };
    expect((await route.fetch()).status()).toBe(200);
    await route.abort();
  }, { times: 1 });
  await confirmChange(owner).click();
  const close = (await options).postDataJSON();
  await expect(owner.getByRole("button", { name: "Check result" })).toBeFocused();
  const used = await ownerHttp.post(sentProof.url, { headers, data: sentProof.body });
  expect(used.status()).toBe(409);
  expect((await used.json()).error.code).toBe("owner_confirmation_expired");
  expect((await ownerHttp.post(otherEndpoint, { headers, data: close })).status()).toBe(409);
  const readReceipt = owner.waitForResponse(r => r.url() === endpoint && r.request().method() === "POST");
  await owner.getByRole("button", { name: "Check result" }).click();
  expect((await (await readReceipt).json()).data).toMatchObject({ applied: true, operation_id: close.operation_id, revision: "4" });
  await expect(status("Closed")).toBeVisible();
  await expect(owner.getByRole("button", { name: "Reinstate access" })).toHaveCount(0);
  await expect(owner.getByRole("button", { name: "Close account" })).toHaveCount(0);
  expect((await state()).last_change).toMatchObject({ operation_id: close.operation_id, action: "close" });
  expect((await state(otherEndpoint)).state).toBe("active");
  expect((await ownerHttp.post(endpoint + "/options", {
    headers, data: command("reinstate", "review_complete", "4"),
  })).status()).toBe(409);
  for (const resource of ["account", "keys", "notifications"])
    expect((await a.request.get(api + resource)).status()).toBe(401);
  expect((await a.request.post(api + "keys", {
    headers: freshHeaders, data: { name: "Blocked", operation_id: crypto.randomUUID() },
  })).status()).toBe(401);
  expect((await b.request.get(api + "keys")).status()).toBe(200);
  await login(a);
  await expect(a.getByRole("alert")).toHaveText(messages["customer.signInFailed"]);
  if (!funded && process.env.RELAY_TEST_CUSTOMER_ACCESS_CAPTURE)
    await owner.screenshot({ path: join(process.env.RELAY_TEST_CUSTOMER_ACCESS_CAPTURE, "closed-320.png"), fullPage: true });
  await owner.setViewportSize({ width: 1024, height: 760 });
}
