import { expect } from "@playwright/test";
import { createHmac } from "node:crypto";
import { join } from "node:path";
import { fixtureExists, writeFixture } from "../../../test-support/files.mjs";
import { ownerAssertion, signInOwner } from "./owner-session.mjs";

const admin = "__Host-relay_admin";
const attempt = "__Host-relay_admin_attempt";
const stepMs = 30_000;
const stepNow = () => Math.floor(Date.now() / stepMs);

// An independent authenticator for disposable enrollment secrets.
function codeAt(secret, step) {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  if (!/^[A-Z2-7]{32}$/.test(secret)) throw new Error("Invalid fixture authenticator");
  const bits = Array.from(secret, c => alphabet.indexOf(c).toString(2).padStart(5, "0")).join("");
  const key = Buffer.from(bits.match(/.{8}/g).map(byte => Number.parseInt(byte, 2)));
  const time = Buffer.alloc(8);
  time.writeBigUInt64BE(BigInt(step));
  const mac = createHmac("sha1", key).update(time).digest();
  key.fill(0);
  return ((mac.readUInt32BE(mac[19] & 15) & 0x7fff_ffff) % 1_000_000).toString().padStart(6, "0");
}

export async function fresh(secret, previous = -1) {
  let step;
  await expect.poll(() => {
    const now = Date.now(), current = Math.floor(now / stepMs);
    // Leave time for automation to submit a code from the preceding step.
    step = Math.max(previous + 1, current - (now % stepMs < stepMs - 4000 ? 1 : 0));
    return step <= current + 1;
  }, { timeout: 38_000 }).toBe(true);
  return { code: codeAt(secret, step), step };
}

export function incorrect(secret) {
  const step = stepNow();
  const codes = new Set([-2, -1, 0, 1, 2].map(i => codeAt(secret, step + i)));
  let n = 0;
  while (codes.has(n.toString().padStart(6, "0"))) n++;
  return n.toString().padStart(6, "0");
}

export async function checkOwnerTotp({ browser, origin, page, exchange }) {
  const api = origin + "/api/hosted/v1/";
  const overview = origin + "/admin/overview";
  const login = origin + "/admin/login";
  const second = "auth/admin/second-factor/verify";
  const passkeyVerify = "auth/admin/sign-in/verify";
  const request = page.context().request;
  const http = { Origin: origin };
  const post = (path, data = {}, jar = request, headers = http) => jar.post(api + path, { data, headers });
  const wait = name => expect.poll(() => fixtureExists(exchange, name), { timeout: 20_000 }).toBe(true);
  const cookie = async (context, name) => (await context.cookies(origin)).find(c => c.name === name);
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  const save = async (locator, suffix, mask = []) => {
    if (shots) await locator.screenshot({ path: join(shots, `owner-totp-${suffix}.png`), mask });
  };
  const readCsrf = async () => (await (await request.get(api + "admin/overview")).json()).data.csrf_token;
  const hasOwner = async (jar = request) => (await jar.get(api + "admin/overview")).status() === 200;
  const pathsFit = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
  const panel = page.locator("#security .profile-security-factor");
  const enrollmentDialog = page.locator("dialog.owner-factor-dialog");
  const codeInput = () => page.getByLabel("Authenticator code", { exact: true });

  async function openSettings() {
    await page.goto(origin + "/admin/profile");
    await expect(panel).toBeVisible();
  }
  async function beginUi(status = 200) {
    const response = page.waitForResponse(r => r.url() === api + passkeyVerify);
    await page.getByRole("button", { name: "Sign in with a passkey" }).click();
    const reply = await response;
    expect(reply.status()).toBe(status);
    const setsOwner = (await reply.headersArray()).some(h =>
      h.name.toLowerCase() === "set-cookie" && h.value.startsWith(admin + "="));
    expect(setsOwner).toBe(false);
    if (status !== 200) return;
    expect((await reply.json()).data).toEqual({ second_factor_required: true });
    await expect(codeInput()).toBeFocused();
    expect(await hasOwner()).toBe(false);
  }
  async function beginHttp() {
    const options = await post("auth/admin/sign-in/options");
    expect(options.status()).toBe(200);
    const before = await cookie(page.context(), attempt);
    const proof = await ownerAssertion(page, (await options.json()).data);
    const verified = await post(passkeyVerify, proof);
    expect(verified.status()).toBe(200);
    expect((await verified.json()).data).toEqual({ second_factor_required: true });
    const after = await cookie(page.context(), attempt);
    expect(!!before && !!after && before.value !== after.value).toBe(true);
  }
  async function submitCode(code, status = 200) {
    const response = page.waitForResponse(r => r.url() === api + second);
    await codeInput().fill(code);
    await page.getByRole("button", { name: "Verify and sign in" }).click();
    expect((await response).status()).toBe(status);
    if (status === 200) await expect(page).toHaveURL(overview);
  }

  async function checkRecentVerification(secret, loginCode) {
    const path = "admin/payment-methods";
    const dialog = page.getByRole("dialog", { name: "Confirm identity" });
    const confirm = page.getByRole("button", { name: "Confirm publication" });
    const verifyPath = id => `admin/payments/confirmations/${id}/verify`;
    const csrf = { ...http, "X-Relay-CSRF": await readCsrf() };
    let signIns = 0;
    const countSignIn = r => { if (r.url() === api + passkeyVerify) signIns++; };
    page.on("request", countSignIn);
    try {
      await page.goto(origin + "/admin/payment-methods");
      const prepare = async method => {
        await page.getByRole("button", { name: "Check draft" }).click();
        await page.getByRole("button", { name: "Publish", exact: true }).click();
        const started = page.waitForResponse(r => r.url() === api + path + "/options");
        await confirm.click();
        const response = await started;
        expect(response.status()).toBe(200);
        const options = (await response.json()).data;
        expect(options.method).toBe(method);
        return options.confirmation_id;
      };
      const published = () => expect(page.locator(".payment-builder").getByText("Checkout updated.")).toBeVisible();
      for (let i = 0; i < 2; i++) {
        const id = await prepare("recent_verification");
        await published();
        await expect(dialog).toHaveCount(0);
        expect((await post(verifyPath(id), {}, request, csrf)).status()).toBe(409);
      }

      writeFixture(exchange, "recent-approval-checked");
      await wait("recent-approval-aged");
      const id = await prepare("totp");
      const field = dialog.getByLabel("Authenticator code", { exact: true });
      const submit = dialog.getByRole("button", { name: "Verify code" });
      await expect(field).toBeFocused();
      await expect(submit).toBeDisabled();
      expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
      expect(await pathsFit()).toBe(true);
      const before = (await (await request.get(api + path)).json()).data.revision;
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      await expect(confirm).toBeEnabled();
      expect((await (await request.get(api + path)).json()).data.revision).toBe(before);

      const again = page.waitForResponse(r => r.url() === api + path + "/options");
      await confirm.click();
      const options = (await (await again).json()).data;
      expect(options.method).toBe("totp");
      expect(options.confirmation_id).not.toBe(id);
      expect((await post(verifyPath(options.confirmation_id), { code: loginCode.code }, request, csrf)).status()).toBe(400);
      await field.fill(incorrect(secret));
      await submit.click();
      await expect(dialog.getByRole("alert")).toBeVisible();
      await expect(field).toHaveValue("");
      await expect(field).toBeFocused();
      const verified = await fresh(secret, loginCode.step);
      await field.fill(verified.code);
      await submit.click();
      await published();
      await expect(dialog).toHaveCount(0);
      await prepare("recent_verification");
      await published();
      expect(signIns).toBe(0);
      return verified.step;
    } finally { page.off("request", countSignIn); }
  }

  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await page.goto(login);
  await signInOwner(page, origin);
  await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", "light");
  const other = await browser.newContext();
  try {
    await other.addCookies(await page.context().cookies(origin));
    expect(await hasOwner(other.request)).toBe(true);
    await openSettings();
    const enable = panel.getByRole("button", { name: "Set up", exact: true });
    await expect(panel).toHaveAttribute("data-enabled", "false");
    const csrf = await readCsrf();
    expect((await post("admin/totp/options", { action: "enable" })).status()).toBe(403);
    const mutation = { ...http, "X-Relay-CSRF": csrf };
    const draft = page.waitForResponse(r => r.url() === api + "admin/totp/options");
    await enable.click();
    const prepared = await draft;
    expect(await prepared.headerValue("cache-control")).toBe("no-store");
    const enrollment = (await prepared.json()).data.enrollment_id;
    const qr = enrollmentDialog.getByRole("img", { name: "QR code for your authenticator app" });
    await expect(qr).toBeVisible();
    await expect(codeInput()).toHaveCount(0);
    expect(await pathsFit()).toBe(true);
    await page.keyboard.press("Escape");
    await expect(enable).toBeFocused();
    await expect(panel.locator("code")).toHaveCount(0);
    expect((await post(`admin/totp/${enrollment}`, { new_code: "000000" }, request, mutation)).status()).toBe(409);

    await enable.click();
    await expect(qr).toBeInViewport();
    await save(enrollmentDialog, "setup-light", [qr]);
    await enrollmentDialog.getByRole("button", { name: "Manual key" }).click();
    const first = await enrollmentDialog.locator("code").textContent();
    await enrollmentDialog.getByRole("button", { name: "Continue", exact: true }).click();
    await expect(codeInput()).toBeFocused();
    const initial = await fresh(first);
    await codeInput().fill(initial.code);
    await enrollmentDialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page).toHaveURL(login + "?security=changed");
    expect(await hasOwner(other.request)).toBe(false);
    expect((await other.request.get(api + "admin/totp")).status()).toBe(401);
    writeFixture(exchange, "totp-enabled");

    await wait("totp-key-missing");
    await beginUi(503);
    expect(await hasOwner()).toBe(false);
    writeFixture(exchange, "totp-key-denied");
    await wait("totp-key-restored");
    await page.setViewportSize({ width: 320, height: 740 });
    await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
    await page.reload();
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", "dark");
    expect((await post(second, { code: initial.code }, other.request)).status()).toBe(409);

    await beginUi();
    expect(await pathsFit()).toBe(true);
    expect((await other.request.get(api + "admin/totp")).status()).toBe(401);
    expect((await post(second, { code: initial.code }, request, { Origin: "https://elsewhere.example" })).status()).toBe(403);
    await page.getByRole("button", { name: "Back to sign-in" }).click();
    await expect(page.getByRole("button", { name: "Sign in with a passkey" })).toBeFocused();
    expect((await post(second, { code: initial.code })).status()).toBe(409);
    await beginUi();
    await submitCode(incorrect(first), 400);
    await expect(page.getByRole("alert")).toHaveText("That code didn’t work. Try a new code.");
    await save(page.locator(".owner-login-panel"), "login-dark");

    const firstAttempt = await cookie(page.context(), attempt);
    expect(!!firstAttempt && firstAttempt.secure && firstAttempt.httpOnly && firstAttempt.sameSite === "Strict").toBe(true);
    await page.context().clearCookies({ name: attempt });
    await beginHttp();
    await other.addCookies([await cookie(page.context(), attempt)]);
    await page.context().addCookies([firstAttempt]);
    expect(await hasOwner(other.request)).toBe(false);
    const accepted = await fresh(first, initial.step);
    const racing = await Promise.all([
      post(second, { code: accepted.code }),
      post(second, { code: accepted.code }, other.request),
    ]);
    expect(racing.map(r => r.status()).sort()).toEqual([200, 400]);
    expect(Number(await hasOwner()) + Number(await hasOwner(other.request))).toBe(1);

    // Changing a challenge cannot reset either code-check budget.
    await beginHttp();
    const wrong = { code: incorrect(first) };
    for (const status of [400, 400, 400, 400, 429, 409]) expect((await post(second, wrong)).status()).toBe(status);
    await beginHttp();
    for (const status of [400, 400, 429]) expect((await post(second, wrong)).status()).toBe(status);
    writeFixture(exchange, "totp-rate-check");
    await wait("totp-rate-restarted");
    await page.goto(login);
    await beginUi();
    const freshAfterRace = await fresh(first, accepted.step);
    await submitCode(freshAfterRace.code, 429);
    await expect(page.getByRole("alert")).toContainText("Too many code checks");
    writeFixture(exchange, "totp-rate-denied");
    await wait("totp-rate-reset");
    await beginUi();
    const nextLogin = await fresh(first, accepted.step);
    await submitCode(nextLogin.code);
    const lastApproval = await checkRecentVerification(first, nextLogin);

    await page.setViewportSize({ width: 1024, height: 768 });
    await page.emulateMedia({ colorScheme: "light" });
    await page.reload();
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", "light");
    await openSettings();
    const state = (await (await request.get(api + "admin/totp")).json()).data;
    expect(state).toEqual({ available: true, enabled: true });
    await expect(panel.locator("code")).toHaveCount(0);
    await beginHttp();
    await other.addCookies([await cookie(page.context(), attempt)]);
    await page.context().clearCookies({ name: attempt });
    await panel.getByRole("button", { name: "Manage", exact: true }).click();
    await enrollmentDialog.getByRole("button", { name: "Replace app" }).click();
    await expect(qr).toBeVisible();
    await enrollmentDialog.getByRole("button", { name: "Manual key" }).click();
    const replacement = await enrollmentDialog.locator("code").textContent();
    expect(first !== replacement).toBe(true);
    const oldCode = await fresh(first, lastApproval);
    const newer = await fresh(replacement);
    await enrollmentDialog.getByRole("button", { name: "Continue", exact: true }).click();
    await page.getByLabel("Code from current app").fill(oldCode.code);
    await page.getByLabel("Code from new app").fill(newer.code);
    await enrollmentDialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page).toHaveURL(login + "?security=changed");
    expect((await post(second, { code: oldCode.code }, other.request)).status()).toBe(409);
    expect(await hasOwner(other.request)).toBe(false);
    await beginUi();
    const newLogin = await fresh(replacement, newer.step);
    await submitCode(newLogin.code);

    await openSettings();
    await panel.getByRole("button", { name: "Manage", exact: true }).click();
    const disable = enrollmentDialog.getByRole("button", { name: "Turn off 2FA" });
    await disable.click();
    await expect(page.getByLabel("Code from current app")).toBeFocused();
    await expect(disable).toBeDisabled();
    const final = await fresh(replacement, newLogin.step);
    await page.getByLabel("Code from current app").fill(final.code);
    await disable.click();
    await expect(page).toHaveURL(login + "?security=changed");
    await signInOwner(page, origin);
    await openSettings();
    await expect(panel).toHaveAttribute("data-enabled", "false");
    await expect(panel.locator("code")).toHaveCount(0);
    expect(await pathsFit()).toBe(true);
  } finally {
    await other.close();
  }
}
