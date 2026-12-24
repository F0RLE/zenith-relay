import { createHmac } from "node:crypto";
import { expect } from "@playwright/test";

function codeAt(secret, step) {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  const seed = Buffer.alloc(20), time = Buffer.alloc(8);
  let bits = 0, acc = 0, i = 0;
  for (const char of secret) {
    acc = (acc << 5) | alphabet.indexOf(char);
    bits += 5;
    if (bits >= 8) seed[i++] = (acc >>> (bits -= 8)) & 255;
  }
  time.writeBigUInt64BE(BigInt(step));
  const digest = createHmac("sha1", seed).update(time).digest();
  return String((digest.readUInt32BE(digest[19] & 15) & 0x7fffffff) % 1000000).padStart(6, "0");
}

export async function checkCustomerTotp({ page, origin, api, login }) {
  const view = page.getByRole("heading", { name: "Two-factor authentication", exact: true });
  const configure = page.getByRole("button", { name: "Set up 2FA", exact: true });
  await login(page);
  await expect(page).toHaveURL(origin + "/app/overview");
  await page.goto(origin + "/app/profile#security");
  const security = page.getByRole("region", { name: "Account & security", exact: true });
  await expect(view).toBeVisible();
  const prepared = page.waitForResponse(api + "account/totp/prepare");
  await configure.click();
  const { data: { recovery_code: recovery } } = await (await prepared).json();
  const setup = page.getByRole("dialog", { name: "Add your account to the app" });
  const qr = setup.getByRole("img", { name: "QR code for your authenticator app" });
  const manual = setup.getByRole("button", { name: "Manual key" });
  const copyKey = setup.getByRole("button", { name: "Copy setup key" });
  const next = setup.getByRole("button", { name: "Continue", exact: true });
  await expect(qr).toBeVisible();
  await expect(setup.getByText("Scan the QR code in your authenticator app.", { exact: true })).toBeVisible();
  await expect(copyKey).toBeHidden();
  await expect(setup.getByLabel("Authenticator code", { exact: true })).toHaveCount(0);
  await manual.click();
  await expect(setup.getByText("Enter the key manually.", { exact: true })).toBeVisible();
  await expect(qr).toBeHidden();
  await expect(copyKey).toBeVisible();
  const secret = await setup.locator(".customer-totp-key code").textContent();
  expect((await setup.textContent()).includes(recovery)).toBe(false);
  const code = () => codeAt(secret, Math.floor(Date.now() / 30000));
  const oldCode = code();
  await next.click();
  const verify = page.getByRole("dialog", { name: "Confirm 2FA setup" });
  const codeInput = verify.getByLabel("Authenticator code", { exact: true });
  await expect(codeInput).toBeFocused();
  expect((await verify.textContent()).includes(recovery)).toBe(false);
  expect((await (await page.request.get(api + "account/totp")).json()).data.enabled).toBe(false);
  await codeInput.fill(oldCode);
  await verify.getByRole("button", { name: "Save", exact: true }).click();
  await expect(verify).toBeHidden();
  const unlink = security.getByRole("button", { name: "Unlink 2FA" });
  await expect(unlink).toBeVisible();

  const logout = async () => {
    const { data } = await (await page.request.get(api + "account")).json();
    const response = await page.request.post(api + "auth/customer/logout", {
      headers: { Origin: origin, "X-Relay-CSRF": data.csrf_token },
    });
    expect(response.status()).toBe(200);
    return data;
  };
  const account = await logout();
  await page.goto(origin + "/docs");
  await page.getByRole("link", { name: "Open API keys", exact: true }).click();
  await expect(page).toHaveURL(origin + "/login?next=keys");
  await page.getByRole("button", { name: "Sign in with email", exact: true }).click();
  await expect(page).toHaveURL(origin + "/login?next=keys#totp");
  expect((await page.request.get(api + "account")).status()).toBe(401);
  await page.getByLabel("Authenticator code", { exact: true }).fill(oldCode);
  await page.getByRole("button", { name: "Verify", exact: true }).click();
  await expect(page.getByRole("alert")).toHaveText("The code is wrong, expired or already used.");
  await page.getByRole("button", { name: "Use a recovery code", exact: true }).click();
  await page.getByLabel("Recovery code", { exact: true }).fill(recovery);
  await page.getByRole("button", { name: "Verify", exact: true }).click();
  await expect(page).toHaveURL(origin + "/app/keys");
  const signedIn = await page.request.get(api + "account");
  expect(signedIn.status()).toBe(200);
  expect((await signedIn.json()).data.email_name).toBe(account.email_name);

  await page.goto(origin + "/app/profile#security");
  await unlink.click();
  const disable = page.getByRole("dialog", { name: "Unlink 2FA" });
  const confirmUnlink = disable.getByRole("button", { name: "Unlink", exact: true });
  const unlinkCode = disable.getByLabel("Authenticator code", { exact: true });
  await expect(confirmUnlink).toBeDisabled();
  await expect(unlinkCode).toBeVisible();
  await disable.getByRole("button", { name: "Close", exact: true }).click();

  // Simulate an opening status that is out of date by the time the user confirms.
  await page.route(api + "account/totp", async route => {
    const response = await route.fetch();
    const json = await response.json();
    json.data.can_unlink_without_code = true;
    await route.fulfill({ response, json });
  }, { times: 1 });
  await unlink.click();
  await expect(unlinkCode).toHaveCount(0);
  await confirmUnlink.click();
  await expect(unlinkCode).toBeFocused();
  await expect(confirmUnlink).toBeDisabled();
  await disable.getByRole("button", { name: "Close", exact: true }).click();

  // A real code, unlike a recovery code, gives this session a short confirmation window.
  await logout();
  await page.goto(origin + "/login");
  await page.getByRole("button", { name: "Sign in with email", exact: true }).click();
  await expect(page).toHaveURL(origin + "/login#totp");
  await page.getByLabel("Authenticator code", { exact: true })
    .fill(codeAt(secret, Math.floor(Date.now() / 30000) + 1));
  await page.getByRole("button", { name: "Verify", exact: true }).click();
  await expect(page).toHaveURL(origin + "/app/overview");
  await page.goto(origin + "/app/profile#security");
  await unlink.click();
  await expect(unlinkCode).toHaveCount(0);
  await expect(confirmUnlink).toBeEnabled();
  expect((await page.request.post(api + "account/totp/disable", { headers: { Origin: origin }, data: {} })).status()).toBe(403);
  expect((await (await page.request.get(api + "account/totp")).json()).data.enabled).toBe(true);
  await confirmUnlink.click();
  await expect(configure).toBeVisible();
}
