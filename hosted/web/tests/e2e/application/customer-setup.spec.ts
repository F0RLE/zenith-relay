import { expect, test, type Page } from "@playwright/test";
import { openFeedbackError } from "@shared/test-fixtures/feedback";
import { checkSetupStep } from "@shared/test-fixtures/setupGuide";
import type { CustomerSetup } from "@/api/customer/setup";
import { envelope, receipt } from "../support/usage";
import { workspace } from "../support/workspace";

const storage = "relay.hosted.firstSetup." + receipt.key_id;
async function setup(page: Page, step: CustomerSetup["step"]) {
  await workspace(page);
  const state = { workspace_id: receipt.key_id, step, funding: "none" as CustomerSetup["funding"], reads: 0 };
  await page.route("**/api/hosted/v1/account/setup", route => {
    expect(route.request().method()).toBe("GET");
    ++state.reads;
    return route.fulfill({ json: envelope({ workspace_id: state.workspace_id, step: state.step, funding: state.funding }) });
  });
  return state;
}

async function openMenu(page: Page) {
  const width = page.viewportSize()!.width;
  if (width < 640) {
    const menu = page.getByRole("button", { name: "Меню", exact: true });
    if (await menu.getAttribute("aria-expanded") === "false") await menu.click();
  } else if (width < 1024) {
    const trigger = page.locator(".setup-trigger");
    if (await trigger.getAttribute("aria-expanded") === "false") await trigger.click();
  }
  return page.locator(".setup-panel");
}

async function resume(page: Page) {
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
}

test("setup opens the real key form; only a successful request finishes it", async ({ page }) => {
  const state = await setup(page, "key");
  const id = receipt.key_id;
  let saved: object | undefined;
  let writes = 0;
  await page.route("**/api/hosted/v1/keys", route => {
    if (route.request().method() === "GET")
      return route.fulfill({ json: envelope({ keys: saved ? [saved] : [], next_before: null }) });
    ++writes;
    const { operation_id, name } = route.request().postDataJSON();
    saved = { id, operation_id, name, status: "active", prefix: "rlk_a19e516a9a68", replaces_key_id: null,
      expires_at_s: 1_920_000_000, last_request_at_s: null, allowed_models: null, model_policy_revision: "0" };
    state.step = "connect";
    state.funding = "top_up";
    return route.fulfill({ json: envelope({ key: saved, secret: `rlk_${id.replaceAll("-", "")}.${"c".repeat(64)}` }) });
  });
  const probes: string[] = [];
  await page.route(/\/v1\/(responses|chat\/completions|messages|images\/.*)$/, route => {
    probes.push(route.request().url());
    return route.abort();
  });
  await page.goto("/app/models");
  await expect(page.locator(".sidebar-setup")).toHaveCount(1);
  const panel = await openMenu(page);
  await (await checkSetupStep(panel, 1, expect)).click();
  await expect(page).toHaveURL("/app/keys");
  const form = page.getByRole("dialog", { name: "Новый ключ" });
  await expect(form).toBeVisible();
  expect(writes).toBe(0);
  await form.getByLabel("Название", { exact: true }).fill("Пример");
  await form.getByRole("button", { name: "Создать ключ" }).click();
  const disclosure = page.getByRole("region", { name: "Ключ создан" });
  await expect(disclosure).toBeVisible();
  await expect(panel.locator("li").nth(1)).toHaveAttribute("aria-current", "step");
  await expect(panel.locator(".setup-funding")).toBeHidden();
  await disclosure.getByRole("button", { name: "Готово" }).click();
  await disclosure.getByRole("button").last().click();
  await expect(disclosure).toHaveCount(0);
  await openMenu(page);
  const connect = await checkSetupStep(panel, 2, expect);
  await expect(panel.getByRole("link", { name: "Пополнить баланс" })).toHaveAttribute("href", "/app/profile#balance");
  await expect(connect).toHaveAttribute("href", "/#connection");
  await expect(connect).toHaveAttribute("rel", "noopener noreferrer");
  await page.context().route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  const popup = page.waitForEvent("popup");
  await connect.click();
  const guide = await popup;
  await expect(guide).toHaveURL("/#connection");
  await expect(guide.locator("#connection-title")).toBeInViewport();
  await guide.close();
  await openMenu(page);
  await checkSetupStep(panel, 2, expect);
  state.step = "request";
  state.funding = "none";
  await resume(page);
  const send = await checkSetupStep(panel, 3, expect);
  await expect(send).toHaveAttribute("href", "/docs");
  await expect(send).toHaveAttribute("target", "_blank");
  await expect(panel.locator(".setup-funding")).toHaveCount(0);
  state.step = "done";
  await resume(page);
  await expect(panel.locator('li[data-done="true"]')).toHaveCount(3);
  await expect(panel).toHaveCount(0);
  const reads = state.reads;
  await resume(page);
  await page.reload();
  await expect(page.locator(".key-open")).toBeVisible();
  await expect(panel).toHaveCount(0);
  expect(state.reads).toBe(reads);
  expect(writes).toBe(1);
  expect(probes).toEqual([]);
});

test("setup dismisses locally, reopens from Profile and can launch from the keys page", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const state = await setup(page, "key");
  await page.goto("/app/profile");
  await expect(page.locator(".sidebar-setup")).toHaveCount(1);
  const panel = await openMenu(page);
  const action = await checkSetupStep(panel, 1, expect);
  expect(await panel.evaluate(node => node.getAnimations({ subtree: true }).length)).toBe(0);
  await panel.getByRole("button", { name: "Скрыть первую настройку" }).click();
  await expect(panel).toHaveCount(0);
  expect(await page.evaluate(k => localStorage.getItem(k), storage)).toBe("off");
  const reads = state.reads;
  await page.reload();
  const open = page.getByRole("button", { name: "Показать шаги" });
  await expect(open).toBeVisible();
  expect(state.reads).toBe(reads);
  await open.click();
  await expect(action).toBeFocused();
  await action.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Новый ключ" });
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await openMenu(page);
  await action.click();
  await expect(dialog).toBeVisible();
});

test("experienced and unavailable workspaces are quiet; unknown progress is not trusted", async ({ page }) => {
  const state = await setup(page, "done");
  await page.goto("/app/profile");
  const panel = page.locator(".setup-panel");
  const open = page.getByRole("button", { name: "Показать шаги" });
  await expect(open).toBeVisible();
  await expect.poll(() => page.evaluate(k => localStorage.getItem(k), storage)).toBe("off");
  await expect(panel).toHaveCount(0);
  await open.click();
  await expect(panel).toBeVisible();
  await expect(panel.locator('li[data-done="true"]')).toHaveCount(3);
  await page.evaluate(k => localStorage.removeItem(k), storage);
  state.step = "unavailable";
  await page.reload();
  await expect.poll(() => state.reads).toBeGreaterThan(1);
  await expect(open).toHaveCount(0);
  await expect(panel).toHaveCount(0);
  state.workspace_id = receipt.request_id;
  state.step = "key";
  await page.reload();
  await expect(open).toBeVisible();
  await open.click();
  const error = await openFeedbackError(page, expect, "Показать ошибку", "Не удалось выполнить действие");
  await expect(error).toContainText("Не удалось разобрать ответ сервера");
  await expect(panel).toHaveCount(0);
  state.workspace_id = receipt.key_id;
  await error.getByRole("button", { name: "Повторить" }).click();
  await expect(panel).toBeVisible();
  await expect(page.locator(".global-feedback.error")).toHaveCount(0);
});

test("balance shortcut opens Profile; returning to an empty wallet does not mark a step done", async ({ page }) => {
  const state = await setup(page, "connect");
  state.funding = "balance";
  await page.goto("/app/models");
  await expect(page.locator(".sidebar-setup")).toHaveCount(1);
  const panel = await openMenu(page);
  await panel.getByRole("link", { name: "Проверить баланс" }).click();
  await expect(page).toHaveURL("/app/profile#balance");
  await expect(page.locator("#balance")).toBeFocused();
  await openMenu(page);
  await checkSetupStep(panel, 2, expect);
});

test("waiting for a request polls just the setup read and stops after success", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.clock.install();
  const state = await setup(page, "connect");
  let accountReads = 0;
  page.on("request", request => {
    if (new URL(request.url()).pathname === "/api/hosted/v1/account") ++accountReads;
  });
  await page.goto("/app/models");
  await expect(page.locator(".sidebar-setup")).toHaveCount(1);
  const panel = await openMenu(page);
  await checkSetupStep(panel, 2, expect);
  const before = accountReads;
  state.step = "request";
  await page.clock.fastForward(16000);
  await checkSetupStep(panel, 3, expect);
  state.step = "done";
  await page.clock.fastForward(16000);
  await expect(panel.locator('li[data-done="true"]')).toHaveCount(3);
  await page.clock.fastForward(4000);
  await expect(panel).toHaveCount(0);
  const reads = state.reads;
  await page.clock.fastForward(30000);
  expect(accountReads).toBe(before);
  expect(state.reads).toBe(reads);
});

test("a new workspace waits for key creation without polling and a collapsed guide returns focus", async ({ page }) => {
  await page.clock.install();
  const state = await setup(page, "key");
  await page.goto("/app/keys");
  await expect(page.locator(".sidebar-setup")).toHaveCount(1);
  await page.clock.fastForward(31000);
  expect(state.reads).toBe(1);
  await page.setViewportSize({ width: 750, height: 410 });
  const trigger = page.locator(".setup-trigger");
  await expect(trigger).toBeVisible();
  await trigger.scrollIntoViewIfNeeded();
  await trigger.press("Enter");
  const panel = page.locator(".setup-panel");
  const action = await checkSetupStep(panel, 1, expect);
  await expect(action).toBeFocused();
  await expect(panel).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
  await expect(panel).toBeHidden();
  await trigger.click();
  await page.locator(".hosted-tools").click({ position: { x: 1, y: 1 } });
  await expect(panel).toBeHidden();
});

test("the compact setup panel keeps its hover pointer aligned to the trigger", async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 700 });
  const state = await setup(page, "connect");
  state.funding = "top_up";
  await page.goto("/app/keys");
  const trigger = page.locator(".setup-trigger");
  await trigger.hover();
  const hint = page.getByRole("tooltip");
  await expect(hint).toHaveAttribute("data-placement", "right");
  const size = await hint.evaluate(el => getComputedStyle(el, "::before").width);
  await trigger.click();
  const guide = page.locator(".setup-panel");
  await expect(hint).toHaveCount(0);
  const checkPointer = async () => {
    await expect(guide).toBeInViewport({ ratio: 1 });
    await expect(guide).toHaveCSS("overflow", "visible");
    await expect.poll(() => guide.evaluate(el => {
      const arrow = getComputedStyle(el, "::before");
      const button = document.querySelector(".setup-trigger")!.getBoundingClientRect();
      const box = el.getBoundingClientRect();
      return {
        aligned: Math.abs(box.top + parseFloat(arrow.top) - button.top - button.height / 2) < 2,
        onLeft: parseFloat(arrow.left) < 0 && box.left > button.right,
        width: arrow.width, content: arrow.content,
      };
    })).toEqual({ aligned: true, onLeft: true, width: size, content: '""' });
  };
  await checkPointer();
  await page.setViewportSize({ width: 750, height: 410 });
  await checkPointer();
  await page.locator(".sidebar-navigation").evaluate(el => { el.scrollTop = el.scrollHeight; });
  await checkPointer();
  await page.setViewportSize({ width: 1200, height: 800 });
  await expect(trigger).toBeHidden();
  await expect(guide).toBeVisible();
  await expect.poll(() => guide.evaluate(el => getComputedStyle(el, "::before").content)).toBe("none");
});
