import { expect } from "@playwright/test";
import { join } from "node:path";
import { navigateCustomer } from "./customer-shell.mjs";

export async function checkModelPublication({
  owner, customer, editor, endpoint, issue, wait, customerRate, updateDraft, repriceSupplier,
}) {
  const model = "review-text";
  const price = "Schedule price increase", removal = "Schedule model removal";
  const layouts = [[320, "dark"], [1024, "light"]];
  const shell = owner.locator(".hosted-entry");
  const themePreference = await owner.evaluate(() => localStorage.getItem("relay-hosted-theme"));
  await owner.emulateMedia({ reducedMotion: "reduce" });
  const showLayout = async (width, theme) => {
    await owner.setViewportSize({ width, height: 800 });
    if (await shell.getAttribute("data-theme") !== theme)
      await owner.locator("[data-theme-toggle]").click();
    await expect(shell).toHaveAttribute("data-theme", theme);
  };
  const schedule = name => editor.getByRole("button", { name, exact: true });
  const form = name => editor.getByRole("form", { name, exact: true });
  const date = name => form(name).getByRole("textbox", { name: "Effective date (UTC)" });
  const announce = editor.getByRole("button", { name: "Announce change", exact: true });
  const check = owner.getByRole("button", { name: "Check result", exact: true });
  const review = async (name, reason) => {
    await form(name).getByRole("textbox", { name: "Reason" }).fill(reason);
    await form(name).getByRole("button", { name: "Review change", exact: true }).click();
    await expect(editor.getByRole("region", { name, exact: true }).getByRole("button", { name: "Edit" })).toBeFocused();
    await expect(announce).toBeEnabled();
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

  // Cancellation preserves the live listing and replaces the announcement in the inbox.
  await schedule(removal).press("Enter");
  await expect(date(removal)).toBeFocused();
  await review(removal, "Fixture retirement");
  await announce.click();
  const pendingRemoval = editor.getByRole("region", { name: "Model removal scheduled" });
  await expect(pendingRemoval).toBeVisible();
  await refresh(customer);
  await expect(scheduleStamp).toHaveText(/^Removed at /);
  await expect.poll(async () => (await customerRate())?.scheduled_change?.action).toBe("withdraw");
  await notice("Model removal scheduled", /^review-text stops accepting requests at /);
  const cancel = pendingRemoval.getByRole("button", { name: "Cancel scheduled change" });
  await cancel.press("Enter");
  await expect(pendingRemoval.getByRole("button", { name: "Back" })).toBeFocused();
  await pendingRemoval.getByRole("button", { name: "Yes, cancel change" }).press("Enter");
  await expect(pendingRemoval).toHaveCount(0);
  await refresh(customer);
  await expect(scheduleStamp).toHaveCount(0);
  await expect.poll(customerRate).toEqual(before);
  await notice("Model change cancelled", /^The change to review-text scheduled for .* will not take effect\./);

  await schedule(price).press("Enter");
  const priceDate = date(price);
  await expect(priceDate).toBeFocused();
  const calendar = owner.getByRole("dialog", { name: "Effective date (UTC): choose a date" });
  const toggle = form(price).getByRole("button", { name: "Open calendar: Effective date (UTC)" });
  for (const [width, theme] of layouts) {
    await showLayout(width, theme);
    await toggle.scrollIntoViewIfNeeded();
    expect(await form(price).evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth &&
      Array.from(el.querySelectorAll("input,button")).every(field => {
        const { left, right } = field.getBoundingClientRect();
        return left >= 0 && right <= innerWidth;
      }))).toBe(true);
    await priceDate.press("ArrowDown");
    await expect(calendar).toBeVisible();
    await expect(calendar.locator("button[data-date][tabindex='0']")).toBeFocused();
    expect(await calendar.evaluate(el => {
      const { left, right, top, bottom } = el.getBoundingClientRect();
      return left >= 0 && right <= innerWidth && top >= 0 && bottom <= innerHeight && el.scrollWidth <= el.clientWidth;
    })).toBe(true);
    if (process.env.RELAY_TEST_CATALOG_CAPTURE)
      await owner.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `publication-calendar-${width}-${theme}.png`) });
    await owner.keyboard.press("Escape");
    await expect(toggle).toBeFocused();
  }
  await review(price, "Fixture rate review");
  const next = await updateDraft();
  await refresh(owner);
  await expect(editor.getByRole("alert")).toHaveText("The model or tester access changed. Review the current offer.");
  await expect(announce).toHaveCount(0);
  await expect.poll(customerRate).toEqual(before);
  await editor.getByRole("button", { name: "Edit", exact: true }).press("Enter");
  await expect(priceDate).toBeFocused();
  await expect(form(price).getByRole("textbox", { name: "Reason" })).toHaveValue("Fixture rate review");
  await review(price, "Fixture rate review");
  const reviewed = editor.getByRole("region", { name: price, exact: true });
  for (const [width, theme] of layouts) {
    await showLayout(width, theme);
    expect(await reviewed.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    if (process.env.RELAY_TEST_CATALOG_CAPTURE)
      await reviewed.screenshot({ path: join(process.env.RELAY_TEST_CATALOG_CAPTURE, `publication-review-${width}-${theme}.png`) });
  }
  await owner.evaluate(saved => {
    if (saved === null) localStorage.removeItem("relay-hosted-theme");
    else localStorage.setItem("relay-hosted-theme", saved);
  }, themePreference);

  const receipt = endpoint + "/receipt";
  const commands = [], receipts = [];
  const loseAcknowledgement = async route => {
    if (route.request().method() !== "POST") return route.continue();
    commands.push(route.request().postDataJSON());
    const response = await route.fetch();
    expect(response.status()).toBe(200);
    expect((await response.json()).data).toEqual({ applied: true, operation_id: commands[0].operation_id });
    await route.abort();
  };
  const recordReceipt = async route => {
    if (route.request().method() === "POST") receipts.push(route.request().postDataJSON());
    await route.continue();
  };
  await owner.route(endpoint, loseAcknowledgement);
  await owner.route(receipt, recordReceipt);
  try {
    await announce.press("Enter");
    await expect(check).toBeEnabled();
    await expect(editor.getByRole("region", { name: "Price increase scheduled" })).toBeVisible();
    await expect(schedule(price)).toHaveCount(0);
    await expect(announce).toHaveCount(0);
    await check.press("Enter");
    await expect(check).toHaveCount(0);
    await expect(owner.getByRole("alert")).toHaveCount(0);
    expect(commands).toHaveLength(1);
    expect(receipts).toEqual(commands);
  } finally {
    await owner.unroute(endpoint, loseAcknowledgement);
    await owner.unroute(receipt, recordReceipt);
  }
  const command = commands[0];
  expect(command).toEqual({ model, expected_revision: "2", operation_id: expect.any(String), change: {
    action: "price", scope_id: expect.any(String), review_revision: next.revision,
    effective_at_s: expect.any(Number), rates: next.rates, reason: "Fixture rate review",
  } });
  await refresh(customer);
  await expect(scheduleStamp).toHaveText(/^Price changes /);
  await expect(row.locator(".price-next")).toHaveText(/^Next: \$4\.00 \/ \$/);
  const announced = { ...before, scheduled_change: {
    action: "price", effective_at_s: command.change.effective_at_s, rates: next.rates,
  } };
  await expect.poll(customerRate).toEqual(announced);
  await notice("Model price change", /^review-text from .*: \$4 input, /);
  await repriceSupplier();
  expect(await customerRate()).toEqual(announced);

  issue("publication-announced");
  await wait("publication-due");
  await expect.poll(async () => (await customerRate())?.rates).toEqual(next.rates);
  const effective = await customerRate();
  expect(effective).toEqual({ ...before, rates: next.rates, revision: "3", effective_at_s: expect.any(Number),
    price_publication: { revision: "3", effective_at_s: effective.effective_at_s } });
  await refresh(customer);
  await expect(scheduleStamp).toHaveText(/^Price v3 · since /);
  await expect(row.getByText(/^Next: /)).toHaveCount(0);
  await refresh(owner);
  await expect(editor.getByRole("region", { name: "Price increase scheduled" })).toHaveCount(0);
}
