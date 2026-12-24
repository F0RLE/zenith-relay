import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { chooseHostedLocale } from "../support/hostedLocale";
import { localeStorageKey } from "@/i18n/catalog";
import type { Locale } from "@/i18n/catalog";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

// No inherited Russian regression state: this suite exercises fresh profiles.
test.use({ storageState: { cookies: [], origins: [] }, locale: "ru-RU" });

async function choose(page: Page, locale: Locale) {
  await chooseHostedLocale(page, locale);
  await expect(page.locator(".hosted-app")).toHaveAttribute("lang", locale);
}

test("a fresh profile is English even on a Russian browser; invalid preferences fall back to English", async ({ page }) => {
  await page.goto("/app/overview");
  await expect(page.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await expect(page.locator(".hosted-app")).toHaveAttribute("lang", "en");
  await page.evaluate(key => localStorage.setItem(key, "unsupported"), localeStorageKey);
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toContainText("AI models.");
});

test("documentation relocalizes without resetting the section or code example", async ({ page }) => {
  const path = "/docs?section=responses";
  await page.goto(path);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Create a response");
  const python = page.getByRole("button", { name: "Python", exact: true });
  await python.click();
  const example = page.locator(".docs-request code");
  await expect(example).toContainText("client.responses.create");
  const code = await example.textContent();
  for (const [locale, heading, copy] of [
    ["ru", "Создать ответ", "Скопировать запрос"],
    ["zh-CN", "创建响应", "复制请求"],
  ] as const) {
    await chooseHostedLocale(page, locale);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(heading);
    await expect(page.getByRole("button", { name: copy, exact: true })).toBeVisible();
    await expect(python).toHaveAttribute("aria-pressed", "true");
    await expect(example).toHaveText(code!);
    await expect(page).toHaveURL(path);
  }
});
test("locale syncs across tabs without losing a draft, and switching works when storage is denied", async ({ page, context }) => {
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Create key", exact: true }).click();
  await page.getByLabel("Key name", { exact: true }).fill("Keep this draft");
  const other = await context.newPage();
  try {
    await workspace(other);
    await other.goto("/admin/overview");
    await choose(other, "zh-CN");
    await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
    await expect(page.getByLabel("名称", { exact: true })).toHaveValue("Keep this draft");
  } finally { await other.close(); }
  await page.addInitScript(() => { Object.defineProperty(window, "localStorage", { get() { throw new DOMException("Denied", "SecurityError"); } }); });
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await choose(page, "ru");
  await expect(page.getByRole("heading", { name: "API-ключи", exact: true })).toBeVisible();
});

test("only selected dictionaries load, failed loads preserve drafts, and retry and cache work", async ({ page }) => {
  const requests: string[] = [];
  page.on("request", request => { if (/\/messages\/(ru|zh-CN)\.json/.test(request.url())) requests.push(request.url()); });
  let failOnce = true;
  await page.route(/\/messages\/ru\.json/, async route => {
    if (failOnce) { failOnce = false; await route.abort(); }
    else await route.continue();
  });
  await page.goto("/app/keys");
  await page.getByRole("button", { name: "Create key", exact: true }).click();
  await page.getByLabel("Key name", { exact: true }).fill("Keep offline draft");
  expect(requests).toEqual([]);
  await page.evaluate(key => window.dispatchEvent(new StorageEvent("storage", { key, newValue: "ru" })), localeStorageKey);
  await expect(page.getByRole("alert")).toContainText("Could not load this language");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await expect(page.getByLabel("Key name", { exact: true })).toHaveValue("Keep offline draft");
  await page.getByRole("dialog").getByRole("button", { name: "Retry", exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", "ru");
  await expect(page.getByLabel("Название", { exact: true })).toHaveValue("Keep offline draft");
  await expect(page.getByRole("alert")).toHaveCount(0);
  expect(requests.length).toBe(2);
  expect(requests.every(url => url.includes("/ru.json"))).toBe(true);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await choose(page, "en");
  await choose(page, "ru");
  expect(requests.length).toBe(2);
  await choose(page, "zh-CN");
  expect(requests.filter(url => url.includes("/zh-CN.json"))).toHaveLength(1);
});

test("a late dictionary response cannot override a newer language choice", async ({ page }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  await page.route(/\/messages\/ru\.json/, async route => { await gate; await route.continue(); });
  await page.goto("/app/keys");
  await expect(page.getByRole("heading", { name: "API keys", exact: true })).toBeVisible();
  const requested = page.waitForRequest(/\/messages\/ru\.json/);
  await page.evaluate(key => window.dispatchEvent(new StorageEvent("storage", { key, newValue: "ru" })), localeStorageKey);
  await requested;
  try { await choose(page, "zh-CN"); } finally { release(); }
  // Await this exact resource, then a paint: no time-based race assertion.
  await page.evaluate(async () => {
    const modulePath = "/src/i18n/catalog.ts";
    const { loadLocale } = await import(modulePath);
    await loadLocale("ru");
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  });
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  await expect(page.getByRole("heading", { name: "API 密钥", exact: true })).toBeVisible();
  expect(await page.evaluate(key => localStorage.getItem(key), localeStorageKey)).toBe("zh-CN");
});
