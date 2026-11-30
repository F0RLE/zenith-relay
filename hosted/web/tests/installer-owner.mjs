import { chromium, expect, request } from "@playwright/test";
import { createHash, X509Certificate } from "node:crypto";
import { readFixture, fixtureOrigin, writeFixture } from "../../test-support/files.mjs";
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
try {
  const page = await browser.newPage();
  await virtualOwnerKey(page);
  let signInPrompts = 0;
  page.on("request", request => {
    if (request.url().endsWith("/sign-in/options")) signInPrompts++;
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
  await page.goto(`${origin}/setup/owner`);
  await page.getByLabel("Local setup code").fill(readFixture(file));
  await page.getByRole("button", { name: "Create passkey" }).click();
  const exchange = page.waitForResponse(path);
  await page.getByRole("button", { name: "Verify passkey" }).click();
  expect((await exchange).status()).toBe(200);
  await expect(page).toHaveURL(`${origin}/admin/overview`);
  expect(signInPrompts).toBe(0);
  const cookies = await page.context().cookies();
  expect(cookies.map(({ name }) => name)).toContain("__Host-relay_admin");
  expect(cookies.map(({ name }) => name)).not.toContain("__Host-relay_first_owner");
  const replay = await anonymous.post(path, { headers: { Origin: origin, Cookie: proof } });
  expect(replay.status()).toBe(401);
  const foreign = await anonymous.post(path, { headers: { Origin: "https://other.example", Cookie: proof } });
  expect(foreign.status()).toBe(403);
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
