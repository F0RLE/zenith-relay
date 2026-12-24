import { expect } from "@playwright/test";
import { join } from "node:path";
import { writeFixture } from "../../../test-support/files.mjs";

export async function checkWebSourceCatalog({ page, guest, api, exchange, source, row, postOwner, declared, redacted }) {
  const retired = `${api}admin/connections/${source}/checks`;
  const discovered = "provider-discovered-fixture";
  const readSource = async () => {
    const { data } = await (await page.request.get(`${api}admin/connections?view=api`)).json();
    redacted(data);
    return data.items.find(item => item.id === source);
  };
  expect((await page.request.get(retired)).status()).toBe(404);
  expect((await postOwner(retired, {})).status()).toBe(404);

  const catalog = row.locator(".owner-source-values > div").filter({ hasText: "Provider models" });
  const verified = row.locator(".owner-source-values > div").filter({ hasText: "Verified models" });
  const editButton = page.locator(`[data-source-id="${source}"]`).getByRole("button", { name: /^Edit API connection: / });
  const configuration = `${api}admin/connections/${source}/configuration`;
  const refresh = `${api}admin/connections/${source}/catalog/refresh`;
  expect((await guest.request.get(configuration)).status()).toBe(401);
  expect((await postOwner(configuration, {}, { token: "0".repeat(64) })).status()).toBe(403);
  expect((await postOwner(refresh, undefined, { client: guest.request })).status()).toBe(401);
  expect((await postOwner(refresh, undefined, { token: "0".repeat(64) })).status()).toBe(403);
  const queued = await postOwner(refresh);
  expect(queued.status()).toBe(200);
  expect((await queued.json()).data).toEqual({ state: "queued" });
  const policyPath = `${api}admin/pools/members/${source}/models`;
  const readPolicy = async () => {
    const reply = await page.request.get(policyPath);
    expect(reply.status()).toBe(200);
    return (await reply.json()).data;
  };
  await page.setViewportSize({ width: 320, height: 740 });
  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await editButton.click();
  const dialog = page.getByRole("dialog", { name: "Edit API connection", exact: true });
  const models = dialog.getByRole("tab", { name: "Generation", exact: true });
  const settings = dialog.getByRole("tab", { name: "General", exact: true });
  const panel = dialog.getByRole("tabpanel");
  await expect(dialog.getByRole("tablist")).toHaveCSS("border-bottom-width", "0px");
  await expect(dialog.getByRole("tablist")).toHaveAttribute("aria-orientation", "horizontal");
  expect(await dialog.evaluate(el => {
    const { left, right } = el.getBoundingClientRect();
    return left >= 0 && right <= innerWidth && el.scrollWidth <= el.clientWidth;
  })).toBe(true);
  await expect(settings).toBeFocused();
  await models.click();
  const open = async () => { await editButton.click(); await models.click(); };
  await expect(panel.getByRole("note")).toHaveText("Model list not received yet");
  expect((await readPolicy()).items).toEqual([]);
  const modelList = panel.getByRole("note", { name: "Models: 2", exact: true });
  writeFixture(exchange, "start-catalog-worker");
  await expect(modelList).toHaveAttribute("data-relay-tooltip", `Models: 2\n${declared}\n${discovered}`, { timeout: 15000 });
  await expect(panel.locator("time")).toHaveCount(0);
  await settings.click();
  await expect(modelList).toHaveCount(0);
  await models.click();
  await expect(panel.getByRole("button", { name: "Check model", exact: true })).toHaveCount(0);
  expect(await readSource()).toMatchObject({
    verified_models: [], observed_catalog: { revision: "1", models: [declared, discovered], observed_at_ms: expect.any(Number) },
    serving: { in_pool: false },
  });
  const readRules = async () => (await (await page.request.get(`${api}admin/pools/model-rules`)).json()).data.items;
  expect((await readRules()).filter(rule => rule.source_id === source)).toEqual([]);
  const generation = panel.getByRole("combobox", { name: "Protocol for Other", exact: true });
  const choose = async name => {
    await generation.click();
    await dialog.getByRole("option", { name }).click();
  };
  const save = dialog.getByRole("button", { name: "Save", exact: true });
  await expect(generation).toHaveText("Automatic");
  await choose(/^Gemini Interactions/);
  expect((await readPolicy()).items).toEqual([
    { model: declared, allowed: true }, { model: discovered, allowed: true },
  ]);
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(editButton).toBeFocused();
  await open();
  await expect(generation).toHaveText("Automatic");
  await choose(/^Gemini Interactions/);
  await save.click();
  await expect(dialog).toBeHidden();
  expect((await readPolicy()).items).toEqual([
    { model: declared, allowed: true }, { model: discovered, allowed: true },
  ]);
  expect((await readRules()).filter(rule => rule.source_id === source)).toEqual([]);
  await open();
  await expect(generation).toHaveText("Gemini Interactions");
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "provider-models-320-dark.png") });
  await page.keyboard.press("Escape");
  const allowModel = async allowed => {
    const policy = await readPolicy();
    const command = {
      operation_id: crypto.randomUUID(), scope_id: policy.scope_id,
      expected_source_revision: policy.source_revision, expected_revision: policy.revision,
      changes: [{ model: declared, allowed }],
    };
    expect((await postOwner(policyPath, command)).status()).toBe(200);
    expect((await readPolicy()).items.find(item => item.model === declared).allowed).toBe(allowed);
  };
  await allowModel(false);
  await expect(catalog.locator("dd")).toHaveText("2");
  await expect(verified.locator("dd")).toHaveText("0");
  await expect(row).toHaveAttribute("data-in-pool", "false");

  for (const [action, expected_revision] of [["pause", "0"], ["resume", "1"]]) {
    const lifecycle = await postOwner(`${api}admin/connections/${source}/serving`, {
      action, expected_revision, operation_id: crypto.randomUUID(),
    });
    expect(lifecycle.status()).toBe(200);
    expect((await readSource()).observed_catalog).toBeUndefined();
    if (action === "pause") expect((await postOwner(refresh)).status()).toBe(409);
  }

  const refreshed = "provider-refreshed-fixture";
  writeFixture(exchange, "catalog-refresh-ready", source);
  const changes = { at_ms: expect.any(Number), added: [refreshed], removed: [discovered] };
  await expect.poll(readSource, { timeout: 15000 }).toMatchObject({
    verified_models: [], observed_catalog: { revision: "2", models: [declared, refreshed], changes },
  });
  const latest = (await readSource()).observed_catalog;
  await page.reload();
  await open();
  await expect(modelList).toHaveAttribute("data-relay-tooltip", `Models: 2\n${declared}\n${refreshed}`);
  expect((await readPolicy()).items).toEqual([
    { model: declared, allowed: false }, { model: refreshed, allowed: true },
  ]);
  await expect(row).toHaveAttribute("data-in-pool", "false");

  writeFixture(exchange, "catalog-refresh-failure");
  await expect(catalog).toHaveAttribute("data-relay-tooltip", "Could not refresh the model list", { timeout: 15000 });
  expect(await readSource()).toMatchObject({ observed_catalog: latest, catalog_refresh_failed: true });
  await expect(modelList).toHaveAttribute("data-relay-tooltip", `Models: 2\n${declared}\n${refreshed}`);
  writeFixture(exchange, "catalog-refresh-retry");
  await expect(catalog).not.toHaveAttribute("data-relay-tooltip", "Could not refresh the model list", { timeout: 15000 });
  const retry = await readSource();
  expect(retry.catalog_refresh_failed).toBeUndefined();
  expect(retry.verified_models).toEqual([]);
  expect(retry.observed_catalog).toMatchObject({ revision: "2", models: latest.models, changes: latest.changes });
  expect(retry.observed_catalog.observed_at_ms).toBeGreaterThan(latest.observed_at_ms);
  await choose(/^Automatic$/);
  await save.click();
  await expect(dialog).toBeHidden();
  await open();
  await expect(generation).toHaveText("Automatic");
  await page.keyboard.press("Escape");
  await allowModel(true);

  const original = await readSource();
  for (const name of ["Renamed fixture", original.label]) {
    await editButton.click();
    await dialog.getByLabel("Name", { exact: true }).fill(name);
    await expect(dialog.getByLabel("New API key")).toHaveValue("");
    await save.click();
    await expect(dialog).toBeHidden();
    await expect.poll(readSource).toMatchObject({ label: name, observed_catalog: original.observed_catalog });
  }
}
