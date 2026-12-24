import { expect } from "@playwright/test";
import { join } from "node:path";
import messages from "../../src/i18n/messages/en.json" with { type: "json" };
import { supplyPost } from "./supply-requests.mjs";
import { openWorkspaceProblem } from "./owner-navigation-flow.mjs";

const state = (revision, state, in_pool = false) => ({ revision, state, in_pool, draining: false });
const pendingChange = owner => owner.getByRole("status", { name: messages["feedback.unconfirmed"], exact: true });

async function recoveryAction(owner, { retry = false, subject } = {}) {
  const dialog = await openWorkspaceProblem(owner, messages[retry ? "feedback.failedChange" : "feedback.unconfirmed"]);
  const alert = dialog.getByRole("alert");
  if (subject) await expect(alert.getByText(subject, { exact: true })).toBeVisible();
  await expect(alert).toContainText(messages[retry ? "sourceServing.notApplied" : "sourceServing.noReply"]);
  const action = dialog.getByRole("button", { name: messages[retry ? "connections.pause" : "copy.checkResult"], exact: true });
  await expect(action).toBeEnabled();
  return action;
}

export async function checkSourceServing({ owner, customer, saved, origin, api, sourceId, ownerRead, runtime }) {
  const endpoint = api + `admin/connections/${sourceId}/serving`;
  const receiptPath = endpoint + "/receipt";
  const csrf = async () => (await ownerRead()).csrf_token;
  const postOwner = supplyPost(owner, origin, csrf);
  const read = async () => (await (await owner.request.get(api + "admin/connections")).json())
    .data.items.find(source => source.id === sourceId).serving;
  const cmd = { operation_id: crypto.randomUUID(), expected_revision: "0", action: "pause" };
  for (const path of [endpoint, receiptPath]) {
    expect((await postOwner(path, cmd, { client: customer.request })).status()).toBe(401);
    expect((await postOwner(path, cmd, { site: "https://foreign.invalid" })).status()).toBe(403);
    expect((await postOwner(path, cmd, { token: "0".repeat(64) })).status()).toBe(403);
  }
  const absent = await postOwner(receiptPath, cmd);
  expect(absent.status()).toBe(409);
  expect((await absent.json()).error.code).toBe("source_serving_not_applied");
  expect((await postOwner(endpoint + "/options", cmd)).status()).toBe(404);
  expect(await read()).toEqual(state("0", "enabled"));

  const actions = saved.getByRole("button", { name: "Actions: Test connection", exact: true });
  const copy = owner.getByRole("menuitem", { name: "Copy connection ID", exact: true });
  const pause = owner.getByRole("menuitem", { name: "Pause", exact: true });
  const focusPause = async () => {
    await actions.press("ArrowDown");
    await expect(copy).toBeFocused();
    await copy.press("ArrowDown");
    await expect(pause).toBeFocused();
  };
  const resume = owner.getByRole("menuitem", { name: "Resume", exact: true });
  const edit = saved.getByRole("button", { name: "Edit API connection: Test connection", exact: true });
  await expect(saved.getByRole("button", { name: /^(Pause|Resume)$/ })).toHaveCount(0);
  const proposed = [];
  const observe = async route => {
    proposed.push(route.request().postDataJSON());
    if (proposed.length === 1) return route.abort("failed");
    const response = await route.fetch();
    expect(response.status()).toBe(200);
    expect((await response.json()).data).toEqual({ applied: true, operation_id: proposed[0].operation_id });
    await response.dispose();
    await route.abort("failed");
  };
  await owner.route(endpoint, observe);
  try {
    // The first attempt never reaches the server. A lookup cannot apply it.
    await focusPause();
    await pause.press("Enter");
    const firstCheck = await recoveryAction(owner, { subject: "Test connection" });
    await firstCheck.click();
    const retry = await recoveryAction(owner, { retry: true, subject: "Test connection" });
    expect(await read()).toEqual(state("0", "enabled"));

    // Retrying keeps the exact intent. This time the response is lost after commit.
    await retry.click();
    const check = await recoveryAction(owner, { subject: "Test connection" });
    const lookup = owner.waitForRequest(r => r.url() === receiptPath && r.method() === "POST");
    await check.click();
    expect((await lookup).postDataJSON()).toEqual(proposed[0]);
    await expect(saved.getByRole("img", { name: "Paused", exact: true })).toBeVisible();
    await expect(saved).toHaveAttribute("data-in-pool", "false");
    expect(proposed).toHaveLength(2);
    expect(proposed[1]).toEqual(proposed[0]);
    expect(proposed[0]).toMatchObject({ expected_revision: "0", action: "pause" });
    expect(await read()).toEqual(state("1", "paused"));
  } finally {
    await owner.unroute(endpoint, observe);
  }

  const viewport = owner.viewportSize();
  for (const [width, theme] of [[320, "dark"], [1024, "light"]]) {
    await owner.setViewportSize({ width, height: 760 });
    await owner.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await owner.reload();
    await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
    await expect(edit).toBeVisible();
    await expect(edit).toHaveCSS("border-end-end-radius", "11px");
    const sidebar = owner.locator(".relay-sidebar");
    const connections = sidebar.getByRole("link", { name: "Connections", exact: true });
    if (width === 320) {
      await expect(sidebar).toBeHidden();
      const trigger = owner.getByRole("button", { name: "Menu", exact: true });
      await trigger.press("Enter");
      const drawer = owner.getByRole("dialog", { name: "Navigation" });
      await expect(drawer).toBeVisible();
      await expect(connections).toHaveAttribute("aria-current", "page");
      const logo = drawer.getByRole("link", { name: /, home$/ });
      await expect(logo).toHaveAttribute("href", "/");
      await expect(logo).toBeFocused();
      await owner.keyboard.press("Shift+Tab");
      const docs = drawer.getByRole("link", { name: "API docs", exact: true });
      await expect(docs).toHaveAttribute("href", "/docs");
      await expect(docs).toBeFocused();
      await owner.keyboard.press("Tab");
      await expect(logo).toBeFocused();
      if (process.env.RELAY_TEST_CATALOG_CAPTURE)
        await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, "owner-drawer-320-dark.png") });
      await owner.keyboard.press("Escape");
      await expect(drawer).toBeHidden();
      await expect(trigger).toBeFocused();
    } else {
      await expect(sidebar.getByRole("link", { name: /, home$/ })).toHaveAttribute("href", "/");
      await expect(connections).toHaveAttribute("aria-current", "page");
      const payments = sidebar.getByRole("link", { name: "Payment methods", exact: true });
      if (runtime) await expect(payments).toHaveCount(0);
      else await expect(payments).toHaveAttribute("href", "/admin/payment-methods");
      await expect(sidebar.getByRole("link", { name: "Pool", exact: true })).toHaveAttribute("href", "/admin/pools");
      await expect(sidebar.getByRole("link", { name: "Models", exact: true })).toHaveCount(0);
      await expect(owner.locator(".hosted-owner-page")).not.toHaveCSS("width", "680px");
      await sidebar.getByRole("button", { name: "Collapse menu" }).press("Enter");
      await expect(sidebar).toHaveCSS("width", "56px");
      await sidebar.getByRole("button", { name: "Expand menu" }).press("Space");
      await expect(sidebar).toHaveCSS("width", "232px");
    }
    expect(await owner.locator(".relay-content").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    expect(await edit.evaluate(node => {
      const box = node.getBoundingClientRect();
      return box.height >= 44 && box.left >= 0 && box.right <= innerWidth
        && document.documentElement.scrollWidth <= innerWidth;
    })).toBe(true);
    if (process.env.RELAY_TEST_CATALOG_CAPTURE)
      await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `source-paused-${width}-${theme}.png`), fullPage: true });
  }
  if (viewport) await owner.setViewportSize(viewport);
  await owner.emulateMedia({ colorScheme: null, reducedMotion: null });
  await actions.click();
  await resume.click();
  await expect(saved.getByRole("img", { name: "Source saved", exact: true })).toBeVisible();
  await expect(saved).toHaveAttribute("data-in-pool", "false");
  await focusPause();
  await pause.press("Escape");
  expect(await read()).toEqual(state("2", "enabled"));
  const replay = await postOwner(endpoint, proposed[0]);
  expect(replay.status()).toBe(200);
  expect((await replay.json()).data).toEqual({ applied: true, operation_id: proposed[0].operation_id });
  const rebound = await postOwner(receiptPath, { ...proposed[0], expected_revision: "2" });
  expect(rebound.status()).toBe(409);
  expect((await rebound.json()).error.code).toBe("source_serving_changed");
  expect(await read()).toEqual(state("2", "enabled"));
}

export async function checkSourceLifecycle({ owner, saved, origin, api, sourceId, ownerRead, models }) {
  const endpoint = api + `admin/connections/${sourceId}/serving`;
  const postOwner = supplyPost(owner, origin, async () => (await ownerRead()).csrf_token);
  const read = async () => (await (await owner.request.get(api + "admin/connections")).json())
    .data.items.find(source => source.id === sourceId);
  await owner.getByRole("link", { name: "Pool", exact: true }).click();
  const before = await read();
  expect(before.serving).toEqual(state("4", "enabled", true));
  expect(before.verified_models).toContain("fixture-text");
  const dialog = owner.getByRole("dialog");
  const edit = saved.getByRole("button", { name: "Edit Test connection", exact: true });
  const park = saved.getByRole("button", { name: "Remove from pool", exact: true });
  const confirmPark = dialog.getByRole("button", { name: "Yes, remove from pool" });
  const settings = dialog.getByRole("tab", { name: "Settings", exact: true });
  await edit.press("Enter");
  await expect(dialog.getByText("fixture-text", { exact: true })).toBeVisible();
  await settings.press("Enter");
  await expect(dialog.getByRole("button", { name: "Pause", exact: true })).toBeEnabled();
  await expect(dialog.getByRole("button", { name: "Remove from pool", exact: true })).toHaveCount(0);
  await owner.keyboard.press("Escape");
  await expect(edit).toBeFocused();
  await expect(park).toBeEnabled();
  await park.press("Enter");
  await expect(dialog.getByRole("button", { name: "Cancel", exact: true })).toBeFocused();
  await confirmPark.press("Escape");
  await expect(park).toBeFocused();
  expect(await read()).toEqual(before);
  await park.click();
  await confirmPark.click();
  await expect(saved).toHaveCount(0);
  await owner.getByRole("link", { name: "Connections", exact: true }).click();
  await owner.getByRole("button", { name: "API sources", exact: true }).click();
  await expect(saved.getByRole("img", { name: "Paused", exact: true })).toBeVisible();
  await expect(saved).toHaveAttribute("data-in-pool", "false");
  expect(await read()).toEqual({ ...before, verified_models: [], serving: state("5", "paused") });
  expect((await models()).some(m => m.model === "fixture-text")).toBe(false);

  const viewport = owner.viewportSize();
  await owner.setViewportSize({ width: 320, height: 760 });
  await owner.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await owner.reload();
  await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", "dark");
  await expect(saved.getByRole("button", { name: "Remove from pool", exact: true })).toHaveCount(0);
  const actions = saved.getByRole("button", { name: "Actions: Test connection", exact: true });
  const trashAction = owner.getByRole("menuitem", { name: "Move to trash", exact: true });
  await expect(actions).toBeEnabled();
  await actions.press("ArrowDown");
  await owner.keyboard.press("End");
  await expect(trashAction).toBeFocused();
  await trashAction.press("Escape");
  await expect(actions).toBeFocused();
  await actions.click();
  await trashAction.click();
  const confirmTrash = dialog.getByRole("button", { name: "Yes, move to trash" });
  await expect(confirmTrash).toBeEnabled();
  const inventory = api + "admin/connections?view=api";
  const outdated = route => route.fulfill({ status: 503 });
  await owner.route(inventory, outdated);
  try {
    await owner.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect(confirmTrash).toBeDisabled();
    await expect(dialog.getByRole("alert")).toBeVisible();
    await expect(owner.locator(`[data-source-id="${sourceId}"]`)).toBeVisible();
  } finally {
    await owner.unroute(inventory, outdated);
  }
  await dialog.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(confirmTrash).toBeEnabled();
  expect(await confirmTrash.evaluate(node => {
    const box = node.getBoundingClientRect();
    return box.height >= 44 && box.left >= 0 && box.right <= innerWidth
      && document.documentElement.scrollWidth <= innerWidth;
  })).toBe(true);
  if (process.env.RELAY_TEST_CATALOG_CAPTURE)
    await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, "trash-confirm-320-dark.png"), fullPage: true });
  let command;
  const cut = async route => {
    command = route.request().postDataJSON();
    const response = await route.fetch();
    expect(response.status()).toBe(200);
    expect((await response.json()).data.operation_id).toBe(command.operation_id);
    await response.dispose();
    await route.abort("failed");
  };
  await owner.route(endpoint, cut, { times: 1 });
  try {
    await confirmTrash.click();
    await expect(pendingChange(owner)).toBeVisible();
    await owner.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect(saved).toHaveCount(0);
    await owner.getByRole("button", { name: "Trash", exact: true }).click();
    await expect(saved.locator("time")).toHaveText(/^Deleted: /);
    await expect(saved.getByRole("button", { name: "Restore outside pool", exact: true })).toBeDisabled();
    const check = await recoveryAction(owner, { subject: "Test connection" });
    const lookup = owner.waitForRequest(r => r.url() === endpoint + "/receipt" && r.method() === "POST");
    await check.click();
    expect((await lookup).postDataJSON()).toEqual(command);
    expect(command).toMatchObject({ action: "trash", expected_revision: "5" });
  } finally {
    await owner.unroute(endpoint, cut);
  }
  await owner.setViewportSize({ width: 1024, height: 760 });
  await owner.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  const restore = saved.getByRole("button", { name: "Restore outside pool", exact: true });
  await expect(restore).toBeEnabled();
  await owner.reload();
  await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", "light");
  await owner.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(restore).toBeVisible();
  await expect(saved.getByRole("button")).toHaveCount(2);
  const deleted = await read();
  expect(deleted).toEqual({ ...before, verified_models: [], serving: state("6", "trashed"), trashed_at_ms: expect.any(Number) });
  await expect(saved.locator("time")).toHaveAttribute("datetime", new Date(deleted.trashed_at_ms).toISOString());
  const search = owner.getByRole("searchbox", { name: "Search connections", exact: true });
  await search.fill("missing");
  await expect(saved).toHaveCount(0);
  await search.clear();
  await expect(saved).toBeVisible();
  const reloaded = owner.waitForResponse(r => r.url() === api + "admin/connections?view=trash" && r.ok());
  await owner.getByRole("button", { name: "Refresh connections", exact: true }).click();
  await reloaded;
  if (process.env.RELAY_TEST_CATALOG_CAPTURE)
    await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, "source-trashed-1024-light.png"), fullPage: true });
  await restore.click();
  await dialog.getByRole("button", { name: "Yes, restore", exact: true }).click();
  await expect(saved).toHaveCount(0);
  await owner.getByRole("button", { name: "API sources", exact: true }).click();
  await expect(saved.getByRole("img", { name: "Paused", exact: true })).toBeVisible();
  await expect(saved).toHaveAttribute("data-in-pool", "false");
  expect(await read()).toEqual({ ...before, verified_models: [], serving: state("7", "paused") });
  expect((await postOwner(endpoint, command)).status()).toBe(200);
  await owner.getByRole("link", { name: "Pool", exact: true }).click();
  await expect(owner.getByRole("button", { name: "Members", exact: true })).toBeVisible();
  await expect(owner.getByText("fixture-text", { exact: true })).toHaveCount(0);
  await owner.getByRole("link", { name: "Connections", exact: true }).click();
  await owner.getByRole("button", { name: "API sources", exact: true }).click();
  await actions.click();
  const resumed = owner.waitForResponse(r => r.url() === endpoint && r.request().method() === "POST");
  await owner.getByRole("menuitem", { name: "Resume", exact: true }).click();
  const response = await resumed;
  expect(response.status(), response.ok() ? "Resume response" : await response.text()).toBe(200);
  await expect(saved.getByRole("img", { name: "Source saved", exact: true })).toBeVisible();
  await expect(saved).toHaveAttribute("data-in-pool", "false");
  expect(await read()).toEqual({ ...before, verified_models: [], serving: state("8", "enabled") });
  expect((await models()).some(m => m.model === "fixture-text")).toBe(false);
  if (viewport) await owner.setViewportSize(viewport);
  await owner.emulateMedia({ colorScheme: null, reducedMotion: null });
}

export async function checkSourceRemoval({ owner, saved, origin, api, sourceId, ownerRead }) {
  const endpoint = api + `admin/connections/${sourceId}/serving`;
  const postOwner = supplyPost(owner, origin, async () => (await ownerRead()).csrf_token);
  const actions = saved.getByRole("button", { name: /^Actions: / });
  const dialog = owner.getByRole("dialog");
  const remove = saved.getByRole("button", { name: "Delete permanently", exact: true });
  await expect(remove).toHaveCount(0);
  await actions.click();
  await owner.getByRole("menuitem", { name: "Move to trash", exact: true }).click();
  await dialog.getByRole("button", { name: "Yes, move to trash", exact: true }).click();
  await expect(saved).toHaveCount(0);
  await owner.getByRole("button", { name: "Trash", exact: true }).click();
  await expect(saved.locator("time")).toHaveText(/^Deleted: /);
  await remove.click();
  const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
  await expect(cancel).toBeFocused();
  await cancel.press("Escape");
  await expect(remove).toBeFocused();
  await remove.click();
  const confirm = dialog.getByRole("button", { name: "Yes, delete", exact: true });
  await expect(confirm).toBeVisible();
  if (process.env.RELAY_TEST_CATALOG_CAPTURE)
    await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, "source-remove-confirm.png"), fullPage: true });
  const sent = owner.waitForRequest(r => r.url() === endpoint && r.method() === "POST");
  await owner.route(endpoint, async route => {
    const response = await route.fetch();
    expect(response.status()).toBe(200);
    expect((await response.json()).data.operation_id).toBe(route.request().postDataJSON().operation_id);
    await response.dispose();
    await route.abort("failed");
  }, { times: 1 });
  await confirm.click();
  const command = (await sent).postDataJSON();
  expect(command).toMatchObject({ action: "remove", expected_revision: "1" });
  await expect(pendingChange(owner)).toBeVisible();
  await owner.reload();
  await expect(pendingChange(owner)).toBeVisible();
  await expect(saved).toHaveCount(0);
  await owner.getByRole("button", { name: "API sources", exact: true }).click();
  const check = await recoveryAction(owner);
  const lookup = owner.waitForResponse(r => r.url() === endpoint + "/receipt" && r.request().method() === "POST");
  await check.click();
  const receipt = await lookup;
  expect(receipt.status()).toBe(200);
  expect((await receipt.json()).data).toEqual({ applied: true, operation_id: command.operation_id });
  await expect(pendingChange(owner)).toHaveCount(0);
  await expect(saved).toHaveCount(0);
  for (const view of ["api", "trash"]) {
    const list = await owner.request.get(api + `admin/connections?view=${view}`);
    expect(list.status()).toBe(200);
    expect((await list.json()).data.items.some(source => source.id === sourceId)).toBe(false);
  }
  expect((await postOwner(endpoint, { operation_id: crypto.randomUUID(),
    expected_revision: "2", action: "restore" })).status()).toBe(404);
}
