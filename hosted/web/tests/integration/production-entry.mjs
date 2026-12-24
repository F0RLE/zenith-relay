// Called only by the disposable PostgreSQL bootstrap test with the built site.
import { join } from "node:path";
import { chromium, expect } from "@playwright/test";
import { checkOwnerSessionActivity } from "./owner-session-activity.mjs";

const origin = process.argv[2];
if (!/^http:\/\/localhost:\d+$/.test(origin)) throw new Error("Expected the isolated test origin");
const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
try {
  const page = await browser.newPage({ colorScheme: "dark" });
  const config = "/api/hosted/v1/public/config";
  const activity = "/api/hosted/v1/public/activity";
  const meta = { api_version: "1", request_id: "aec1d95e-748c-4c09-9d76-844ed9471235" };
  const errors = [], external = [];
  let activityReads = 0;
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", r => {
    if (new URL(r.url()).origin !== origin) external.push(r.url());
    if (r.url() === origin + activity) activityReads++;
  });
  const response = page.waitForResponse(r => r.url() === origin + config);
  const publicModels = origin + "/api/hosted/v1/public/models";
  const pricesResponse = page.waitForResponse(publicModels);
  await page.goto(origin);
  const publicConfig = await response;
  expect(publicConfig.status()).toBe(200);
  const logoUrl = (await publicConfig.json()).data.logo_url;
  expect(logoUrl).toMatch(/^\/api\/hosted\/v1\/public\/logo\?v=[0-9a-f]{64}$/);
  await expect(page.locator(".landing-header .landing-brand")).toHaveText("Fixture Site");
  const logo = page.locator(".landing-header .landing-brand img");
  await expect(logo).toHaveAttribute("src", logoUrl);
  await expect.poll(() => logo.evaluate(image => image.naturalWidth)).toBe(512);
  await expect(page.locator('link[rel="icon"][type="image/png"]')).toHaveAttribute("href", logoUrl);
  await expect(page.locator(".weave-labels strong")).toHaveText("Fixture Site");
  await expect(page.locator(".landing-start")).toHaveCount(0);
  await expect(page.locator("a[href^='/admin']")).toHaveCount(0);
  await expect(page).toHaveTitle("Fixture Site");
  const main = page.getByRole("main");
  expect((await (await pricesResponse).json()).data.items).toEqual([]);
  await expect(main.getByRole("heading", { level: 2 })).toHaveText(["Ways to connect"]);
  const pricing = main.getByRole("region", { name: "Pricing" });
  await expect(pricing).toHaveCount(0);
  await expect(main.getByRole("link", { name: "Models & pricing" })).toHaveCount(0);
  const connection = main.getByRole("region", { name: "Ways to connect" });
  await expect(connection.getByRole("tab", { name: "SDK", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(connection.getByRole("tab", { name: "cURL", exact: true })).toHaveAttribute("aria-selected", "true");
  await expect(connection.locator(".landing-connection-inner").getByRole("link")).toHaveCount(0);
  await expect(connection.getByRole("tabpanel", { name: "SDK", exact: true }).getByRole("tab")).toHaveText(["cURL", "Node.js", "Python"]);
  const footer = page.getByRole("contentinfo");
  await expect(footer.getByRole("heading")).toHaveCount(0);
  await expect(footer.getByRole("link")).toHaveText(["Documentation", "Policies and support", "Back to top"]);
  await expect(footer.getByRole("link", { name: "Documentation", exact: true })).toHaveAttribute("href", "/docs");
  await expect(footer.getByRole("link", { name: "Policies and support" })).toHaveAttribute("href", "/legal");
  await page.evaluate(() => document.fonts.ready);
  const initialViewport = page.viewportSize();
  const viewports = [[2553, 1354], [1440, 900], [390, 844], [320, 568]];
  const landingHeaders = new Map();
  for (const [width, height] of viewports) {
    await page.setViewportSize({ width, height });
    const header = await page.locator(".landing-header").boundingBox();
    landingHeaders.set(width, header);
    const hero = await page.locator(".landing-hero").boundingBox();
    const top = await page.locator("#top").boundingBox();
    const connectionBox = await connection.boundingBox();
    const footerBox = await footer.boundingBox();
    for (const frame of [header, connectionBox, footerBox]) {
      expect(frame.x).toBeCloseTo(hero.x);
      expect(frame.width).toBeCloseTo(hero.width);
    }
    expect(header.y).toBeCloseTo(0);
    expect(top.y).toBeCloseTo(header.y + header.height);
    expect(hero.y).toBeGreaterThanOrEqual(top.y);
    expect(connectionBox.y).toBeCloseTo(top.y + top.height);
    expect(footerBox.y).toBeGreaterThanOrEqual(connectionBox.y);
    expect(footerBox.y + footerBox.height).toBeLessThanOrEqual(connectionBox.y + connectionBox.height);
    expect(footerBox.y + footerBox.height).toBeGreaterThan(height);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
    if (width === 2553) {
      expect(hero.width).toBe(1328);
      expect(hero.height).toBeLessThanOrEqual(800);
      expect(hero.y - header.height).toBeCloseTo(32);
      expect(top.height).toBeLessThan(height - header.height);
    } else {
      expect(connectionBox.height).toBeGreaterThanOrEqual(height - header.height);
      if (width > 700) expect(top.height).toBeGreaterThanOrEqual(height - header.height);
    }
  }
  await page.setViewportSize(initialViewport);
  await page.goto(origin + "/#connection");
  await expect(connection.getByRole("heading")).toBeInViewport();
  await expect(footer).toBeInViewport({ ratio: .99 });
  await page.keyboard.press("End");
  await expect(footer).toBeInViewport({ ratio: .99 });
  await expect(page.locator(".landing-header")).toBeInViewport({ ratio: 1 });
  await footer.getByRole("link", { name: /Back to top$/ }).click();
  await expect(page.getByRole("heading", { level: 1 })).toBeInViewport();

  await page.route(publicModels, route => route.fulfill({
    status: 503, json: { error: { code: "unavailable" } },
  }), { times: 1 });
  await page.reload();
  await expect(pricing.getByRole("alert")).toHaveText("Couldn’t load prices.");
  await expect(pricing.getByRole("status")).toHaveCount(0);
  const retriedPrices = page.waitForResponse(publicModels);
  await pricing.getByRole("button", { name: "Retry" }).click();
  expect((await (await retriedPrices).json()).data.items).toEqual([]);
  await expect(pricing).toHaveCount(0);
  await expect(main.getByRole("link", { name: "Models & pricing" })).toHaveCount(0);

  await page.goto(origin + "/docs");
  await expect(page).toHaveURL(origin + "/docs");
  await expect(page.getByRole("heading", { name: "Quick start", exact: true })).toBeVisible();
  await expect(page.locator(".docs-request code")).toContainText(`${origin}/v1/models`);
  await expect(page.getByRole("link", { name: "Open API keys", exact: true })).toHaveCount(0);
  const withOriginal = async route => {
    const upstream = await route.fetch();
    const body = await upstream.json();
    body.data.policy_links.support = "https://docs.example.org/support";
    body.data.policy_links.privacy = "https://docs.example.org/privacy";
    await route.fulfill({ json: body });
  };
  await page.route(origin + config, withOriginal, { times: 2 });
  await page.getByRole("link", { name: "Policies and support" }).click();
  await expect(page).toHaveURL(origin + "/legal");
  await expect(page.getByRole("link", { name: "Terms of service" })).toHaveAttribute("href", "https://docs.example.org/terms");
  await expect(page.getByRole("link", { name: "Contact support" })).toHaveAttribute("href", "https://docs.example.org/support");
  const privacy = page.getByRole("link", { name: "Privacy policy" });
  await expect(privacy).toHaveAttribute("href", "/legal?document=privacy");
  await privacy.click();
  await expect(page).toHaveURL(origin + "/legal?document=privacy");
  await expect(page.getByRole("article").locator(".legal-text")).toHaveText("First line.\nSecond line.");
  const original = page.getByRole("link", { name: "Open original" });
  await expect(original).toHaveAttribute("href", "https://docs.example.org/privacy");
  await page.reload();
  await expect(page.getByRole("article").locator(".legal-text")).toBeVisible();
  await expect(original).toHaveCount(0);
  await page.getByRole("article").getByRole("link", { name: "Policies and support" }).click();
  await expect(page.getByRole("link", { name: "Terms of service" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Contact support" })).toHaveCount(0);
  await page.route(origin + config, async route => {
    const upstream = await route.fetch();
    const body = await upstream.json();
    delete body.data.policy_links;
    delete body.data.policy_documents;
    await route.fulfill({ json: body });
  }, { times: 1 });
  await page.reload();
  await expect(page.getByText("The operator has not published policies or a support contact yet.")).toBeVisible();
  expect(await page.context().cookies()).toEqual([]);
  expect((await page.request.post(origin + "/api/hosted/v1/auth/customer/local")).status()).toBe(404);
  for (const path of ["/app/overview", "/app/keys", "/login"]) {
    await page.goto(origin + path);
    await expect(page).toHaveURL(origin + "/");
    await expect(page.locator(".landing-hero")).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveCount(0);
  }
  for (const path of ["/admin", "/admin/overview"]) {
    await page.goto(origin + path);
    await expect(page).toHaveURL(origin + "/admin/login");
    await expect(page.getByRole("button", { name: "Sign in with a passkey" })).toBeVisible();
  }
  const entryHeader = page.locator(".hosted-entry-header");
  const language = entryHeader.getByRole("combobox");
  const menu = page.locator(".language-menu");
  const ownerSignIn = page.getByRole("region", { name: "Owner sign-in", exact: true });
  const ownerTitle = ownerSignIn.getByRole("heading", { name: "Owner sign-in", level: 1 });
  const signIn = ownerSignIn.getByRole("button", { name: "Sign in with a passkey", exact: true });
  await expect(ownerTitle).toHaveCSS("text-align", "center");
  await expect(ownerSignIn.locator("p")).toHaveCount(0);
  await expect(entryHeader.locator(".landing-brand")).toHaveText("Fixture Site");
  for (const [width, height] of viewports) {
    await page.setViewportSize({ width, height });
    const header = landingHeaders.get(width);
    expect(await entryHeader.boundingBox()).toEqual(header);
    const panel = await ownerSignIn.boundingBox();
    await expect(ownerTitle).toBeInViewport({ ratio: 1 });
    const heading = await ownerTitle.boundingBox();
    const action = await signIn.boundingBox();
    expect(heading.height).toBeGreaterThan(24);
    expect(heading.y + heading.height).toBeLessThan(action.y);
    expect(panel.x + panel.width / 2).toBeCloseTo(width / 2);
    expect(panel.y + panel.height / 2).toBeCloseTo((header.y + header.height + height) / 2);
    expect(await page.evaluate(() => document.documentElement.scrollHeight)).toBe(height);
    await expect(language).toHaveText("EN");
    await language.press("Enter");
    await expect(menu).toBeVisible();
    const box = await menu.boundingBox();
    const anchor = await language.boundingBox();
    expect(box.y).toBeGreaterThanOrEqual(anchor.y + anchor.height);
    expect(box.x).toBeGreaterThanOrEqual(8);
    expect(box.x + box.width).toBeLessThanOrEqual(width - 7);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
    await page.keyboard.press("Tab");
    await expect(entryHeader.locator("[data-theme-toggle]")).toBeFocused();
    await expect(menu).toHaveCount(0);
    await page.keyboard.press("Tab");
    await expect(signIn).toBeFocused();
  }
  await language.press("Home");
  await page.keyboard.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  const shots = process.env.RELAY_TEST_OWNER_SCREENSHOT_DIR;
  if (shots) await page.emulateMedia({ colorScheme: "light" });
  await page.reload();
  await expect(language).toHaveText("RU");
  if (shots) {
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", "light");
    await page.screenshot({ path: join(shots, "owner-sign-in-320.png"), animations: "disabled" });
    await language.click();
    await page.mouse.move(0, 0);
    await page.screenshot({ path: join(shots, "owner-entry-header-320.png"), animations: "disabled" });
    await page.setViewportSize({ width: 2553, height: 1354 });
    await page.emulateMedia({ colorScheme: "dark" });
    await page.reload();
    await expect(language).toHaveText("RU");
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", "dark");
    await page.screenshot({ path: join(shots, "owner-entry-header-wide.png"), animations: "disabled" });
  }
  await language.press("Enter");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await page.setViewportSize({ width: 320, height: 240 });
  await page.route(origin + "/api/hosted/v1/auth/admin/identity/finish", route => route.fulfill({
    json: { data: { destination: "/admin/overview", second_factor_required: true }, meta },
  }), { times: 1 });
  await page.route(origin + "/api/hosted/v1/auth/admin/second-factor/verify", route => route.fulfill({
    status: 400, json: { error: { code: "owner_totp_invalid" } },
  }), { times: 1 });
  await page.goto(origin + "/admin/login?identity=finish");
  const code = ownerSignIn.getByLabel("Authenticator code", { exact: true });
  await expect(code).toBeFocused();
  await code.fill("000000");
  await ownerSignIn.getByRole("button", { name: "Verify and sign in" }).click();
  await expect(ownerSignIn.getByRole("alert")).toHaveText("That code didn’t work. Try a new code.");
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  await page.evaluate(() => window.scrollTo(0, 0));
  await expect(ownerSignIn.getByText("Enter an unused code from your authenticator app.")).toBeInViewport({ ratio: 1 });
  await code.press("Tab");
  const back = ownerSignIn.getByRole("button", { name: "Back to sign-in" });
  await expect(back).toBeFocused();
  await expect(back).toBeInViewport({ ratio: 1 });

  await page.setViewportSize(initialViewport);
  for (const reply of [
    { status: 503 }, { contentType: "text/html", body: "<html></html>" },
    { json: { data: {}, meta: { api_version: "2" } } },
  ]) {
    await page.route(origin + config, route => route.fulfill(reply), { times: 1 });
    await page.goto(origin);
    await expect(page.getByRole("heading", { name: "Could not load the data. Refresh the page later.", exact: true })).toBeVisible();
    await expect(page.locator(".hosted-entry-header .landing-brand strong")).toHaveText("API");
    await expect(page.locator(".landing-home, .relay-shell")).toHaveCount(0);
  }
  expect(activityReads).toBe(0);

  await page.route(origin + config, async route => {
    const upstream = await route.fetch();
    const body = await upstream.json();
    body.data.landing_activity = true;
    await route.fulfill({ json: body });
  });
  let sample = "low";
  await page.route(origin + activity, route => route.fulfill(sample === "unavailable"
    ? { status: 503, json: {} } : { json: { data: { level: sample }, meta } }));
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.clock.install();
  await page.goto(origin);
  const diagram = page.locator(".request-weave");
  const strokes = diagram.locator('.weave-request[data-active="true"]');
  await expect(strokes).toHaveCount(3);
  for (const [next, count] of [["medium", 6], ["high", 9], ["unavailable", 0], ["low", 3]]) {
    sample = next;
    await page.clock.fastForward(16_000);
    await expect(strokes).toHaveCount(count);
  }
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(diagram).toHaveAttribute("data-motion", "paused");
  await expect(strokes).toHaveCount(0);
  const pausedReads = activityReads;
  await page.clock.fastForward(60_000);
  expect(activityReads).toBe(pausedReads);
  expect(errors).toEqual([]);
  expect(external).toEqual([]);
  const owner = await browser.newPage({ colorScheme: "dark", reducedMotion: "reduce" });
  await checkOwnerSessionActivity(owner, origin, shots);
} finally {
  await browser.close();
}
