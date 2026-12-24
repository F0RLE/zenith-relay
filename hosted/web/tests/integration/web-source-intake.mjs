import { expect } from "@playwright/test";
import { createHash, createHmac, randomBytes } from "node:crypto";
import { join } from "node:path";
import { readFixture } from "../../../test-support/files.mjs";
import { signOutFromProfile } from "./owner-session.mjs";
import { checkWebSourceCatalog } from "./web-source-catalog.mjs";
import { supplyPost } from "./supply-requests.mjs";
import { checkSavedProxies } from "./saved-proxies.mjs";

const name = "Synthetic web connection";
const declared = "fixture-text";

export async function checkWebSourceIntake(page, origin, exchange) {
  const { key, proxy, endpoint } = JSON.parse(readFixture(exchange, "web-model-route"));
  function redacted(value) {
    const encoded = JSON.stringify(value);
    expect(!encoded.includes(key) && !encoded.includes(proxy) && !encoded.includes(new URL(proxy).password)).toBe(true);
  }
  const api = origin + "/api/hosted/v1/";
  const overview = api + "admin/overview";
  const resource = api + "admin/connections/intake";
  const target = api + "transfer/intake/";
  const auth = (op, token, site = origin) => ({
    url: target + op, headers: { Origin: site, Authorization: "Bearer " + token, "Content-Type": "application/octet-stream" },
  });
  const readOwner = async () => (await (await page.request.get(overview)).json()).data;
  const cancel = async (op, token, client = page.request) => client.delete(`${resource}/${op}`, {
    headers: { Origin: origin, "X-Relay-CSRF": token ?? (await readOwner()).csrf_token },
  });
  expect((await readOwner()).connection_methods).toEqual(["api_key"]);
  const postOwner = supplyPost(page, origin, async () => (await readOwner()).csrf_token);
  const guest = await page.context().browser().newContext();
  try {
    const token = randomBytes(32).toString("hex"), op = crypto.randomUUID();
    const post = auth(op, token);
    expect((await guest.request.post(post.url, { headers: post.headers, data: key + "\n" })).status()).toBe(401);
    expect((await guest.request.get(resource + "/" + op)).status()).toBe(401);
    expect((await guest.request.get(overview)).status()).toBe(401);
    expect((await postOwner(resource, {}, { client: guest.request })).status()).toBe(401);
    expect((await postOwner(resource, {}, { token: "0".repeat(64) })).status()).toBe(403);
    expect((await postOwner(resource + "/options", {})).status()).toBe(405);

    await page.goto(origin + "/admin/connections?tab=accounts");
    await expect(page).toHaveURL(origin + "/admin/connections");
    const header = page.locator("header.owner-section-header");
    const actions = header.locator(".relay-page-actions");
    await expect(header.getByRole("group").getByRole("button")).toHaveText(["API sources", "Proxies", "Trash"]);
    const sources = header.getByRole("button", { name: "API sources", exact: true });
    await expect(sources).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator("#hosted-content").getByRole("searchbox")).toBeEnabled();

    const addLabel = { name: "Add source", exact: true };
    await expect(page.locator(".connection-command-bar").getByRole("button", addLabel)).toHaveCount(0);
    const add = actions.getByRole("button", addLabel);
    const form = page.getByRole("dialog", addLabel);
    for (const [width, theme] of [[1024, "light"], [320, "dark"]]) {
      await page.setViewportSize({ width, height: width === 320 ? 640 : 760 });
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.reload();
      await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
      await expect(actions.getByRole("button")).toHaveText(["Add source"]);
      expect(await add.evaluate(node => {
        const { left, right } = node.getBoundingClientRect();
        return left >= 0 && right <= innerWidth && node.scrollWidth <= node.clientWidth;
      })).toBe(true);
      await add.press("Enter");
      await expect(form.getByLabel("Name", { exact: true })).toBeFocused();
      await expect(form.getByRole("button", addLabel)).toBeDisabled();
      const custom = form.getByRole("radio", { name: "Custom API", exact: true });
      const openai = form.getByRole("radio", { name: "OpenAI", exact: true });
      const address = form.getByLabel("Endpoint URL");
      const credential = form.getByLabel("Provider API key", { exact: true });
      await custom.press("ArrowRight");
      await expect(openai).toBeChecked();
      await expect(address).toHaveValue("https://api.openai.com/v1");
      await expect(address).toHaveAttribute("readonly", "");
      await expect(form.getByRole("link", { name: "Get API key" })).toHaveAttribute("href", "https://platform.openai.com/api-keys");
      await credential.fill("synthetic-provider-key");
      await form.getByRole("button", { name: "Show API key", exact: true }).click();
      await expect(credential).toHaveAttribute("type", "text");
      await openai.press("ArrowRight");
      await expect(form.getByRole("radio", { name: "Anthropic", exact: true })).toBeChecked();
      await expect(address).toHaveValue("https://api.anthropic.com/v1/messages");
      await expect(form).not.toContainText("Connection protocol");
      await expect(credential).toHaveValue("");
      await expect(credential).toHaveAttribute("type", "password");
      if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
        await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, `api-add-${width}-${theme}.png`) });
      await form.getByRole("radio", { name: "Anthropic", exact: true }).press("ArrowRight");
      await expect(form.getByRole("radio", { name: "Google Gemini", exact: true })).toBeChecked();
      await expect(address).toHaveValue("https://generativelanguage.googleapis.com/v1beta");
      await custom.press("Space");
      await expect(custom).toBeChecked();
      await expect(address).toBeEditable();
      await form.getByRole("combobox", { name: "Route" }).click();
      await form.getByRole("option", { name: "Enter proxy URL", exact: true }).click();
      await expect(form.getByLabel("Proxy URL")).toHaveAttribute("type", "password");
      expect(await form.evaluate(node => {
        const box = node.getBoundingClientRect();
        return box.left >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight
          && document.querySelector(".relay-content").scrollWidth <= document.querySelector(".relay-content").clientWidth;
      })).toBe(true);
      if (width !== 320) { await page.keyboard.press("Escape"); await expect(add).toBeFocused(); }
    }

    await form.getByLabel("Name", { exact: true }).fill(name);
    const baseUrl = form.getByLabel("Endpoint URL");
    await baseUrl.fill(`${endpoint}?secret=fixture`);
    await form.getByLabel("Provider API key").fill(key);
    await form.getByLabel("Proxy URL").fill(proxy);
    await expect(baseUrl).toHaveAccessibleDescription("Enter the API endpoint over HTTPS or use a loopback IP with an HTTP port.");
    await expect(form.getByRole("button", addLabel)).toBeDisabled();
    await baseUrl.fill(endpoint);
    await expect(form.getByRole("button", { name: "Models", exact: true })).toHaveCount(0);
    await expect(form.getByLabel("Model ID")).toHaveCount(0);

    let operation, source, submissions = 0;
    const draft = page.waitForRequest(r => r.url() === resource && r.method() === "POST");
    await page.route(target + "*", async route => {
      submissions++;
      const request = route.request();
      operation = new URL(request.url()).pathname.split("/").at(-1);
      const headers = await request.allHeaders();
      expect(headers.origin).toBe(origin);
      expect(headers.cookie).toBeUndefined();
      const bad = await guest.request.post(request.url(), {
        headers: { Origin: origin, Authorization: headers.authorization, "Content-Type": "application/octet-stream" },
        data: key + "\n",
      });
      expect(bad.status()).toBe(409);
      redacted(await bad.json());
      // route.fetch would attach the signed-in context's cookies despite credentials: "omit".
      const response = await guest.request.post(request.url(), {
        headers: { Origin: origin, Authorization: headers.authorization, "Content-Type": headers["content-type"] },
        data: request.postDataBuffer(), maxRedirects: 0,
      });
      try {
        expect(response.status()).toBe(200);
        const reply = await response.json();
        redacted(reply);
        expect(reply.data).toMatchObject({ state: "saved", operation_id: operation });
        source = reply.data.source_id;
      } finally {
        await response.dispose();
        await route.abort("failed");
      }
    }, { times: 1 });
    await form.getByRole("button", addLabel).click();
    const confirmation = (await draft).postDataJSON();
    redacted(confirmation);
    expect(confirmation).toMatchObject({ label: name, endpoint, declared_models: [], proxied: true });
    await expect(page.getByRole("status").filter({ hasText: "Save not confirmed." })).toBeVisible();
    const check = page.getByRole("button", { name: "Check connection save", exact: true });
    await page.reload();
    await check.click();
    const recovery = page.getByRole("dialog", { name: "Check connection save" });
    await expect(recovery.locator("input")).toHaveCount(0);
    await recovery.getByRole("button", { name: "Check result" }).click();
    await expect(recovery).toBeHidden();
    expect(confirmation.operation_id).toBe(operation);
    expect(submissions).toBe(1);
    expect((await (await cancel(operation)).json()).data).toEqual({
      state: "saved", operation_id: operation, source_id: source,
    });
    const row = page.getByRole("article", { name, exact: true });
    await expect(row).toHaveAttribute("data-in-pool", "false");
    await expect(row).toHaveAttribute("data-status", "saved");
    const toolbar = page.getByRole("region", { name: "Manage connections" });
    const stateFilter = toolbar.getByRole("combobox", { name: "Connection state" });
    const search = toolbar.getByRole("searchbox");
    await search.fill("missing-local-source-fixture");
    await expect(row).toHaveCount(0);
    await search.fill(endpoint);
    await expect(row).toBeVisible();
    await stateFilter.click();
    await page.getByRole("option", { name: "In pool", exact: true }).click();
    await expect(row).toHaveCount(0);
    await stateFilter.click();
    await page.getByRole("option", { name: "Outside pool", exact: true }).click();
    await expect(row).toBeVisible();
    await stateFilter.click();
    await page.getByRole("option", { name: "All states", exact: true }).click();
    await search.clear();
    const admit = row.getByRole("button", { name: "Add to pool", exact: true });
    await expect(admit).toBeDisabled();
    await expect(admit).toHaveAccessibleDescription("A verified generation route is required");
    await row.getByRole("button", { name: `Edit API connection: ${name}`, exact: true }).click();
    const models = page.getByRole("dialog", { name: "Edit API connection", exact: true });
    await expect(models.getByRole("tab", { name: "General", exact: true })).toBeFocused();
    await expect(models.getByLabel("Endpoint URL")).toHaveValue(endpoint);
    await expect(models.getByLabel("New API key")).toHaveValue("");
    await expect(models.getByRole("combobox", { name: "Route", exact: true })).toHaveText("Proxy assigned");
    await models.getByRole("tab", { name: "Generation", exact: true }).click();
    const generation = models.getByRole("tabpanel");
    await expect(generation.getByRole("note")).toHaveText("Model list not received yet");
    await expect(generation.getByRole("combobox")).toHaveCount(0);
    await page.keyboard.press("Escape");
    const inventory = (await (await page.request.get(api + "admin/connections?view=api")).json()).data;
    redacted(inventory);
    expect(inventory.items.filter(item => item.id === source)).toEqual([{
      id: source, label: name, endpoint, declared_models: [], proxy_bound: true,
      verified_models: [], credential_state: "stored", serving: { revision: "0", state: "enabled", in_pool: false, draining: false },
    }]);
    const costsPath = `${api}admin/connections/${source}/purchase-limit`;
    const spend = page.getByRole("button", { name: "Source spending", exact: true });
    const costs = row.locator(".owner-source-costs");
    await expect(spend).toHaveAttribute("aria-pressed", "true");
    await spend.press("Enter");
    await expect(costs).toHaveCount(0);
    await page.route(costsPath, route => route.fulfill({ status: 503 }), { times: 1 });
    await spend.press("Enter");
    await expect(spend).toHaveAttribute("aria-pressed", "true");
    await costs.scrollIntoViewIfNeeded();
    await expect(costs.locator("[data-relay-tooltip='Could not load spending.']")).toBeVisible();
    await page.getByRole("button", { name: "Refresh connections", exact: true }).click();
    await expect(costs.locator("dt")).toHaveText(["Balance", "Spent"]);
    await expect(costs.locator("dd")).toHaveText(["—", "0.00 USD"]);
    if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
      await row.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "api-spending-320-dark.png") });
    await spend.press("Enter");
    await expect(costs).toHaveCount(0);
    await checkSavedProxies({ page, guest, api, endpoint, key, proxy });
    await page.getByRole("button", { name: "API sources", exact: true }).click();
    await checkWebSourceCatalog({ page, guest, api, exchange, source, row, postOwner, declared, redacted });
    const { checkDesktopPoolReview } = await import("./desktop-pool-review.mjs");
    await checkDesktopPoolReview(page, exchange, source, name, declared);

    const verifier = randomBytes(32);
    const body = key + "\n";
    const rejected = { ...confirmation, operation_id: crypto.randomUUID(), proxied: false, declared_models: [],
      verifier_digest: createHash("sha256").update(verifier).digest("hex"),
      payload_mac: createHmac("sha256", verifier).update(body).digest("hex") };
    expect((await postOwner(resource, { ...rejected, endpoint: "http://169.254.169.254/v1" })).status()).toBe(400);
    expect((await postOwner(resource, { ...rejected, declared_models: ["a", "A"] })).status()).toBe(400);
    const approve = async command => {
      const reply = await postOwner(resource, command);
      expect(reply.status()).toBe(200);
      expect((await reply.json()).data).toEqual({ state: "approved", operation_id: command.operation_id });
    };
    const pending = { ...rejected, operation_id: crypto.randomUUID(), label: "Cancelled synthetic connection" };
    await approve(pending);
    const pendingPath = `${resource}/${pending.operation_id}`;
    expect((await (await page.request.get(pendingPath)).json()).data.state).toBe("pending");
    expect((await cancel(pending.operation_id, "0".repeat(64))).status()).toBe(403);
    expect((await cancel(pending.operation_id, "0".repeat(64), guest.request)).status()).toBe(401);
    await page.evaluate(op => sessionStorage.setItem("relay:owner:web-source-save", op), pending.operation_id);
    await page.reload();
    await check.click();
    const cancelSave = recovery.getByRole("button", { name: "Cancel save", exact: true });
    await expect(cancelSave).toBeVisible();
    expect(await recovery.evaluate(node => {
      const box = node.getBoundingClientRect();
      return box.left >= 0 && box.right <= innerWidth && node.scrollWidth <= node.clientWidth;
    })).toBe(true);
    if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE) {
      await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "api-cancel-320-dark.png") });
    }
    await cancelSave.click();
    await expect(recovery).toBeHidden();
    await expect(add).toBeFocused();
    const cancelled = { state: "cancelled", operation_id: pending.operation_id };
    expect((await (await page.request.get(pendingPath)).json()).data).toEqual(cancelled);
    expect((await (await cancel(pending.operation_id)).json()).data).toEqual(cancelled);
    expect((await postOwner(resource, pending)).status()).toBe(409);
    const late = auth(pending.operation_id, verifier.toString("hex"));
    expect((await guest.request.post(late.url, { headers: late.headers, data: body })).status()).toBe(401);
    expect((await (await page.request.get(api + "admin/connections?view=api")).json()).data.items
      .some(item => item.label === pending.label)).toBe(false);

    await approve(rejected);
    const matching = auth(rejected.operation_id, verifier.toString("hex"));
    const wrongOrigin = auth(rejected.operation_id, verifier.toString("hex"), "https://other.invalid");
    expect((await guest.request.post(wrongOrigin.url, { headers: wrongOrigin.headers, data: body })).status()).toBe(401);
    await page.setViewportSize({ width: 1024, height: 760 });
    await signOutFromProfile(page, origin);
    expect((await guest.request.post(matching.url, { headers: matching.headers, data: body })).status()).toBe(401);
  } finally { await guest.close(); }
}
