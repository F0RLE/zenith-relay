import { expect } from "@playwright/test";
import { join } from "node:path";
import { writeFixture } from "../../test-support/files.mjs";

export async function checkWebModelQualification({ page, guest, api, exchange, source, row, proof, declared, redacted }) {
  const resource = `${api}admin/connections/${source}/checks`;
  const discovered = "provider-discovered-fixture";
  const readSource = async () => {
    const { data } = await (await page.request.get(`${api}admin/connections?view=api`)).json();
    redacted(data);
    return data.items.find(item => item.id === source);
  };
  const command = model => ({
    operation_id: crypto.randomUUID(), expected_revision: "0",
    inputs: { model, max_input_bytes: 4000, max_output_tokens: 64, tokens_per_byte: 1, overhead_tokens: 0 },
  });
  const read = async (op, base = resource) => {
    const reply = await page.request.get(op ? `${base}?operation=${op}` : base);
    expect(reply.status()).toBe(200);
    expect(reply.headers()["cache-control"]).toBe("no-store");
    const { data } = await reply.json();
    redacted(data);
    return data.check;
  };
  const approve = async input => {
    const reply = await proof.post(resource, input);
    expect(reply.status()).toBe(200);
    expect((await reply.json()).data).toEqual({ applied: true, operation_id: input.operation_id });
  };
  const fixture = command(declared);
  expect((await guest.request.get(resource)).status()).toBe(401);
  expect((await proof.post(resource, fixture, { client: guest.request })).status()).toBe(401);
  expect((await proof.post(resource, fixture, { token: "0".repeat(64) })).status()).toBe(403);
  expect((await proof.post(resource + "/options", fixture)).status()).toBe(404);
  expect((await proof.post(resource, { ...fixture, endpoint: "http://127.0.0.1:1/v1" })).status()).toBe(400);
  expect((await proof.post(resource, { ...fixture, inputs: { ...fixture.inputs, max_input_bytes: 0 } })).status()).toBe(400);
  expect((await proof.post(resource, { ...fixture, expected_revision: "42" })).status()).toBe(409);
  expect(await read()).toBeNull();

  const abandoned = command("abandoned-check");
  await approve(abandoned);
  expect(await read(abandoned.operation_id)).toMatchObject({ state: "queued" });
  writeFixture(exchange, "simulate-check-interruption", abandoned.operation_id);
  await expect.poll(async () => (await read(abandoned.operation_id)).state).toBe("unconfirmed");
  expect(await read(abandoned.operation_id, `${api}admin/connections/${crypto.randomUUID()}/checks`)).toBeNull();

  const modelCount = row.locator(".owner-source-models strong");
  const editButton = row.getByRole("button", { name: /^Edit API connection: / });
  const policyPath = `${api}admin/pools/members/${source}/models`;
  const readPolicy = async () => {
    const reply = await page.request.get(policyPath);
    expect(reply.status()).toBe(200);
    return (await reply.json()).data;
  };
  const open = () => editButton.click();
  await open();
  const dialog = page.getByRole("dialog", { name: "Edit API connection", exact: true });
  const models = dialog.getByRole("tab", { name: "Models", exact: true });
  const settings = dialog.getByRole("tab", { name: "Settings", exact: true });
  const panel = dialog.getByRole("tabpanel");
  const catalog = dialog.getByRole("region", { name: "Provider models", exact: true });
  await expect(dialog.getByRole("tablist")).toHaveCSS("border-bottom-width", "0px");
  await expect(models).toBeFocused();
  await expect(panel.getByRole("status")).toHaveText("Model list not received yet");
  expect((await readPolicy()).items).toEqual([]);
  writeFixture(exchange, "start-model-worker");
  await expect(panel.getByText(discovered, { exact: true })).toBeVisible({ timeout: 15000 });
  await expect(panel.locator("time")).toHaveCount(0);
  await settings.click();
  await expect(catalog).toHaveCount(0);
  await expect(panel.getByRole("button", { name: "Check model", exact: true })).toBeVisible();
  await models.click();
  expect(await readSource()).toMatchObject({
    verified_models: [], observed_catalog: { revision: "1", models: [declared, discovered], observed_at_ms: expect.any(Number) },
    serving: { in_pool: false },
  });
  const readRules = async () => (await (await page.request.get(`${api}admin/pools/model-rules`)).json()).data.items;
  expect((await readRules()).filter(rule => rule.source_id === source)).toEqual([]);
  const modelSwitch = model => panel.getByRole("switch", { name: `Allow ${model}`, exact: true });
  const save = dialog.getByRole("button", { name: "Save", exact: true });
  await expect(modelSwitch(declared)).toBeChecked();
  await modelSwitch(declared).uncheck();
  expect((await readPolicy()).items).toEqual([
    { model: declared, allowed: true }, { model: discovered, allowed: true },
  ]);
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(editButton).toBeFocused();
  await open();
  await expect(modelSwitch(declared)).toBeChecked();
  await modelSwitch(declared).uncheck();
  await save.click();
  await expect(dialog).toBeHidden();
  expect((await readPolicy()).items).toEqual([
    { model: declared, allowed: false }, { model: discovered, allowed: true },
  ]);
  expect((await readRules()).filter(rule => rule.source_id === source)).toEqual([]);
  await open();
  await expect(modelSwitch(declared)).not.toBeChecked();
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "provider-models-320-dark.png") });
  await settings.click();
  await dialog.getByRole("button", { name: "Check model", exact: true }).press("Enter");
  const run = dialog.getByRole("button", { name: "Run check", exact: true });
  await expect(run).toBeDisabled();
  await expect(dialog.locator(`datalist option[value="${declared}"]`)).toHaveCount(1);
  await dialog.getByLabel("Model ID").fill(declared);
  for (const [label, value] of [["Max input bytes", "4000"], ["Max output tokens", "64"],
    ["Input tokens per byte", "1"], ["Extra input tokens", "0"]])
    await dialog.getByLabel(label, { exact: true }).fill(value);
  await expect(run).toBeEnabled();
  await run.scrollIntoViewIfNeeded();
  expect(await dialog.evaluate(element => {
    const { left, right, top, bottom } = element.getBoundingClientRect();
    return left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight
      && [...element.querySelectorAll(".owner-model-check input, .owner-model-check button[type=submit]")].every(control => {
        const r = control.getBoundingClientRect();
        return r.width > 0 && r.left >= left && r.right <= right && r.top >= top && r.bottom <= bottom;
      });
  })).toBe(true);
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "model-check-320-dark.png") });
  const submitted = page.waitForRequest(r => r.url() === resource && r.method() === "POST");
  let approval;
  const dropReply = async route => {
    if (approval || route.request().method() !== "POST") return route.continue();
    const reply = await route.fetch();
    expect(reply.status()).toBe(200);
    approval = (await reply.json()).data;
    await reply.dispose();
    await route.abort("failed");
  };
  await page.route(resource, dropReply);
  await run.click();
  const sent = (await submitted).postDataJSON();
  const result = dialog.locator(".owner-model-check-receipt[role=status]");
  await expect(result).toContainText(/Queued|Checking|Check passed/);
  await page.unroute(resource, dropReply);
  expect(approval).toEqual({ applied: true, operation_id: sent.operation_id });
  expect(sent.inputs).toEqual(fixture.inputs);
  const receipt = await read(sent.operation_id);
  expect(receipt).toMatchObject({ operation_id: sent.operation_id, model: declared });
  expect(["queued", "running", "verified"]).toContain(receipt.state);
  expect((await (await proof.post(resource, sent)).json()).data).toEqual(approval);
  expect((await proof.post(resource, { ...sent, inputs: { ...sent.inputs, max_output_tokens: 65 } })).status()).toBe(409);
  await expect(result).toContainText("Check passed", { timeout: 15000 });
  await models.click();
  await expect(panel.getByText(discovered, { exact: true })).toBeVisible();
  expect(await readSource()).toMatchObject({
    verified_models: [declared], observed_catalog: { revision: "1", models: [declared, discovered] },
  });
  await page.keyboard.press("Escape");
  await expect(modelCount).toHaveText("2");
  await expect(row.getByText("Outside pool", { exact: true })).toBeVisible();
  expect(await readRules()).toEqual([expect.objectContaining({ source_id: source, model: declared, admitted: false, effective: null })]);
  expect((await proof.post(resource, command(declared))).status()).toBe(409);

  await page.setViewportSize({ width: 1024, height: 760 });
  await page.emulateMedia({ colorScheme: "light" });
  await page.reload();
  await open();
  await settings.click();
  await expect(result).toContainText("Check passed");
  if (process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE)
    await page.screenshot({ path: join(process.env.RELAY_TEST_SOURCE_INTAKE_CAPTURE, "model-check-1024-light.png") });
  const missing = command("not-in-upstream-catalog");
  await approve(missing);
  await expect.poll(async () => (await read(missing.operation_id)).state, { timeout: 15000 }).toBe("not_verified");
  expect((await readSource()).observed_catalog).toMatchObject({ revision: "1", models: [declared, discovered] });
  await page.keyboard.press("Escape");
  await expect(modelCount).toHaveText("2");

  // Resuming a source cannot authorize a command for an older binding.
  const stale = command("check-before-pause");
  for (const [action, expected_revision] of [["pause", "0"], ["resume", "1"]]) {
    const lifecycle = await proof.post(`${api}admin/connections/${source}/serving`, {
      action, expected_revision, operation_id: crypto.randomUUID(),
    });
    expect(lifecycle.status()).toBe(200);
    expect((await readSource()).observed_catalog).toBeUndefined();
  }
  const refused = await proof.post(resource, stale);
  expect(refused.status()).toBe(409);
  expect((await refused.json()).error.code).toBe("model_check_changed");
  expect(await read(stale.operation_id)).toBeNull();

  const refreshed = "provider-refreshed-fixture";
  writeFixture(exchange, "catalog-refresh-ready", source);
  const changes = { at_ms: expect.any(Number), added: [refreshed], removed: [discovered] };
  await expect.poll(readSource, { timeout: 15000 }).toMatchObject({
    verified_models: [declared], observed_catalog: { revision: "2", models: [declared, refreshed], changes },
  });
  const latest = (await readSource()).observed_catalog;
  await page.reload();
  await open();
  await expect(panel.getByText(refreshed, { exact: true })).toBeVisible();
  await expect(panel.getByText(discovered, { exact: true })).toHaveCount(0);
  await expect(modelSwitch(declared)).not.toBeChecked();
  await expect(modelSwitch(refreshed)).toBeChecked();
  await expect(row.getByText("Outside pool", { exact: true })).toBeVisible();

  writeFixture(exchange, "catalog-refresh-failure");
  const error = panel.getByRole("status").filter({ hasText: "Could not refresh the model list" });
  await expect(error).toBeVisible({ timeout: 15000 });
  expect(await readSource()).toMatchObject({ observed_catalog: latest, catalog_refresh_failed: true });
  await expect(modelSwitch(refreshed)).toBeChecked();
  writeFixture(exchange, "catalog-refresh-retry");
  await expect(error).toBeHidden({ timeout: 15000 });
  const retry = await readSource();
  expect(retry.catalog_refresh_failed).toBeUndefined();
  expect(retry.observed_catalog).toMatchObject({ revision: "2", models: latest.models, changes: latest.changes });
  expect(retry.observed_catalog.observed_at_ms).toBeGreaterThan(latest.observed_at_ms);
  await modelSwitch(declared).check();
  await save.click();
  await expect(dialog).toBeHidden();
  await open();
  await expect(modelSwitch(declared)).toBeChecked();
  await page.keyboard.press("Escape");
}
