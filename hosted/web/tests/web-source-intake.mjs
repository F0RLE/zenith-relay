import { expect } from "@playwright/test";
import { createHash, createHmac, randomBytes } from "node:crypto";
import { join } from "node:path";
import { readFixture } from "../../test-support/files.mjs";
import { signOutFromProfile } from "./owner-session.mjs";
import { checkWebModelQualification } from "./web-model-qualification.mjs";
import { supplyConfirmation } from "./supply-confirmation.mjs";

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
  const proof = supplyConfirmation(page, origin, api, async () => (await readOwner()).csrf_token);
  const guest = await page.context().browser().newContext();
  try {
    const token = randomBytes(32).toString("hex"), op = crypto.randomUUID();
    const post = auth(op, token);
    expect((await guest.request.post(post.url, { headers: post.headers, data: key + "\n" })).status()).toBe(401);
    expect((await guest.request.get(resource + "/" + op)).status()).toBe(401);
    expect((await guest.request.get(overview)).status()).toBe(401);
    expect((await proof.post(resource, {}, { client: guest.request })).status()).toBe(401);
    expect((await proof.post(resource, {}, { token: "0".repeat(64) })).status()).toBe(403);
    expect((await proof.post(resource + "/options", {})).status()).toBe(405);

    await page.getByRole("button", { name: "Accounts", exact: true }).click();
    const header = page.locator("header.owner-section-header");
    const unavailable = "Provider account sign-in and import are unavailable.";
    await expect(page.getByRole("region", { name: unavailable })).toBeVisible();
    const signIn = header.getByRole("button", { name: "Sign in", exact: true });
    await expect(signIn).toBeDisabled();
    await expect(signIn).toHaveAccessibleDescription(unavailable);
    const inspect = header.getByRole("button", { name: "Check file", exact: true });
    await inspect.click();
    const inspector = page.getByRole("dialog", { name: "Check file" });
    const writes = [];
    const observe = r => { if (r.url().startsWith(api) && r.method() !== "GET") writes.push(r.method()); };
    page.on("request", observe);
    const files = inspector.locator('input[type="file"]');
    const doc = { format: "zenith", version: 1, accounts: [{ name: "maria@example.test", provider: "openai", auth: { type: "oauth", accessToken: "synthetic-inspect-only" } }] };
    await files.setInputFiles({ name: "file.json.age", mimeType: "application/octet-stream", buffer: Buffer.from("synthetic") });
    await expect(inspector.getByRole("alert")).toContainText("Relay Desktop");
    await files.setInputFiles({ name: "file.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify({
      ...doc, accounts: [{ ...doc.accounts[0], proxyIndex: 0 }],
    })) });
    await expect(inspector.getByRole("alert")).toContainText("Invalid proxy");
    await files.setInputFiles({ name: "file.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(doc)) });
    await expect(inspector.getByText("m***@e***.test", { exact: true })).toBeVisible();
    await expect(inspector).toContainText("No accounts were saved.");
    await expect(inspector.getByRole("checkbox")).toHaveCount(0);
    await expect(inspector.getByRole("button", { name: /confirm|import|save/i })).toHaveCount(0);
    await expect(inspector).not.toContainText("synthetic-inspect-only");
    await page.keyboard.press("Escape");
    await expect(inspect).toBeFocused();
    await expect(page.getByText("m***@e***.test", { exact: true })).toHaveCount(0);
    page.off("request", observe);
    expect(writes).toEqual([]);
    await page.getByRole("button", { name: "API sources", exact: true }).click();

    const addLabel = { name: "Add source", exact: true };
    await expect(page.locator(".owner-connection-toolbar").getByRole("button", addLabel)).toHaveCount(0);
    const add = header.locator(".owner-section-title-actions").getByRole("button", addLabel);
    const form = page.getByRole("dialog", { name: "Add API connection" });
    for (const [width, theme] of [[1024, "light"], [320, "dark"]]) {
      await page.setViewportSize({ width, height: width === 320 ? 640 : 760 });
      await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
      await page.reload();
      await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
      await add.press("Enter");
      await expect(form.getByLabel("Name", { exact: true })).toBeFocused();
      await expect(form.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
      await form.getByRole("combobox", { name: "Route" }).click();
      await form.getByRole("option", { name: "Via proxy" }).click();
      await expect(form.getByLabel("Proxy URL")).toHaveAttribute("type", "password");
      expect(await form.evaluate(node => {
        const box = node.getBoundingClientRect();
        return box.left >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight
          && document.querySelector(".relay-content").scrollWidth <= document.querySelector(".relay-content").clientWidth;
      })).toBe(true);
      if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
        await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, `api-add-${width}-${theme}.png`) });
      if (width !== 320) { await page.keyboard.press("Escape"); await expect(add).toBeFocused(); }
    }

    await form.getByLabel("Name", { exact: true }).fill(name);
    const baseUrl = form.getByLabel("Endpoint URL");
    await baseUrl.fill(`${endpoint}?secret=fixture`);
    await form.getByLabel("Provider API key").fill(key);
    await form.getByLabel("Proxy URL").fill(proxy);
    await expect(form.getByRole("alert")).toContainText("/v1beta");
    await expect(form.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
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
    });
    await form.getByRole("button", { name: "Save", exact: true }).click();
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
    await expect(row.getByText("Proxy assigned", { exact: true })).toBeVisible();
    await expect(row.getByText("Outside pool", { exact: true })).toBeVisible();
    await row.getByRole("button", { name: `Edit API connection: ${name}`, exact: true }).click();
    const models = page.getByRole("dialog", { name: "Edit API connection", exact: true });
    await expect(models.getByRole("tab", { name: "Models", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect(models.getByText("Model list not received yet", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    const inventory = (await (await page.request.get(api + "admin/connections?view=api")).json()).data;
    redacted(inventory);
    expect(inventory.items.filter(item => item.id === source)).toEqual([{
      id: source, label: name, endpoint, declared_models: [], proxy_bound: true,
      verified_models: [], credential_state: "stored", serving: { revision: "0", state: "enabled", in_pool: false, draining: false },
    }]);
    await page.getByRole("button", { name: "Proxies", exact: true }).click();
    await expect(page).toHaveURL(origin + "/admin/connections?tab=proxies");
    await expect(row.getByText("Proxy assigned", { exact: true })).toBeVisible();
    const proxies = await page.request.get(api + "admin/connections?view=proxies");
    expect(proxies.status()).toBe(200);
    const bindings = (await proxies.json()).data;
    redacted(bindings);
    expect(bindings.items.map(item => item.id)).toContain(source);
    const editBinding = row.getByRole("button", { name: `Edit API connection: ${name}`, exact: true });
    await editBinding.click();
    await expect(models.getByRole("tab", { name: "Models", exact: true })).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Escape");
    await expect(editBinding).toBeFocused();

    const addProxied = page.getByRole("button", { name: "Add API source with proxy", exact: true });
    await addProxied.click();
    const proxyForm = page.getByRole("dialog", { name: "Add API source with proxy", exact: true });
    await expect(proxyForm.getByRole("combobox", { name: "Route" })).toHaveCount(0);
    await proxyForm.getByLabel("Name", { exact: true }).fill("Another synthetic source");
    await proxyForm.getByLabel("Endpoint URL").fill(endpoint);
    await proxyForm.getByLabel("Provider API key").fill(key);
    await expect(proxyForm.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
    await expect(proxyForm.getByLabel("Proxy URL")).toHaveAttribute("type", "password");
    await proxyForm.getByLabel("Proxy URL").fill(proxy);
    await expect(proxyForm.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
    await page.keyboard.press("Escape");
    await expect(addProxied).toBeFocused();
    await page.getByRole("button", { name: "API sources", exact: true }).click();
    await checkWebModelQualification({ page, guest, api, exchange, source, row, proof, declared, redacted });
    const { checkDesktopPoolReview } = await import("./desktop-pool-review.mjs");
    await checkDesktopPoolReview(page, exchange, source, name, declared);

    const verifier = randomBytes(32);
    const body = key + "\n";
    const rejected = { ...confirmation, operation_id: crypto.randomUUID(), proxied: false, declared_models: [],
      verifier_digest: createHash("sha256").update(verifier).digest("hex"),
      payload_mac: createHmac("sha256", verifier).update(body).digest("hex") };
    expect((await proof.post(resource, { ...rejected, endpoint: "http://169.254.169.254/v1" })).status()).toBe(400);
    expect((await proof.post(resource, { ...rejected, declared_models: ["a", "A"] })).status()).toBe(400);
    const approve = async command => {
      const reply = await proof.post(resource, command);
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
    expect((await proof.post(resource, pending)).status()).toBe(409);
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
