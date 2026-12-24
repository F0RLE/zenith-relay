import { expect } from "@playwright/test";
import { join } from "node:path";
import { addPoolModel, modelAccess, openPoolModel, poolModelsTab } from "./pool-members.mjs";
import { checkLiveCatalogOrder } from "./live-catalog-order.mjs";
import { checkMemberModels } from "./member-models-flow.mjs";
import { checkModelPublication } from "./model-publication-flow.mjs";
import { checkPoolRotation } from "./pool-rotation-flow.mjs";

const model = "review-text";
const decimal = value => {
  const [whole, fraction = ""] = value.split(".");
  return `${whole}.${fraction.padEnd(12, "0")}`;
};
const prices = (input, output, cached) => ({ input: decimal(input), output: decimal(output), cached: decimal(cached) });
const aCost = prices("2", "3", "0.5"), bCost = prices("1", "6", "0.25");
const inherited = prices("2.5", "6.6", "0.625"), custom = prices("3", "9", "0.75"), fixed = prices("3", "5", "0.5");
const apiDefault = { mode: "api_default" };

async function checkModelSupply({ owner, customer, sheet, offer, backup, postOwner, customerRate, issue, wait }) {
  const path = new URL(`/api/hosted/v1/admin/models/${offer.id}/supply`, owner.url()).href;
  const read = async () => {
    const result = await owner.request.get(path);
    expect(result.status()).toBe(200);
    expect(result.headers()["cache-control"]).toBe("no-store");
    return (await result.json()).data;
  };
  expect((await customer.request.get(path)).status()).toBe(401);
  await expect(sheet.getByRole("tablist")).toHaveCount(0);
  await owner.getByRole("button", { name: "Members", exact: true }).click();
  const supply = owner.getByRole("dialog", { name: "Pool rotation settings", exact: true });
  const openSupply = async () => {
    await owner.getByRole("button", { name: "Pool rotation settings", exact: true }).click();
    await supply.getByRole("button", { name: "Model routing", exact: true }).click();
    const picker = supply.getByRole("combobox", { name: "Model", exact: true });
    if (await picker.isEnabled()) await picker.selectOption(model);
    await expect(picker).toHaveValue(model);
  };
  const closeSupply = async () => {
    await owner.keyboard.press("Escape");
    await expect(supply).toBeHidden();
  };
  const mode = supply.getByRole("combobox", { name: "Primary supply", exact: true });
  const save = supply.getByRole("button", { name: "Save", exact: true });
  const chosen = supply.getByRole("checkbox", { name: backup.source, exact: true });
  await openSupply();
  await expect(supply.getByText("Paid APIs only", { exact: true })).toBeVisible();
  await expect(supply.getByText("No subscription accounts are approved for this model.", { exact: true })).toBeVisible();
  await closeSupply();
  issue("model-supply-ready");
  await wait("model-supply-qualified");
  const published = await customerRate();
  const change = { operation_id: crypto.randomUUID(), expected_revision: "0",
    primary: "subscription", backup_sources: [backup.source_id] };
  expect((await postOwner(path, change, { token: "0".repeat(64) })).status()).toBe(403);
  expect((await postOwner(path, change, { client: customer.request })).status()).toBe(401);
  expect((await postOwner(path + "/options", change)).status()).toBe(404);
  await openSupply();
  await mode.selectOption("backup");
  await expect(save).toBeDisabled();
  await chosen.check();
  await save.click();
  await expect.poll(read).toMatchObject({ primary: "subscription", backup_sources: [backup.source_id], revision: "1" });
  await expect(save).toBeDisabled();
  expect(await customerRate()).toEqual(published);

  issue("model-supply-activated");
  await wait("model-supply-expired");
  await expect.poll(customerRate).toBeUndefined();
  await closeSupply();
  await openSupply();
  await expect(supply.getByText("No subscription accounts are approved for this model.", { exact: true })).toBeVisible();
  await mode.selectOption("subscription");
  await save.click();
  await expect.poll(read).toMatchObject({ primary: "subscription", backup_sources: [], revision: "2" });
  await expect(save).toBeDisabled();
  expect(await customerRate()).toBeUndefined();

  await mode.selectOption("api");
  await save.click();
  await expect.poll(read).toMatchObject({ primary: "api", backup_sources: [], revision: "3" });
  await expect(supply.getByText("Paid APIs only", { exact: true })).toBeVisible();
  await expect.poll(customerRate).toEqual(published);
  await closeSupply();
  await poolModelsTab(owner).click();
  await expect(sheet).toBeVisible();
}

export async function checkSellingReview({ owner, customer, rules, list, send, csrf, endpoint, postOwner, issue, wait }) {
  const admit = async name => addPoolModel(owner, name, model,
    name === "Second connection" ? `${endpoint}/${(await row(name)).id}` : undefined);
  const modelsTab = poolModelsTab(owner);
  const sheet = owner.getByRole("region", { name: model, exact: true });
  const rates = sheet.locator(".owner-current-rates");
  const cards = sheet.locator(".price-quote-card");
  const access = modelAccess(owner, model);
  const row = async (name = "Test connection", id = model) => (await rules()).find(r => r.model === id && r.source === name);
  const publishedRule = async () => {
    const active = (await rules()).filter(r => r.model === model && r.enabled);
    expect(active).toHaveLength(1);
    return active[0];
  };
  const customerRate = async () => (await list()).find(r => r.model === model);
  const update = async (r, action, fields = {}, status = 200, error) => {
    const response = await send(owner.context().request, r.id, await csrf(), {
      expected_revision: r.revision, operation_id: crypto.randomUUID(), action, ...fields,
    });
    const data = await response.json();
    expect(response.status(), data.error?.code).toBe(status);
    if (error) expect(data.error.code).toBe(error);
  };
  // A model-wide review is an owner API command, not a supplier price edit.
  // Keep the original revision and operation ID when replaying after a lost reply.
  const review = async sale_rule => {
    const rule = await row();
    const fields = { sale_rule, operation_id: crypto.randomUUID() };
    const submit = () => update(rule, "review", fields);
    await submit();
    return submit;
  };
  const fill = async (group, rate) => {
    for (const [name, key] of [["Input", "input"], ["Output", "output"], ["Cache read", "cached"]])
      await group.getByLabel(name, { exact: true }).fill(rate[key]);
  };
  const draft = expected => expect.poll(async () => (await row()).draft).toEqual(expected);
  const stale = expected => expect.poll(async () => (await row()).sale_rule.stale).toBe(expected);
  const poolUrl = new URL("/admin/pools", owner.url()).href;
  const openConnection = async (name, tab = "Purchase prices") => {
    await owner.goto(new URL("/admin/connections?tab=api", poolUrl).href);
    const card = owner.getByRole("article", { name, exact: true });
    expect(await card.getAttribute("data-source-id")).toBe((await row(name)).source_id);
    const trigger = card.getByRole("button", { name: `Edit API connection: ${name}`, exact: true });
    await trigger.press("Enter");
    const dialog = owner.getByRole("dialog", { name: "Edit API connection", exact: true });
    await expect(dialog).toBeVisible();
    await dialog.getByRole("tab", { name: tab, exact: true }).click();
    return { dialog, trigger };
  };
  const backToPool = async () => {
    await owner.goto(poolUrl);
    await modelsTab.click();
  };

  await admit("Test connection");
  const outside = await openConnection("Second connection", "Generation");
  const generation = outside.dialog.getByRole("tabpanel", { name: "Generation", exact: true });
  await expect(generation.locator('[role="note"][data-relay-tooltip*="review-text"]'))
    .toHaveAttribute("data-relay-tooltip", /(?:^|\n)review-text(?:\n|$)/);
  await outside.dialog.getByRole("tab", { name: "Purchase prices", exact: true }).click();
  await expect(outside.dialog.getByRole("form", { name: model })).toBeVisible();
  expect((await row("Second connection")).admitted).toBe(false);
  await owner.keyboard.press("Escape");
  await expect(outside.trigger).toBeFocused();

  const connection = await openConnection("Test connection");
  const reviewEditor = connection.dialog.getByRole("form", { name: model, exact: true });
  const connectionBuy = reviewEditor.getByRole("group", { name: "Purchase prices" });
  const multiplier = connection.dialog.getByLabel("Multiplier for all models, %", { exact: true });
  const setMarkup = async (name, percent) => {
    await openConnection(name, "Selling prices");
    await multiplier.fill(String(100 + percent));
    const submit = connection.dialog.locator(".source-markup-editor").getByRole("button", { name: "Save", exact: true });
    await submit.click();
    await expect(submit).toBeHidden();
    await expect.poll(async () => (await row(name)).source_markup.percent).toBe(decimal(String(percent)));
  };
  await expect(connection.dialog.locator(".owner-source-price-row")).toHaveCount(2);
  await expect(multiplier).toHaveCount(0);
  await expect(reviewEditor.getByRole("combobox", { name: "Source", exact: true })).toHaveCount(0);
  await fill(connectionBuy, aCost);
  const connectionSave = reviewEditor.getByRole("button", { name: "Save", exact: true });
  await connectionSave.click();
  await expect(connectionSave).toBeHidden();
  await expect(connectionBuy.getByLabel("Input", { exact: true })).toHaveValue("2");
  expect((await row("Second connection")).purchase).toBeNull();
  await update(await row(), "review", { sale_rule: apiDefault }, 409, "no_price_proposal");
  expect((await row()).draft).toBeNull();
  expect((await row()).source_markup).toEqual({ revision: "0", percent: null });

  await setMarkup("Test connection", 0);
  expect((await row()).source_markup).toEqual({ revision: "1", percent: decimal("0") });
  expect((await row("Test connection", "fixture-text")).source_markup).toEqual((await row()).source_markup);
  for (const [width, theme] of [[1024, "light"], [320, "dark"]]) {
    await owner.setViewportSize({ width, height: 800 });
    await owner.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await openConnection("Test connection", "Selling prices");
    await expect(owner.locator(".hosted-app")).toHaveAttribute("data-theme", theme);
    await expect(multiplier).toHaveValue("100");
    expect(await connection.dialog.evaluate(el => {
      const { left, right, top, bottom } = el.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight && el.scrollWidth <= el.clientWidth;
    })).toBe(true);
    await reviewEditor.getByLabel("Input", { exact: true }).scrollIntoViewIfNeeded();
    if (process.env.RELAY_TEST_CATALOG_CAPTURE)
      await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `connection-prices-${width}-${theme}.png`) });
  }
  await owner.setViewportSize({ width: 1024, height: 800 });
  // Keep the Members view until the model layout is ready; never render a temporary grouping.
  const layoutUrl = new URL("model-display-order", endpoint).href;
  let releaseLayout, layoutRequested;
  const layoutGate = new Promise(resolve => { releaseLayout = resolve; });
  const layoutSeen = new Promise(resolve => { layoutRequested = resolve; });
  const delayLayout = async route => {
    layoutRequested();
    await layoutGate;
    await route.continue();
  };
  await owner.route(layoutUrl, delayLayout);
  try {
    await backToPool();
    await layoutSeen;
    await expect(owner.getByRole("button", { name: "Members", exact: true })).toHaveAttribute("aria-pressed", "true");
    await expect(owner.getByRole("article", { name: "Test connection", exact: true })).toBeVisible();
    await expect(sheet).toHaveCount(0);
    releaseLayout();
    await expect(owner.getByRole("region", { name: "Models", exact: true })
      .locator('[data-group-id="catalog-openai"] [data-model-id="review-text"]')).toBeVisible();
  } finally {
    releaseLayout();
    await owner.unroute(layoutUrl, delayLayout);
  }
  await openPoolModel(owner, model);
  await expect(cards).toContainText("Test connection");
  await review(apiDefault);
  await draft(aCost);
  expect(await customerRate()).toBeUndefined();
  await update(await row(), "review", { sale_rule: apiDefault, rates: fixed }, 400, "invalid_model_rule");
  await update(await row(), "review", { sale_rule: { mode: "model_markup", percent: "0.000000000001" } },
    409, "unrepresentable_markup");
  await setMarkup("Test connection", 25);
  await stale(true);
  await update(await row(), "publish", {}, 409, "price_review_stale");
  await review(apiDefault);
  await draft(prices("2.5", "3.75", "0.625"));
  await stale(false);
  await owner.goto(poolUrl);
  await admit("Second connection");
  await stale(true);
  await openConnection("Second connection");
  await fill(connectionBuy, bCost);
  await connectionSave.click();
  await expect(connectionSave).toBeHidden();
  await setMarkup("Second connection", 10);
  const bWithDefault = await row("Second connection");
  await update(bWithDefault, "save", { source_markup: { expected_revision: "0", percent: decimal("11") } },
    409, "rule_changed");
  // A committed review replays by intent after a lost response and a supplier edit.
  const retryReview = await review(apiDefault);
  await draft(inherited);
  const selected = await row();
  await update(await row("Second connection"), "save", { purchase_rates: prices("1", "7", "0.25") });
  expect((await row()).revision).toBe(selected.revision);
  await update(selected, "publish", {}, 409, "price_review_stale");
  await retryReview();
  await stale(true);
  expect((await row()).sale_rule.revision).toBe(selected.sale_rule.revision);
  await draft(inherited);
  await update(await row("Second connection"), "save", { purchase_rates: bCost });
  await stale(true);
  await review(apiDefault);
  await draft(inherited);
  expect(await customerRate()).toBeUndefined();

  for (const theme of ["light", "dark"]) {
    await owner.emulateMedia({ colorScheme: theme, reducedMotion: "reduce" });
    await backToPool();
    await openPoolModel(owner, model);
    await expect(cards).toHaveCount(2);
    await expect(rates).toBeVisible();
    expect((await row()).sale_rule.mode).toBe("api_default");
    await expect(owner.locator(".hosted-app")).toHaveAttribute("data-theme", theme);
    for (const width of [320, 1024]) {
      await owner.setViewportSize({ width, height: 800 });
      expect(await sheet.evaluate(el => document.documentElement.scrollWidth <= innerWidth &&
        [...el.querySelectorAll("button,input,select,dd")].every(field => {
          if (!field.getClientRects().length) return true;
          const { left, right } = field.getBoundingClientRect();
          return left >= 0 && right <= innerWidth;
        }))).toBe(true);
      if (process.env.RELAY_TEST_CATALOG_CAPTURE)
        await sheet.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `selling-review-${width}-${theme}.png`) });
    }
  }

  // Defaults are connection-wide, even when edited on another model.
  const otherOffer = await row("Test connection", "fixture-text");
  await update(otherOffer, "save", { source_markup: {
    expected_revision: otherOffer.source_markup.revision, percent: null,
  } });
  await stale(true);
  await draft(inherited);
  await review({ mode: "model_markup", percent: decimal("50") });
  await draft(custom);
  const b = await row("Second connection");
  await update(b, "save", { source_markup: { expected_revision: b.source_markup.revision, percent: null } });
  await stale(false);
  expect(await customerRate()).toBeUndefined();
  await backToPool();
  await expect(access).not.toBeChecked();
  await access.click();
  await expect(access).toBeChecked();
  await openPoolModel(owner, model);
  await expect(sheet.locator('[data-component="input"] .owner-rate-reference')).toHaveText("$3");
  const listing = { model, publisher: "openai", protocol: "responses", effective_at_s: expect.any(Number),
    formats: { input: ["text"], output: ["text"] }, relay_http_features: [] };
  await expect.poll(customerRate).toEqual({ ...listing, revision: "1", rates: custom, terms: custom });
  const published = await customerRate();

  await openConnection("Test connection");
  await expect(reviewEditor.getByRole("group", { name: "Selling prices" })).toHaveCount(0);
  await connectionBuy.getByLabel("Output", { exact: true }).fill("");
  await expect(connectionSave).toBeDisabled();
  expect(await customerRate()).toEqual(published);
  await update(await publishedRule(), "save", {
    rates: { input: fixed.input, cached: fixed.cached },
  }, 400, "invalid_model_rule");
  for (const path of ["/admin/models", "/admin/pools?tab=models"]) {
    const customerGate = await customer.request.get(new URL(path, poolUrl).href, { maxRedirects: 0 });
    expect(customerGate.status()).toBe(303);
    expect(customerGate.headers().location).toBe(`/admin/login?${new URLSearchParams({ return: path })}`);
  }
  expect((await owner.goto(new URL("/admin/models", poolUrl).href)).status()).toBe(200);
  await expect(owner).toHaveURL(new URL("/admin/pools?tab=models", poolUrl).href);
  await openPoolModel(owner, model);
  // The model's publication anchor need not be the backup selected in the pool.
  await checkModelSupply({ owner, customer, sheet, offer: await publishedRule(), backup: await row(),
    postOwner, customerRate, issue, wait });
  // Templates remain a server contract, not an editor tab.
  const template = new URL(`/api/hosted/v1/admin/models/${(await row()).id}/tariff-templates`, poolUrl);
  const readTemplate = async () => (await (await owner.request.get(template.href)).json()).data;
  const publisher = (await readTemplate()).layers.find(layer => layer.layer === "publisher");
  expect(publisher.target).toBe("openai");
  const saved = await owner.request.put(template.href, {
    headers: { Origin: template.origin, "X-Relay-CSRF": await csrf() },
    data: { layer: publisher.layer, target: publisher.target, expected_revision: publisher.revision, rates: fixed },
  });
  expect(saved.status()).toBe(200);
  const { resolved } = await readTemplate();
  expect(resolved).toEqual(fixed);
  expect(await customerRate()).toEqual(published);
  await update(await publishedRule(), "save", { rates: resolved });
  await expect.poll(customerRate).toEqual({ ...listing, revision: "2", rates: fixed, terms: fixed });
  expect((await row()).sale_rule).toMatchObject({ mode: "fixed", below_cost: true });
  await draft(fixed);
  const fixedListing = await customerRate();
  await backToPool();
  await checkMemberModels({ owner, customer, endpoint, list, postOwner, source: (await row()).source_id });
  await checkPoolRotation({ owner, customer, endpoint, postOwner, list });
  await checkLiveCatalogOrder({ owner, customer, endpoint, list, csrf, issue, wait });
  await backToPool();
  await access.click();
  await expect(access).not.toBeChecked();
  expect(await customerRate()).toBeUndefined();
  const latestA = await row(), latestB = await row("Second connection");
  await update(latestA, "save", {
    source_markup: { expected_revision: latestA.source_markup.revision, percent: decimal("25") },
  });
  await update(latestB, "save", {
    source_markup: { expected_revision: latestB.source_markup.revision, percent: decimal("10") },
  });
  await update(await row(), "review", { sale_rule: apiDefault });
  await draft(inherited);
  const publications = new URL("model-publications", endpoint).href;
  const { data: schedule } = await (await owner.request.get(publications)).json();
  const active = schedule.items.find(item => item.model === model);
  const proposed = await row();
  const scheduleCommand = {
    model, operation_id: crypto.randomUUID(), expected_revision: active.revision,
    change: { action: "price", scope_id: active.scope_id, review_revision: proposed.sale_rule.revision,
      effective_at_s: schedule.earliest_effective_at_s + 600, rates: inherited, reason: "Supplier policy fixture" },
  };
  const absent = await postOwner(`${publications}/receipt`, scheduleCommand);
  expect(absent.status()).toBe(409);
  expect((await absent.json()).error.code).toBe("model_publication_not_applied");
  await update(await row("Second connection"), "save", { purchase_rates: prices("1", "7", "0.25") });
  await stale(true);
  await draft(inherited);
  expect((await row()).sale_rule.revision).toBe(proposed.sale_rule.revision);
  const outdated = await postOwner(publications, scheduleCommand);
  expect(outdated.status()).toBe(409);
  expect((await outdated.json()).error.code).toBe("price_review_stale");
  expect(await customerRate()).toBeUndefined();
  await update(await row(), "review", { sale_rule: apiDefault });
  const repriced = prices("2.5", "7.7", "0.625");
  await draft(repriced);
  await update(await row("Second connection"), "save", { purchase_rates: bCost });
  await stale(true);
  await draft(repriced);
  await update(await row(), "review", { sale_rule: apiDefault });
  await draft(inherited);
  issue("review-awaits-supplier-removal");
  await wait("review-supplier-removed");
  await stale(true);
  expect((await row("Second connection")).ready).toBe(false);
  await update(await row(), "publish", {}, 409, "price_review_stale");
  await update(await row(), "review", { sale_rule: apiDefault });
  await draft(prices("2.5", "3.75", "0.625"));
  expect(await customerRate()).toBeUndefined();
  await update(await row(), "save", { rates: fixed });
  await owner.reload();
  await expect(access).not.toBeChecked();
  await access.click();
  await expect(access).toBeChecked();
  expect(await customerRate()).toEqual(fixedListing);
  await openPoolModel(owner, model);
  const increase = prices("4", "6", "1");
  await checkModelPublication({
    owner, customer, sheet, endpoint: publications, postOwner, rates: increase,
    issue, wait, customerRate, savePrices: () => review({ mode: "model_markup", percent: decimal("100") }),
    repriceSupplier: async () => {
      // Change the basis without making the sole supplier exceed the live tariff.
      await update(await row(), "save", { purchase_rates: prices("2.25", "3.5", "0.45") });
      await stale(true);
      await draft(increase);
    },
  });
  await update(await publishedRule(), "suspend", { suspension_reason: "capacity" });
  await expect.poll(customerRate).toBeUndefined();
  issue("selling-review-checked");
}
