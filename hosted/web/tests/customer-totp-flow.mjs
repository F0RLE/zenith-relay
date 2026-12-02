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
  await configure.click();
  const setup = page.getByRole("dialog", { name: "Add your account to the app" });
  const qr = setup.getByRole("img", { name: "QR code for your authenticator app" });
  const manual = setup.getByRole("button", { name: "Manual key" });
  const copyKey = setup.getByRole("button", { name: "Copy setup key" });
  await expect(qr).toBeVisible();
  await expect(copyKey).toBeHidden();
  await manual.click();
  await expect(qr).toBeHidden();
  await expect(copyKey).toBeVisible();
  const secret = await setup.locator(".customer-totp-key code").textContent();
  await setup.getByRole("button", { name: "QR code", exact: true }).click();
  await expect(qr).toBeVisible();
  await setup.getByRole("button", { name: "Continue", exact: true }).click();
  const verify = page.getByRole("dialog", { name: "Confirm 2FA setup" });
  const recovery = await verify.locator(".profile-recovery code").textContent();
  const code = () => codeAt(secret, Math.floor(Date.now() / 30000));
  const oldCode = code();
  await verify.getByLabel("Authenticator code", { exact: true }).fill(oldCode);
  await verify.getByRole("button", { name: "Turn on", exact: true }).click();
  await expect(verify).toBeHidden();
  const unlink = security.getByRole("button", { name: "Unlink 2FA" });
  await expect(unlink).toBeVisible();

  const account = await (await page.request.get(api + "account")).json();
  const logout = await page.request.post(api + "auth/customer/logout", {
    headers: { Origin: origin, "X-Relay-CSRF": account.data.csrf_token },
  });
  expect(logout.status()).toBe(200);
  await page.goto(origin + "/docs");
  await page.getByRole("link", { name: "Create key", exact: true }).click();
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
  expect((await page.request.get(api + "account")).status()).toBe(200);

  await page.goto(origin + "/app/profile#security");
  await unlink.click();
  const disable = page.getByRole("dialog", { name: "Unlink 2FA" });
  const confirmUnlink = disable.getByRole("button", { name: "Unlink", exact: true });
  await expect(confirmUnlink).toBeDisabled();
  // Choose the next accepted time step after the one consumed at enrollment.
  await disable.getByLabel("Authenticator code", { exact: true })
    .fill(codeAt(secret, Math.floor(Date.now() / 30000) + 1));
  await confirmUnlink.click();
  await expect(configure).toBeVisible();
}
