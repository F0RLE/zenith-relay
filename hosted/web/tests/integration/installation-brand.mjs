// Run after building. Intercept all traffic, including the synthetic installation domains.
import { chromium, expect } from "@playwright/test";
import { readFile, readdir } from "node:fs/promises";
import { extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const meta = { api_version: "1", request_id: "aec1d95e-748c-4c09-9d76-844e521adb0d" };
const types = { js: "text/javascript", css: "text/css", svg: "image/svg+xml", ttf: "font/ttf", woff2: "font/woff2", yaml: "application/yaml" };
const dist = fileURLToPath(new URL("../../dist", import.meta.url));
const manifest = JSON.parse(await readFile(resolve(dist, ".vite/manifest.json"), "utf8"));
const customerScript = "/" + manifest["src/features/public/CustomerEntry.tsx"].file;
const ownerScript = "/" + manifest["src/features/owner/OwnerEntry.tsx"].file;
const landingScript = "/" + manifest["src/features/public/CustomerLanding.tsx"].file;
const entryScripts = new Set([landingScript, ownerScript, customerScript, ...[
  "owner/security/OwnerSignIn", "setup/OwnerSetup", "public/PublicPage", "owner/customers/OwnerCustomerCabinet",
].map(key => "/" + manifest[`src/features/${key}.tsx`].file)]);
const logoPath = "/api/hosted/v1/public/logo?v=71e234ff747da31a33029708aa3ddbadc4c6eef4c530e94be0a59f87b3ce03b1";
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAADAAAAAgCAYAAABU1PscAAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsMAAA7DAcdvqGQAAADJSURBVFhH1c4xDsJADAVRjp4LciGaIIptZhKwjRPJxWtGWu9/PLZtH01hGoVpFKZRmEZhGoVpFIr21/NvvBmiUMQxFbwZolDAIRW8GaZQwDFZvJeikMQxWbyXppDAMRW8maaQwDFZvFeiEMQxWbxXphDEQVfgn4cUAvjRFfjnKYVGHBXBGz8pNOK4b/g2TKERR57huxSFJhx5hG9KFJpwbPvwRaEJR7cPXxQacPhl4z8UGtwyfFFocMvwRWEahWkUplGYRmEahWHebbGvCAQBfNwAAAAASUVORK5CYII=", "base64");
const inferenceContract = await readFile(new URL("../../../server/inference.openapi.yaml", import.meta.url), "utf8");
const assets = new Map();
for (const directory of ["assets", "fonts"]) {
  const root = resolve(dist, directory);
  for (const file of await readdir(root, { withFileTypes: true })) {
    const type = types[extname(file.name).slice(1)];
    if (file.isFile() && typeof type === "string") {
      assets.set(`/${directory}/${file.name}`, { path: resolve(root, file.name), type });
    }
  }
}
const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });

async function assertBrand(page, selector, name, logo) {
  const brand = page.locator(selector);
  await expect(brand.locator("strong")).toHaveText(name);
  await expect(page.locator('link[rel="icon"]')).toHaveCount(1);
  const icon = page.locator('link[rel="icon"][type="image/png"]');
  if (logo === "custom") {
    const mark = brand.locator("img.site-mark-image");
    await expect(mark).toHaveAttribute("src", logoPath);
    await expect(mark).toBeVisible();
    await expect.poll(() => mark.evaluate(image => image.naturalWidth)).toBe(48);
    await expect(mark).toHaveCSS("object-fit", "contain");
    await expect(icon).toHaveAttribute("href", logoPath);
  } else {
    await expect(brand.locator("svg")).toBeVisible();
    await expect(brand.locator("img")).toHaveCount(0);
    await expect(icon).toHaveCount(0);
    await expect(page.locator('link[rel="icon"][type="image/svg+xml"]')).toHaveCount(1);
  }
}

async function assertTitle(page, name) {
  await expect.poll(async () => (await page.title()).endsWith(` · ${name}`)).toBe(true);
}

async function capture(page, name) {
  const root = process.env.RELAY_TEST_BRANDING_SCREENSHOTS;
  if (root) await page.screenshot({ path: resolve(root, name + ".png"), animations: "disabled" });
}

try {
  for (const [host, name, locale, session, logo, theme, configuredName = name] of [
    ["alpha.example", "Atelier & Co Hosted", "en", "disabled", "custom", "light"],
    ["beta.example:8443", "Линия облачных вычислений и инструментов для разработчиков", "ru", "signed-in", "custom", "dark"],
    ["gamma.example", "云端服务", "zh-CN", "guest", "broken", "light"],
    ["delta.example", "Relay", "en", "signed-in", "default", "light", "Relay Hosted"],
  ]) {
    const cabinet = session !== "disabled";
    const origin = `https://${host}`;
    const external = [];
    const entries = [];
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: theme, reducedMotion: "reduce" });
    await page.addInitScript(lang => localStorage.setItem("relay-hosted-locale", lang), locale);
    await page.route("**/*", async route => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) { external.push(url.origin); return route.abort(); }
      if (entryScripts.has(url.pathname)) entries.push(url.pathname);
      if (url.pathname.endsWith("/public/config")) return route.fulfill({ json: { meta, data: {
        display_name: configuredName, registration_open: false, studio_enabled: false,
        ...(logo !== "default" && { logo_url: logoPath }),
        login_methods: cabinet ? ["4dfdd000-0f29-4bb3-8a30-e20000000001"] : [],
      } } });
      if (url.pathname === "/api/hosted/v1/public/logo") {
        return url.pathname + url.search === logoPath && logo === "custom"
          ? route.fulfill({ body: png, contentType: "image/png" })
          : route.fulfill({ status: 404 });
      }
      if (url.pathname === "/api/hosted/v1/admin/overview") {
        return route.fulfill({ json: { meta, data: { service_mode: "setup", csrf_token: "0".repeat(64), connection_methods: [],
          session_window: { idle_remaining_ms: 1_200_000, absolute_remaining_ms: 28_800_000 } } } });
      }
      if (url.pathname === "/api/hosted/v1/account") {
        if (session !== "signed-in") return route.fulfill({ status: 401, json: { error: { code: "unauthorized" } } });
        return route.fulfill({ json: { meta, data: {
          workspace_id: "4357740d-c852-4a3e-8b89-e15e26ee2feb", csrf_token: "0".repeat(64),
          wallet: { currency: "USD", precision: 6, available_micro_usd: "0", reserved_micro_usd: "0",
            inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
        } } });
      }
      if (url.pathname.endsWith("/public/models")) return route.fulfill({ json: { meta, data: { items: [{
        model: "fixture", revision: "1", effective_at_s: 1780000000,
        rates: { input: "1.000000000000", output: "2.000000000000" }, official: null,
      }] } } });
      const asset = assets.get(url.pathname);
      const html = ["/", "/docs", "/legal", "/login", "/setup/owner", "/setup/recovery", "/admin/login", "/admin/profile", "/app/profile"].includes(url.pathname);
      if (!asset && !html) return route.fulfill({ status: 404 });
      return route.fulfill({ body: await readFile(html ? resolve(dist, "index.html") : asset.path),
        contentType: html ? "text/html" : asset.type });
    });
    await page.goto(`${origin}/?client=relay`);
    await expect(page.locator("html")).toHaveAttribute("lang", locale);
    await expect(page).toHaveTitle(name);
    await assertBrand(page, ".landing-header .landing-brand", name, logo);
    await expect(page.locator("#pricing .price-heading").last()).toContainText(name);
    await expect(page.locator(".landing-footer-brand")).toHaveText(name);
    await expect(page.locator(".landing-setup-steps")).toContainText(name);
    expect(entries).toEqual([landingScript]);
    const keysLink = page.locator('#connection a[href="/app/keys"]');
    if (cabinet) await expect(keysLink).toContainText(name);
    else await expect(keysLink).toHaveCount(0);
    await expect(page.locator("#connection code:visible")).toHaveText(`${origin}/v1`);
    for (const client of ["ChatGPT", "OpenCode"]) {
      await page.getByRole("tab", { name: client, exact: true }).click();
      const snippet = page.locator("#connection code:visible");
      await expect(snippet).toContainText(`${origin}/v1`);
      await expect(snippet).toContainText(name);
      await expect(snippet).not.toContainText("relay.example");
    }
    await page.getByRole("tab", { name: "SDK", exact: true }).click();
    await expect(page.locator("#connection code:visible")).toContainText(`${origin}/v1/responses`);
    if (locale === "en" && logo === "custom") {
      await page.goto(origin);
      await assertBrand(page, ".landing-header .landing-brand", name, logo);
      await capture(page, "landing-light");
    }
    if (logo === "default") {
      // A slow first download must not hide the landing or fetch the admin UI.
      await page.goto(`${origin}/?client=relay`);
      await expect(keysLink).toBeVisible();
      entries.length = 0;
      const loading = Promise.withResolvers();
      await page.route(origin + customerScript, async route => {
        await loading.promise;
        await route.fallback();
      }, { times: 1 });
      try {
        await Promise.all([page.waitForRequest(origin + customerScript), keysLink.click()]);
        await expect(keysLink).toBeVisible();
        await expect(page).toHaveURL(`${origin}/?client=relay`);
      } finally { loading.resolve(); }
      await expect(page).toHaveURL(`${origin}/app/keys`);
      await assertBrand(page, "#hosted-sidebar .hosted-mode", name, logo);
      expect(entries).toEqual([customerScript]);
      await page.setViewportSize({ width: 320, height: 568 });
      await page.goto(origin);
      await assertBrand(page, ".landing-header .landing-brand", name, logo);
      await page.evaluate(() => document.fonts.ready);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
      expect(await page.locator(".landing-header .landing-brand strong").evaluate(label =>
        label.scrollHeight <= label.clientHeight + 1 && label.scrollWidth <= label.clientWidth + 1)).toBe(true);
      await capture(page, "default-landing-mobile");
      await page.setViewportSize({ width: 1440, height: 900 });
    }
    await page.goto(`${origin}/docs`);
    await assertBrand(page, ".landing-header .landing-brand", name, logo);
    await expect(page.locator(".landing-header .landing-brand")).toHaveText(name);
    await assertTitle(page, name);
    await expect(page.locator(".docs-article")).not.toContainText("Relay Hosted");
    await expect(page.locator(".docs-address code")).toHaveText(`${origin}/v1`);
    await expect(page.locator(".docs-request code")).toContainText(`${origin}/v1/models`);
    const create = page.locator('main a[href="/app/keys"]');
    if (cabinet) await expect(create).toBeVisible();
    else await expect(create).toHaveCount(0);
    const header = page.getByRole("banner");
    const sidebar = await page.locator(".docs-sidebar").boundingBox();
    const seam = await header.evaluate(element => {
      const inner = element.querySelector(".landing-header-inner");
      const bounds = inner.getBoundingClientRect();
      const track = parseFloat(getComputedStyle(inner).gridTemplateColumns);
      return { x: bounds.left + track, y: bounds.bottom };
    });
    expect(seam.x).toBeCloseTo(sidebar.x + sidebar.width, 1);
    expect(seam.y).toBeCloseTo(sidebar.y, 1);
    const dashboard = header.locator('a[href="/app/overview"]');
    const start = header.locator('button[aria-haspopup="dialog"]');
    if (session === "signed-in") {
      await expect(dashboard).toBeVisible();
      await expect(start).toHaveCount(0);
    } else {
      if (session === "guest") await expect(start).toBeVisible();
      else await expect(start).toHaveCount(0);
      await expect(dashboard).toHaveCount(0);
    }
    const footer = page.getByRole("contentinfo");
    await expect(footer.locator(".landing-footer-brand")).toHaveText(name);
    await expect(footer.locator("a[href='/legal']")).toBeVisible();
    await expect(page.locator("main a[href='/legal']")).toHaveCount(0);
    const schemaLink = page.getByRole("link", { name: "OpenAPI (YAML)", exact: true });
    await expect(schemaLink).toHaveAttribute("href", /^\/assets\/inference\.openapi-[\w-]+\.yaml$/);
    const schema = await page.evaluate(async path => (await fetch(path)).text(), await schemaLink.getAttribute("href"));
    expect(schema).toBe(inferenceContract);
    expect(schema).not.toMatch(/title:.*Relay Hosted/);
    if (session === "signed-in") await capture(page, `${logo}-docs-${theme}`);
    await page.goto(`${origin}/docs?section=sdk`);
    await expect(page.locator(".docs-article")).toContainText(name);
    await expect(page.locator(".docs-request code")).toContainText(`${origin}/v1`);
    await expect(page.locator(".docs-request code")).toContainText("RELAY_API_KEY");
    await page.goto(`${origin}/docs?section=status`);
    await expect(page.locator(".docs-request code")).toContainText(`${origin}/api/hosted/v1/requests/REQUEST_ID/status`);
    await page.goto(`${origin}/legal`);
    await assertBrand(page, ".landing-brand", name, logo);
    for (const path of ["/admin/login", "/setup/owner", "/setup/recovery", ...(cabinet ? ["/login"] : [])]) {
      await page.goto(origin + path);
      const header = path === "/login" ? ".landing-home .landing-header" : ".hosted-entry-header";
      await assertBrand(page, `${header} .landing-brand`, name, logo);
      await assertTitle(page, name);
    }
    if (session === "signed-in") {
      for (const path of ["/app/profile", "/admin/profile"]) {
        entries.length = 0;
        await page.goto(origin + path);
        await assertBrand(page, "#hosted-sidebar .hosted-mode", name, logo);
        expect(entries).toEqual([path === "/app/profile" ? customerScript : ownerScript]);
        await assertTitle(page, name);
      }
      await capture(page, `${logo}-admin-${theme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await page.locator(".mobile-menu").click();
      await assertBrand(page, "#hosted-sidebar .hosted-mode", name, logo);
      await expect(page.locator("#hosted-sidebar .hosted-mode strong")).toHaveCSS("text-overflow", "ellipsis");
      await capture(page, `${logo}-admin-mobile-${theme}`);
      await page.goto(`${origin}/docs`);
      await assertBrand(page, ".landing-header .landing-brand", name, logo);
      await expect(page.locator(".landing-dashboard")).toBeVisible();
      const overlaps = await page.locator(".landing-brand").evaluate(brand => brand.getBoundingClientRect().right >
        brand.parentElement.querySelector(".landing-header-actions").getBoundingClientRect().left);
      expect(overlaps).toBe(false);
    }
    expect(external).toEqual([]);
    await page.close();
    console.log(`Verified installation branding and origin: ${locale} ${host}`);
  }
} finally {
  await browser.close();
}
