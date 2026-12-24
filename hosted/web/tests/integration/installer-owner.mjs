import { chromium, expect, request } from "@playwright/test";
import { createHash, X509Certificate } from "node:crypto";
import { readFixture, fixtureOrigin, writeFixture } from "../../../test-support/files.mjs";
import { virtualOwnerKey } from "./owner-session.mjs";

const [rawOrigin, file, certFile, output] = process.argv.slice(2);
const ciHostname = process.env.GITHUB_ACTIONS === "true"
  && /^https:\/\/(relay-ci|relay-native-ci)\.test$/.test(rawOrigin);
const origin = ciHostname ? rawOrigin : fixtureOrigin(rawOrigin, { secure: true });
const certPem = readFixture(certFile);
const key = new X509Certificate(certPem).publicKey.export({ type: "spki", format: "der" });
const pin = createHash("sha256").update(key).digest("base64");
const browser = await chromium.launch({
  executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH,
  args: [`--ignore-certificate-errors-spki-list=${pin}`],
});
const path = `${origin}/api/hosted/v1/auth/admin/sign-in/first-owner`;
const setupPage = `${origin}/admin/login?setup=owner`;
const token = readFixture(file);
if (!/^[a-f0-9]{64}$/.test(token)) throw new Error("Invalid installer authorization fixture");
const link = `${setupPage}#owner-setup=${token}`;
try {
  const page = await browser.newPage();
  await virtualOwnerKey(page);
  // Cancel one native prompt; retry must use the outstanding challenge, not spend the link again.
  await page.addInitScript(() => {
    const create = navigator.credentials.create.bind(navigator.credentials);
    let first = true;
    navigator.credentials.create = options => {
      if (!first) return create(options);
      first = false;
      return Promise.reject(new DOMException("Cancelled fixture prompt", "NotAllowedError"));
    };
  });
  let signInPrompts = 0, starts = 0;
  page.on("request", request => {
    if (request.url().endsWith("/sign-in/options")) signInPrompts++;
    if (request.url().endsWith("/setup/start")) starts++;
  });
  let proof;
  await page.route(path, async route => {
    proof = (await route.request().allHeaders()).cookie;
    if (!proof?.startsWith("__Host-relay_first_owner=")) throw new Error("Missing installer cookie");
    await route.continue();
  });
  const anonymous = await request.newContext({ ignoreHTTPSErrors: true }); // Dedicated loopback fixture.
  const bare = await anonymous.post(path, { headers: { Origin: origin } });
  expect(bare.status()).toBe(401);
  const start = `${origin}/api/hosted/v1/setup/start`;
  const foreignStart = await anonymous.post(start, {
    headers: { Origin: "https://other.example", Authorization: `Bearer ${token}` }, data: {},
  });
  expect(foreignStart.status()).toBe(403);
  await page.goto(setupPage);
  await expect(page.getByRole("link", { name: "Sign in to admin" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Create passkey" })).toHaveCount(0);
  expect(starts).toBe(0);
  await page.goto(link);
  await expect(page).toHaveURL(setupPage);
  await expect(page.getByLabel("Local setup code")).toHaveCount(0);
  expect(starts).toBe(0);
  await page.getByRole("button", { name: "Create passkey" }).click();
  await expect(page.getByRole("alert")).toHaveText("The passkey wasn't confirmed. Try again.");
  const reused = await anonymous.post(start, {
    headers: { Origin: origin, Authorization: `Bearer ${token}` }, data: {},
  });
  expect(reused.status()).toBe(403);
  await page.getByRole("button", { name: "Create passkey" }).click();
  const exchange = page.waitForResponse(path);
  await page.getByRole("button", { name: "Verify passkey" }).click();
  expect((await exchange).status()).toBe(200);
  await expect(page).toHaveURL(`${origin}/admin/overview`);
  expect(signInPrompts).toBe(0);
  expect(starts).toBe(1);
  const cookies = await page.context().cookies();
  expect(cookies.map(({ name }) => name)).toContain("__Host-relay_admin");
  expect(cookies.map(({ name }) => name)).not.toContain("__Host-relay_first_owner");
  const replay = await anonymous.post(path, { headers: { Origin: origin, Cookie: proof } });
  expect(replay.status()).toBe(401);
  const foreign = await anonymous.post(path, { headers: { Origin: "https://other.example", Cookie: proof } });
  expect(foreign.status()).toBe(403);
  const stale = await browser.newPage();
  await stale.goto(link);
  await expect(stale).toHaveURL(setupPage);
  await stale.getByRole("button", { name: "Create passkey" }).click();
  await expect(stale.getByRole("alert")).toContainText("This link expired or was used.");
  await expect(stale.getByRole("link", { name: "Sign in to admin" })).toBeVisible();
  await stale.close();
  if (output) {
    const session = cookies.find(({ name }) => name === "__Host-relay_admin");
    expect(session.httpOnly && session.secure && session.sameSite === "Strict").toBe(true);
    expect(session.value).toMatch(/^[0-9a-f]{64}$/);
    const hostname = new URL(origin).hostname;
    writeFixture(output, "owner.cookies",
      `# Netscape HTTP Cookie File\n${hostname}\tFALSE\t/\tTRUE\t0\t${session.name}\t${session.value}\n`);
  }
  await anonymous.dispose();
} finally {
  await browser.close();
}
