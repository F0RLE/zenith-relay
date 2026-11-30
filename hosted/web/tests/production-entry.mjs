// Called only by the disposable PostgreSQL bootstrap test with the built site.
import { chromium, expect } from "@playwright/test";

const origin = process.argv[2];
if (!/^http:\/\/localhost:\d+$/.test(origin)) throw new Error("Expected the isolated test origin");
const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
try {
  const page = await browser.newPage();
  const config = "/api/hosted/v1/public/config";
  const activity = "/api/hosted/v1/public/activity";
  const errors = [], external = [];
  let activityReads = 0;
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", r => {
    if (new URL(r.url()).origin !== origin) external.push(r.url());
    if (r.url() === origin + activity) activityReads++;
  });
  const response = page.waitForResponse(r => r.url() === origin + config);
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
  await expect(page.getByText("This service is not open yet.", { exact: true })).toBeVisible();
  await expect(page.locator("a[href^='/app'], a[href^='/admin']")).toHaveCount(0);
  await expect(page).toHaveTitle("Fixture Site");
  const main = page.getByRole("main");
  await expect(main.getByRole("heading", { level: 2 })).toHaveText(["Pricing", "Ways to connect"]);
  const pricing = main.getByRole("region", { name: "Pricing" });
  await expect(pricing.getByRole("status")).toHaveText("No prices have been published yet.");
  await expect(pricing.getByRole("table")).toHaveCount(0);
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
  for (const [width, height] of [[2553, 1354], [1440, 900], [390, 844], [320, 568]]) {
    await page.setViewportSize({ width, height });
    const header = await page.locator(".landing-header").boundingBox();
    const hero = await page.locator(".landing-hero").boundingBox();
    const top = await page.locator("#top").boundingBox();
    const prices = await pricing.boundingBox();
    const connectionBox = await connection.boundingBox();
    const footerBox = await footer.boundingBox();
    for (const frame of [header, prices, connectionBox, footerBox]) {
      expect(frame.x).toBeCloseTo(hero.x);
      expect(frame.width).toBeCloseTo(hero.width);
    }
    expect(header.y).toBeCloseTo(0);
    expect(top.y).toBeCloseTo(header.y + header.height);
    expect(hero.y).toBeGreaterThanOrEqual(top.y);
    expect(prices.y).toBeCloseTo(top.y + top.height);
    expect(connectionBox.y).toBeCloseTo(prices.y + prices.height);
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
      for (const section of [top, prices, connectionBox]) {
        expect(section.height).toBeGreaterThanOrEqual(height - header.height);
      }
    }
  }
  await page.setViewportSize(initialViewport);
  await main.getByRole("link", { name: "Models & pricing" }).press("Enter");
  await expect(page).toHaveURL(origin + "/#pricing");
  await expect(pricing.getByRole("heading")).toBeInViewport();
  await page.goto(origin + "/#connection");
  await expect(connection.getByRole("heading")).toBeInViewport();
  await expect(footer).toBeInViewport({ ratio: .99 });
  await page.keyboard.press("End");
  await expect(footer).toBeInViewport({ ratio: .99 });
  await expect(page.locator(".landing-header")).toBeInViewport({ ratio: 1 });
  await footer.getByRole("link", { name: /Back to top$/ }).click();
  await expect(page.getByRole("heading", { level: 1 })).toBeInViewport();

  await page.goto(origin + "/docs");
  await expect(page).toHaveURL(origin + "/docs");
  await expect(page.getByRole("heading", { name: "Quick start", exact: true })).toBeVisible();
  await expect(page.locator(".docs-request code")).toContainText(`${origin}/v1/models`);
  await expect(page.locator("main a[href^='/app']")).toHaveCount(0);
  await page.route(origin + config, async route => {
    const upstream = await route.fetch();
    const body = await upstream.json();
    body.data.policy_links.support = "https://docs.example.org/support";
    body.data.policy_links.privacy = "https://docs.example.org/privacy";
    await route.fulfill({ json: body });
  }, { times: 1 });
  await page.getByRole("link", { name: "Policies and support" }).click();
  await expect(page).toHaveURL(origin + "/legal");
  await expect(page.getByRole("link", { name: "Terms of service" })).toHaveAttribute("href", "https://docs.example.org/terms");
  await expect(page.getByRole("link", { name: "Contact support" })).toHaveAttribute("href", "https://docs.example.org/support");
  await expect(page.getByRole("link", { name: "Privacy policy" })).toHaveAttribute("href", "https://docs.example.org/privacy");
  await page.reload();
  await expect(page.getByRole("link", { name: "Terms of service" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Contact support" })).toHaveCount(0);
  await page.route(origin + config, async route => {
    const upstream = await route.fetch();
    const body = await upstream.json();
    delete body.data.policy_links;
    await route.fulfill({ json: body });
  }, { times: 1 });
  await page.reload();
  await expect(page.getByText("The operator has not published policies or a support contact yet.")).toBeVisible();
  expect(await page.context().cookies()).toEqual([]);
  for (const path of ["/app/keys", "/login"]) {
    await page.goto(origin + path);
    await expect(page.getByRole("heading", { name: "This service is not open yet." })).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveCount(0);
  }
  for (const path of ["/admin", "/admin/overview"]) {
    await page.goto(origin + path);
    await expect(page).toHaveURL(origin + "/admin/login");
    await expect(page.getByRole("button", { name: "Sign in with a passkey" })).toBeVisible();
  }
  for (const reply of [
    { status: 503 }, { contentType: "text/html", body: "<html></html>" },
    { json: { data: {}, meta: { api_version: "2" } } },
  ]) {
    await page.route(origin + config, route => route.fulfill(reply), { times: 1 });
    await page.goto(origin);
    await expect(page.getByRole("heading", { name: "Cannot connect to the server.", exact: true })).toBeVisible();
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
  const meta = { api_version: "1", request_id: "aec1d95e-748c-4c09-9d76-844ed9471235" };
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
} finally {
  await browser.close();
}
