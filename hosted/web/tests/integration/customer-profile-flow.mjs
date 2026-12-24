import { expect } from "@playwright/test";
import { setWorkspaceLanguage } from "./customer-shell.mjs";

export async function checkCustomerProfile({ a, b, secondA, ownerHttp, origin, api, login }) {
  const read = async (client, path) => {
    const response = await client.get(api + path);
    expect(response.status()).toBe(200);
    return (await response.json()).data;
  };
  const alice = a.request;
  const initial = await read(alice, "account");
  expect(initial.email_name).toBe("alice.fixture");
  expect(initial.display_name).toBeNull();
  expect((await read(b.request, "account")).email_name).toBeNull();
  expect((await alice.get(api + "account/sessions")).status()).toBe(404);
  const keys = await read(alice, "keys");

  await a.goto(origin + "/app/profile#security");
  const identity = a.getByRole("region", { name: "Account & security", exact: true });
  await expect(identity).toBeFocused();
  await expect(identity.getByText("alice.fixture", { exact: true })).toBeVisible();
  await expect(a.getByRole("region", { name: "Browser sessions", exact: true })).toHaveCount(0);
  await expect(identity.getByRole("button", { name: "Change password", exact: true })).toHaveCount(0);
  const methods = identity.getByRole("region", { name: "Sign-in methods", exact: true });
  await expect(methods.getByRole("listitem").filter({ hasText: "Email" }).getByRole("status")).toHaveText("Linked");
  await expect(identity.getByRole("button", { name: "Link email", exact: true })).toHaveCount(0);

  const edit = a.getByRole("dialog", { name: "Edit name", exact: true });
  const input = edit.getByRole("textbox", { name: "Name", exact: true });
  const save = edit.getByRole("button", { name: "Save", exact: true });
  await identity.getByRole("button", { name: "Edit name", exact: true }).click();
  await expect(input).toHaveAttribute("placeholder", "alice.fixture");
  await a.route(api + "account/profile", route => route.fulfill({ status: 503, json: { error: { code: "customer_unavailable" } } }), { times: 1 });
  await input.fill("  Alice Fixture  ");
  await save.click();
  await expect(edit.getByRole("alert")).toHaveText("Name change not confirmed. Reload the page and check your profile name.");
  await expect(input).toHaveValue("  Alice Fixture  ");
  expect((await read(secondA.request, "account")).display_name).toBeNull();
  await save.click();
  await expect(identity.getByText("Alice Fixture", { exact: true })).toBeVisible();
  expect((await read(secondA.request, "account")).display_name).toBe("Alice Fixture");
  expect((await read(b.request, "account")).display_name).toBeNull();
  await a.goto(origin + "/app/profile?login_link=finish#security");
  const link = a.getByRole("dialog", { name: "Confirm link", exact: true });
  await expect(link.getByRole("alert")).toHaveText("Confirmation expired. Start again.");
  await expect(link.getByRole("button", { name: "Confirm link", exact: true })).toHaveCount(0);
  await link.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(a).toHaveURL(origin + "/app/profile#security");
  await checkEmailConfirmation(a, origin, api, initial.csrf_token);
  await a.goto(origin + "/app/overview?panel=account");
  await expect(a.getByRole("heading", { name: "Balance & profile", level: 1, exact: true })).toBeVisible();
  const factor = a.getByRole("heading", { name: "Two-factor authentication", exact: true });
  await expect(factor).toBeInViewport({ ratio: 1 });

  await a.setViewportSize({ width: 320, height: 760 });
  for (const [locale, title, section] of [["ru", "Баланс и профиль", "Аккаунт и безопасность"],
    ["zh-CN", "余额与个人资料", "账户与安全"], ["en", "Balance & profile", "Account & security"]]) {
    await setWorkspaceLanguage(a, locale);
    await expect(a.getByRole("heading", { name: title, level: 1, exact: true })).toBeVisible();
    await expect(a.getByRole("heading", { name: section, level: 2, exact: true })).toBeVisible();
    expect(await a.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  }
  await identity.getByRole("button", { name: "Sign out", exact: true }).click();
  const exit = a.getByRole("dialog", { name: "Sign out of your account?", exact: true });
  const signOut = exit.getByRole("button", { name: "Sign out", exact: true });
  await a.route(api + "auth/customer/logout", route => route.fulfill({ status: 503, json: { error: { code: "customer_unavailable" } } }), { times: 1 });
  await signOut.click();
  await expect(exit.getByRole("alert")).toHaveText("Sign-out was not confirmed. Check your connection and try again.");
  expect((await alice.get(api + "account")).status()).toBe(200);
  await signOut.click();
  await expect(a).toHaveURL(origin + "/login");
  expect((await alice.get(api + "account")).status()).toBe(401);
  expect((await a.context().cookies()).some(cookie => cookie.name === "__Host-relay_customer")).toBe(false);
  expect((await secondA.request.get(api + "account")).status()).toBe(200);
  await login(a);
  await expect(a.locator(".hosted-tools .hosted-balance")).toBeVisible();
  expect(await read(alice, "account")).toMatchObject({
    display_name: "Alice Fixture", email_name: "alice.fixture", wallet: initial.wallet,
  });
  expect(await read(alice, "keys")).toEqual(keys);
  expect((await b.request.get(api + "account")).status()).toBe(200);
  expect((await ownerHttp.get(api + "admin/overview")).status()).toBe(200);
  await a.setViewportSize({ width: 1024, height: 760 });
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
  await expect(dialog.getByRole("status")).toHaveText("Email is ready to use for sign-in.");
  expect(submitted).toBe(1);
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("region", { name: "Sign-in methods", exact: true })
    .getByRole("listitem").filter({ hasText: "Email" }).getByRole("status")).toHaveText("Linked");
}
