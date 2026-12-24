import { chromium, expect } from "@playwright/test";
import { build } from "vite";
import { hold } from "../e2e/support/hold.ts";

// Serve the actual local-mode build entirely from memory. Even localhost is intercepted.
const origin = "https://localhost:34492";
const path = "/admin/pools?tab=models";
async function localBuild(minify) {
  const { output } = await build({ mode: "local-hosted-34492", logLevel: "error", build: { write: false, minify, cssMinify: true } });
  return new Map(output.map(file => ["/" + file.fileName, file.type === "chunk" ? file.code : file.source]));
}
const files = await localBuild(true);
const rebuilt = await localBuild(false);
const html = files.get("/index.html");
const types = { js: "text/javascript", css: "text/css", svg: "image/svg+xml", ttf: "font/ttf" };
const session = { idle_remaining_ms: 1_200_000, absolute_remaining_ms: 3_600_000 };
const id = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
const model = "fixture-model";
const api = {
  "public/config": { display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false },
  "admin/overview": { service_mode: "qualification", csrf_token: "a".repeat(64), connection_methods: [],
    local_account_workspace: true, runtime_workspace: true, session_window: session },
  "auth/admin/activity": { session_window: session },
  "admin/pools/model-rules": { items: [] },
  "admin/pools/model-publications": { items: [], earliest_effective_at_s: 1_800_000_000 },
  "admin/pools/model-display-order": { revision: "1".repeat(64), local_revision: id, has_custom_order: false,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled: false, only: true } }] },
  "admin/local-accounts/sale-pricing": { revision: id, discounts: {}, accounts: [] },
};

const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
try {
  for (const [host, integrated] of [[origin, false], ["https://localhost:34493", true], [origin, true]]) {
    const page = await browser.newPage();
    const pageErrors = [];
    page.on("pageerror", error => pageErrors.push(error.message));
    await page.clock.install();
    await page.addInitScript(integrated => Object.assign(window, {
      __RELAY_HOSTED_DESKTOP__: { integrated, locale: "en", theme: "dark" },
    }), integrated);
    let loads = 0, checks = 0, writes = 0;
    let index = html;
    const saving = hold();
    await page.route("**/*", async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (url.origin !== host) return route.abort();
      if (url.href === host + path) {
        loads++;
        return route.fulfill({ contentType: "text/html", body: index });
      }
      if (url.pathname === "/") {
        checks++;
        return route.fulfill({ contentType: "text/html", body: index });
      }
      if (url.pathname.endsWith("/local-accounts/model-access")) {
        writes++;
        await saving.wait;
        return route.fulfill({ status: 409 });
      }
      const data = api[url.pathname.slice("/api/hosted/v1/".length)];
      if (data) return route.fulfill({ json: { meta: { api_version: "1", request_id: id }, data } });
      const body = files.get(url.pathname);
      return body ? route.fulfill({ body, contentType: types[url.pathname.split(".").pop()] }) : route.fulfill({ status: 404 });
    });
    await page.goto(host + path);
    const row = page.locator(`tr[data-model-id="${model}"]`);
    await expect(row, `initial ${host}, integrated=${integrated}`).toBeVisible();
    const tick = () => page.clock.fastForward(6_000);
    if (!integrated || host !== origin) {
      await tick();
      expect(checks).toBe(0);
      await page.close();
      continue;
    }
    await expect.poll(() => checks).toBeGreaterThan(0);
    expect(loads).toBe(1);
    const checkWithoutReload = async () => {
      const before = loads;
      const check = page.waitForResponse(host + "/");
      await tick();
      await (await check).finished();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
      expect(loads).toBe(before);
    };
    const entry = ext => [...rebuilt.keys()].find(name => name.startsWith("/assets/index-") && name.endsWith("." + ext));
    for (const extension of ["js", "css"]) {
      const next = extension === "js" ? entry("js") : "/assets/index-next.css";
      index = extension === "js" ? rebuilt.get("/index.html") : index.replace(entry("css"), next);
      const missing = page.waitForResponse(r => r.url() === host + next && r.status() === 404);
      await tick();
      await missing;
      if (extension === "js") {
        for (const [name, body] of rebuilt) files.set(name, body);
        await page.locator(".owner-catalog-groups").click();
        const search = page.locator(".owner-catalog-search input");
        await search.fill("fixture");
        await search.blur();
        await checkWithoutReload();
        await expect(search).toHaveValue("fixture");
        await search.clear();
        await row.locator(".owner-catalog-open").click();
        await checkWithoutReload();
        await expect(page.locator(".owner-catalog-detail")).toBeVisible();
        await page.locator(".owner-catalog-back").click();
      } else {
        files.set(next, files.get(entry("css")));
        const sent = page.waitForRequest("**/local-accounts/model-access");
        await row.getByRole("switch").click();
        await sent;
        await checkWithoutReload();
        await expect(row.getByRole("switch")).toBeDisabled();
        saving.release();
        await expect(row.getByRole("switch")).toBeEnabled();
      }
      const before = loads;
      await tick();
      await expect.poll(() => loads).toBe(before + 1);
      await expect(row, `after ${extension} rebuild`).toBeVisible();
      await expect(page).toHaveURL(host + path);
      await expect(page.locator("[data-desktop-pane]")).toHaveAttribute("data-theme", "dark");
    }
    await checkWithoutReload();
    expect(loads).toBe(3);
    expect(writes).toBe(1);
    expect(pageErrors).toEqual([]);
    await page.close();
  }
  console.log("Verified local embedded rebuilds, pending edits and origin isolation.");
} finally {
  await browser.close();
}
