import { expect } from "@playwright/test";
import { fixtureExists, writeFixture } from "../../../test-support/files.mjs";
import { navigateCustomer } from "./customer-shell.mjs";
import { setCustomerApiAccess, signInOwner, signOutFromProfile } from "./owner-session.mjs";

export async function checkLocalCabinet(owner, origin, exchange) {
  const api = `${origin}/api/hosted/v1/`;
  const endpoint = api + "auth/customer/local";
  const account = async page => (await (await page.request.get(api + "account")).json()).data;
  const guest = await owner.context().browser().newContext({ ignoreHTTPSErrors: true });
  try {
    expect((await guest.request.post(endpoint, { headers: { Origin: origin } })).status()).toBe(401);
    const page = await guest.newPage();
    await page.goto(origin + "/");
    await page.getByRole("button", { name: "Get started", exact: true }).click();
    await expect(page.getByRole("heading", { name: "Sign in", exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: "Local dashboard", exact: true })).toHaveCount(0);
    await page.goto(origin + "/app/keys");
    await expect(page).toHaveURL(origin + "/login?next=keys");
    await expect(page.getByRole("heading", { name: "Sign in", exact: true })).toBeVisible();
  } finally { await guest.close(); }

  expect((await owner.request.get(api + "account")).status()).toBe(401);
  expect((await owner.request.post(endpoint, { headers: { Origin: origin } })).status()).toBe(403);
  const { csrf_token } = (await (await owner.request.get(api + "admin/overview")).json()).data;
  const csrf = { "X-Relay-CSRF": csrf_token };
  expect((await owner.request.post(endpoint, { headers: { ...csrf, Origin: "https://other.invalid" } })).status()).toBe(403);
  expect((await owner.request.patch(api + "admin/api-access", { headers: { Origin: origin }, data: { enabled: false } })).status()).toBe(403);

  const toggle = (from, to) => setCustomerApiAccess(owner.request, origin, from, to);
  await toggle(true, false);
  await signOutFromProfile(owner, origin);
  await signInOwner(owner, origin);
  await owner.goto(origin + "/app/overview");
  await expect(owner).toHaveURL(origin + "/login");
  expect((await owner.request.get(api + "account")).status()).toBe(401);
  await owner.goto(origin + "/admin/profile");
  const [cabinet] = await Promise.all([
    owner.context().waitForEvent("page"),
    owner.getByRole("link", { name: "Local dashboard (opens in a new tab)", exact: true }).click(),
  ]);
  try {
    await expect(cabinet).toHaveURL(url => url.origin === origin && url.pathname === "/app/overview");
    const workspace = cabinet.locator('[data-workspace="customer"]');
    await expect(workspace).toBeVisible();
    await expect(workspace.getByRole("link", { name: "Overview", exact: true })).toHaveAttribute("aria-current", "page");
    const local = await account(cabinet);
    expect(local).toMatchObject({ api_enabled: false, service_mode: "qualification" });
    const headers = { Origin: origin, "X-Relay-CSRF": local.csrf_token };
    const issue = (name, original = null) => cabinet.request.post(api + "keys", {
      headers, data: { operation_id: crypto.randomUUID(), name, replaces_key_id: original?.id,
        expected_operation_id: original?.operation_id },
    });
    await navigateCustomer(cabinet, "API keys");
    const paused = cabinet.getByText("Key creation and API requests are paused.", { exact: true });
    const create = cabinet.getByRole("button", { name: "Create key", exact: true });
    await expect(paused).toBeVisible();
    await expect(create).toHaveCount(0);
    const blocked = await issue("Blocked fixture");
    expect(blocked.status()).toBe(409);
    expect((await blocked.json()).error.code).toBe("customer_api_disabled");
    await cabinet.setViewportSize({ width: 390, height: 844 });
    await cabinet.goto(origin + "/docs");
    await expect(cabinet.getByRole("heading", { name: "Quick start", exact: true })).toBeVisible();
    await expect(cabinet.getByRole("link", { name: "Open API keys", exact: true })).toBeVisible();

    await toggle(false, true);
    const issued = await issue("Local cabinet fixture");
    expect(issued.status()).toBe(200);
    const { key } = (await issued.json()).data;
    await toggle(true, false);
    const blockedRotation = await issue(key.name, key);
    expect(blockedRotation.status()).toBe(409);
    expect((await blockedRotation.json()).error.code).toBe("customer_api_disabled");
    await cabinet.goto(origin + "/app/keys");
    await expect(paused).toBeVisible();
    await expect(cabinet.getByRole("row", { name: "Local cabinet fixture" })).toBeVisible();

    writeFixture(exchange, "local-owner-signed-in");
    await expect.poll(() => fixtureExists(exchange, "local-owner-restarted"), { timeout: 15000 }).toBe(true);
    await owner.reload();
    await cabinet.reload();
    expect((await account(cabinet)).workspace_id).toBe(local.workspace_id);
    await expect(paused).toBeVisible();
    await toggle(false, true);
    await cabinet.reload();
    await expect(create).toBeEnabled();
  } finally { await cabinet.close(); }
}
