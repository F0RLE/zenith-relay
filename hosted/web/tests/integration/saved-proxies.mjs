import { expect } from "@playwright/test";
import { createHash, createHmac, randomBytes } from "node:crypto";
import { join } from "node:path";

export async function checkSavedProxies({ page, guest, api, endpoint, key, proxy }) {
  const path = api + "admin/proxies";
  const headers = async () => ({
    Origin: new URL(api).origin,
    "X-Relay-CSRF": (await (await page.request.get(api + "admin/overview")).json()).data.csrf_token,
  });
  const read = async () => {
    const response = await page.request.get(path);
    expect(response.status()).toBe(200);
    return (await response.json()).data.items;
  };
  const transfer = async (body) => {
    const operation = crypto.randomUUID(), verifier = randomBytes(32);
    const data = {
      operation_id: operation, verifier_digest: createHash("sha256").update(verifier).digest("hex"),
      payload_mac: createHmac("sha256", verifier).update(body).digest("hex"),
    };
    const owner = await headers();
    expect((await page.request.post(`${path}/import`, { data, headers: { ...owner, "X-Relay-CSRF": "0".repeat(64) } })).status()).toBe(403);
    expect((await page.request.post(`${path}/import`, { data, headers: owner })).status()).toBe(200);
    const url = `${api}transfer/proxies/${operation}`;
    const upload = { Origin: owner.Origin, Authorization: `Bearer ${verifier.toString("hex")}`, "Content-Type": "application/octet-stream" };
    expect((await guest.request.post(url, { headers: { ...upload, Origin: "https://wrong.example.test" }, data: body })).status()).toBe(401);
    expect((await page.request.post(url, { headers: upload, data: body })).status()).toBe(401);
    expect((await guest.request.post(url, { headers: upload, data: body + "\n" })).status()).toBe(401);
    return [url, upload];
  };
  expect((await guest.request.get(path)).status()).toBe(401);
  expect((await guest.request.post(path, { data: { action: "remove", ids: [] }, headers: await headers() })).status()).toBe(401);
  const [url, upload] = await transfer("proxy-unused.example.test:3128");
  expect((await guest.request.post(url, { headers: upload, data: "proxy-unused.example.test:3128" })).status()).toBe(200);
  expect((await guest.request.post(url, { headers: upload, data: "proxy-unused.example.test:3128" })).status()).toBe(401);

  const tab = name => page.getByRole("button", { name, exact: true });
  const header = page.locator("header.owner-section-header");
  const top = header.locator(".relay-page-actions");
  await tab("Proxies").click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=proxies$/);
  await expect(top.getByRole("button", { name: "Add source", exact: true })).toHaveCount(0);
  const openImport = top.getByRole("button", { name: "Import proxies", exact: true });
  const form = page.getByRole("dialog", { name: "Import proxies", exact: true });
  const input = form.getByLabel("One proxy per line");
  const fill = async text => {
    await input.fill(text);
    await form.getByRole("button", { name: /^Import [1-9]/ }).click();
  };
  const closeResult = () => form.getByRole("button", { name: "Done", exact: true }).click();
  for (const [width, height, theme] of [[1280, 760, "light"], [320, 640, "dark"]]) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await page.reload();
    await expect(page.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
    await openImport.click();
    await expect(input).toBeFocused();
    await expect(input).toHaveAttribute("rows", "5");
    await expect(form.getByRole("button", { name: "Import", exact: true })).toBeDisabled();
    await expect(input).toHaveCSS("-webkit-text-security", "disc");
    await form.getByRole("button", { name: "Reveal", exact: true }).click();
    await expect(input).toHaveCSS("-webkit-text-security", "none");
    await form.getByRole("button", { name: "Hide", exact: true }).click();
    await expect(input).toHaveCSS("-webkit-text-security", "disc");
    await expect(form.getByLabel("Provider API key")).toHaveCount(0);
    expect(await form.evaluate(node => {
      const box = node.getBoundingClientRect();
      return box.left >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight;
    })).toBe(true);
    if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
      await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, `proxy-import-${width}-${theme}.png`) });
    await page.keyboard.press("Escape");
  }
  await openImport.click();
  await fill(`${proxy}\n\nsocks5://unsupported.example.test:1080`);
  await expect(form.getByRole("alert")).toHaveText("Check the proxy format on lines: 3.");
  expect(await read()).toHaveLength(1);
  await fill(`${proxy}\n${proxy}\nproxy-unused.example.test:3128`);
  await expect(form.getByRole("status")).toHaveText("Added: 1. Duplicates skipped: 2.");
  await closeResult();
  await openImport.click();
  await fill(proxy);
  await expect(form.getByRole("status")).toHaveText("Added: 0. Duplicates skipped: 1.");
  await closeResult();

  await page.reload();
  const safe = `${new URL(proxy).protocol}//${new URL(proxy).host}`;
  const card = page.getByRole("article", { name: safe, exact: true });
  await expect(card).toBeVisible();
  await expect(card).not.toContainText("Not checked");
  const proxies = await read();
  const selected = proxies.find(item => item.endpoint === safe);
  expect(proxies).toHaveLength(2);
  expect(selected).toMatchObject({ label: null, endpoint: safe, source_count: 0 });
  expect(JSON.stringify(proxies)).not.toContain(new URL(proxy).password);
  await card.getByRole("button", { name: /^Actions/ }).click();
  await page.getByRole("menuitem", { name: "Rename proxy" }).click();
  const rename = page.getByRole("dialog", { name: "Rename proxy" });
  await rename.getByRole("textbox").fill("Stored fixture proxy");
  await rename.getByRole("button", { name: "Save", exact: true }).click();
  const renamed = page.getByRole("article", { name: "Stored fixture proxy", exact: true });
  await expect(renamed).toBeVisible();
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "proxy-inventory-320-dark.png") });
  await page.setViewportSize({ width: 1024, height: 760 });
  const [navigation, importButton, tools] = await Promise.all([
    header.getByRole("group", { name: "Connections sections", exact: true }).boundingBox(),
    openImport.boundingBox(),
    page.locator(".hosted-tools").boundingBox(),
  ]);
  expect(importButton.y + importButton.height / 2).toBeCloseTo(navigation.y + navigation.height / 2, 0);
  expect(importButton.x).toBeGreaterThanOrEqual(navigation.x + navigation.width);
  expect(importButton.x + importButton.width).toBeLessThanOrEqual(tools.x);
  const toolbar = page.locator(".connection-command-bar");
  const refresh = toolbar.getByRole("button", { name: "Refresh connections", exact: true });
  const [searchField, exportButton, refreshButton] = await Promise.all([
    toolbar.getByRole("searchbox", { name: "Search proxies" }).boundingBox(),
    toolbar.getByRole("button", { name: "Export all proxies", exact: true }).boundingBox(),
    refresh.boundingBox(),
  ]);
  expect(searchField.x + searchField.width).toBeLessThanOrEqual(exportButton.x);
  expect(exportButton.x + exportButton.width).toBeLessThanOrEqual(refreshButton.x);
  expect(searchField.y + searchField.height / 2).toBeCloseTo(refreshButton.y + refreshButton.height / 2, 0);
  const [refreshed] = await Promise.all([
    page.waitForResponse(response => response.url() === path && response.request().method() === "GET"),
    refresh.click(),
  ]);
  expect(refreshed.status()).toBe(200);
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "proxy-inventory-1024-dark.png") });

  await page.getByRole("link", { name: "Pool", exact: true }).click();
  await page.getByRole("button", { name: "Add member", exact: true }).click();
  const picker = page.getByRole("dialog", { name: "Add connections to pool", exact: true });
  const addSource = picker.getByRole("button", { name: "New provider", exact: true });
  await addSource.click();
  const source = page.getByRole("dialog", { name: "Add source", exact: true });
  await expect(source).toBeVisible();
  await expect(picker).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(addSource).toBeFocused();
  await addSource.click();
  await source.getByLabel("Name", { exact: true }).fill("Source with stored proxy");
  await source.getByLabel("Endpoint URL").fill(endpoint);
  await source.getByLabel("Provider API key").fill(key);
  const routes = source.getByRole("combobox", { name: "Route", exact: true });
  await routes.click();
  await source.getByRole("option", { name: `Stored fixture proxy ${safe}`, exact: true }).click();
  await expect(routes).toHaveText("Stored fixture proxy");
  await expect(source.getByRole("combobox")).toHaveCount(1);
  await expect(source.getByLabel("Proxy URL")).toHaveCount(0);
  const submitted = page.waitForResponse(reply => reply.url().startsWith(`${api}transfer/intake/`)
    && reply.request().method() === "POST");
  await source.getByRole("button", { name: "Add source", exact: true }).click();
  expect((await submitted).status()).toBe(200);
  await expect(picker.getByText("Saved outside the pool.", { exact: true })).toBeVisible();
  const awaitingCheck = picker.getByRole("checkbox", { name: "Source with stored proxy", exact: true });
  await expect(awaitingCheck).toBeDisabled();
  await expect(awaitingCheck).toHaveAccessibleDescription(/A verified generation route is required/);
  await expect(picker.getByRole("button", { name: "Add to pool", exact: true })).toBeDisabled();
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await picker.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "pool-source-saved.png") });
  await picker.getByRole("link", { name: "API sources", exact: true }).click();
  await expect(page).toHaveURL(/\/admin\/connections\?tab=api$/);
  const bound = page.getByRole("article", { name: "Source with stored proxy", exact: true });
  await expect(bound.getByRole("img", { name: "Proxy assigned", exact: true })).toBeVisible();
  await expect(bound.getByRole("img", { name: "Source saved", exact: true })).toBeVisible();
  await expect(bound).toHaveAttribute("data-in-pool", "false");
  await expect(bound.getByRole("button", { name: "Add to pool", exact: true })).toBeDisabled();
  await tab("Proxies").click();
  await expect(renamed).toContainText("API sources: 1");
  const unused = proxies.find(item => item.endpoint === "http://proxy-unused.example.test:3128");
  expect((await page.request.post(path, {
    data: { action: "remove", ids: [unused.id, selected.id] }, headers: await headers(),
  })).status()).toBe(409);
  expect(await read()).toHaveLength(2);
  const unusedCard = page.getByRole("article", { name: unused.endpoint, exact: true });
  await unusedCard.getByRole("checkbox").check();
  await page.getByRole("button", { name: "Delete selected proxies" }).click();
  await page.getByRole("dialog", { name: "Delete proxies" }).getByRole("button", { name: "Delete", exact: true }).click();
  await expect(unusedCard).toHaveCount(0);
  await expect(renamed).toBeVisible();
  expect(await read()).toMatchObject([{ id: selected.id, source_count: 1 }]);

  // Keep this fixture out of the separate catalog qualification test's scheduler.
  const sources = (await (await page.request.get(api + "admin/connections?view=api")).json()).data.items;
  const saved = sources.find(item => item.label === "Source with stored proxy");
  expect((await page.request.post(`${api}admin/connections/${saved.id}/serving`, {
    data: { action: "pause", expected_revision: saved.serving.revision, operation_id: crypto.randomUUID() },
    headers: await headers(),
  })).status()).toBe(200);
}
