import { expect } from "@playwright/test";
import { navigateCustomer } from "./customer-shell.mjs";

export async function checkModelPublication({
  owner, customer, sheet, endpoint, postOwner, issue, wait, customerRate, rates, savePrices, repriceSupplier,
}) {
  const model = "review-text";
  const read = async () => {
    const response = await owner.request.get(endpoint);
    expect(response.status()).toBe(200);
    return (await response.json()).data;
  };
  const post = async (command, path = endpoint) => {
    const response = await postOwner(path, command);
    expect(response.status()).toBe(200);
    expect((await response.json()).data).toEqual({ applied: true, operation_id: command.operation_id });
  };
  await navigateCustomer(customer, "Models");
  await customer.getByRole("combobox", { name: "Model company", exact: true }).click();
  await customer.getByRole("option", { name: "OpenAI", exact: true }).click();
  const row = customer.locator(`.price-row[data-model-id="${model}"]`);
  await expect(row).toBeVisible();
  const scheduleStamp = row.locator("th time");
  const before = await customerRate();
  const refresh = async page => {
    await page.bringToFront();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  };
  const inbox = customer.getByRole("dialog", { name: "Notifications", exact: true });
  const notice = async (title, message) => {
    await customer.getByRole("button", { name: /Notifications/ }).click();
    await expect(inbox.getByRole("heading", { name: title, exact: true })).toBeVisible();
    await expect(inbox.getByText(message)).toBeVisible();
    await inbox.getByRole("button", { name: "Close notifications", exact: true }).click();
  };

  // Explicit removal and cancellation remain available through the owner API.
  const initial = await read();
  const active = initial.items.find(item => item.model === model);
  const withdrawal = { model, expected_revision: active.revision, operation_id: crypto.randomUUID(), change: {
    action: "withdraw", scope_id: active.scope_id, effective_at_s: initial.earliest_effective_at_s + 600,
    reason: "Fixture retirement",
  } };
  await post(withdrawal);
  await post(withdrawal, `${endpoint}/receipt`);
  const pending = sheet.locator(".owner-catalog-note");
  await refresh(owner);
  await expect(pending).toHaveText(/^Model removal scheduled/);
  await refresh(customer);
  await expect(scheduleStamp).toHaveText(/^Removed at /);
  await expect.poll(async () => (await customerRate())?.scheduled_change?.action).toBe("withdraw");
  await notice("Model removal scheduled", /^review-text stops accepting requests at /);
  await post({ model, expected_revision: active.revision, operation_id: crypto.randomUUID(),
    change: { action: "cancel", plan_id: withdrawal.operation_id } });
  await refresh(owner);
  await expect(pending).toHaveCount(0);
  await refresh(customer);
  await expect(scheduleStamp).toHaveCount(0);
  await expect.poll(customerRate).toEqual(before);
  await notice("Model change cancelled", /^The change to review-text scheduled for .* will not take effect\./);

  // The owner API must not create a second plan when a review is retried.
  const plannedPrice = async () => (await read()).items.find(item => item.model === model)?.pending;
  const retry = await savePrices();
  const plan = await plannedPrice();
  expect(plan).toMatchObject({ action: "price", rates, effective_at_s: expect.any(Number) });
  await retry();
  expect(await plannedPrice()).toEqual(plan);
  await refresh(owner);
  const pricePlan = sheet.getByRole("region", { name: "Price change scheduled" });
  await expect(pricePlan).toBeVisible();
  await expect(pricePlan.getByRole("button", { name: "Reschedule" })).toBeEnabled();
  await expect(pricePlan.getByRole("button", { name: "Apply now" })).toBeEnabled();
  await refresh(customer);
  await expect(scheduleStamp).toHaveCount(0);
  await expect(row.locator(".price-clock")).toBeVisible();
  const announced = { ...before, scheduled_change: { action: "price", effective_at_s: plan.effective_at_s, rates, terms: rates } };
  await expect.poll(customerRate).toEqual(announced);
  await notice("Price increase", /^review-text$/);
  await repriceSupplier();
  expect(await customerRate()).toEqual(announced);

  issue("publication-announced");
  await wait("publication-due");
  await expect.poll(async () => (await customerRate())?.rates).toEqual(rates);
  const effective = await customerRate();
  expect(effective).toEqual({ ...before, rates, terms: rates, revision: "3", effective_at_s: expect.any(Number),
    price_publication: { revision: "3", effective_at_s: effective.effective_at_s } });
  await refresh(customer);
  await expect(scheduleStamp).toHaveText(/^Price v3 · since /);
  await expect(row.locator(".price-clock")).toHaveCount(0);
  await refresh(owner);
  await expect(pricePlan).toHaveCount(0);
}
