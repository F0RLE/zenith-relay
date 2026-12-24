import { expect, test, type Page } from "@playwright/test";
import { envelope } from "../support/usage";
import { workspace } from "../support/workspace";

test.beforeEach(async ({ page }) => workspace(page));

async function openContents(page: Page) {
  const nav = page.getByRole("navigation", { name: "Документация", exact: true });
  await expect(nav).toBeVisible();
  const toggle = page.getByRole("button", { name: "Содержание", exact: true });
  if (await toggle.isVisible() && await toggle.getAttribute("aria-expanded") !== "true") await toggle.press("Enter");
  return nav;
}

const fits = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth
  && [...document.querySelectorAll<HTMLElement>(".docs-sidebar a, .docs-article pre")]
    .every(element => element.scrollWidth <= element.clientWidth + 1));
async function openBranch(page: Page, name: string) {
  const nav = await openContents(page);
  const toggle = nav.getByRole("button", { name, exact: true });
  if (await toggle.getAttribute("aria-expanded") !== "true") await toggle.press("Enter");
  return nav.getByRole("list", { name, exact: true });
}

test("guide search crosses modes and jumps to specific operations, fields and errors", async ({ page }, info) => {
  await page.goto("/docs?section=image-models");
  const nav = await openContents(page);
  const search = nav.getByRole("searchbox", { name: "Поиск по документации" });
  await search.fill("nothing matches this");
  await expect(nav.getByRole("status")).toContainText("Ничего не найдено");
  await search.press("Escape");
  await expect(search).toBeFocused();
  await expect(search).toHaveValue("");
  await search.fill("POST /v1/chat/completions");
  await search.press("Enter");
  await expect(page).toHaveURL("/docs?section=chat-completions");
  await expect(page.locator("h1")).toBeFocused();
  await expect(page.locator(".docs-request")).toContainText("max_completion_tokens");
  await expect(page.locator(".docs-response")).toContainText("chat.completion");
  await openContents(page);
  await expect(search).toHaveValue("");
  await search.fill("/v1beta/interactions");
  await nav.getByRole("link", { name: /Gemini Interactions/ }).click();
  await expect(page).toHaveURL("/docs?section=gemini-interactions");
  await expect(page.locator(".docs-request")).toContainText("/v1/interactions");
  await expect(page.locator(".docs-request")).toContainText("x-goog-api-key:");
  await expect(page.locator(".docs-response")).toContainText("model_output");
  await openContents(page);
  await search.fill("429");
  await expect(nav.getByRole("link", { name: /relay_capacity/ })).toBeVisible();
  await nav.getByRole("button", { name: "Очистить поиск" }).click();
  await expect(search).toBeFocused();
  await search.fill("relay_outcome_pending");
  await search.press("Enter");
  await expect(page).toHaveURL("/docs?section=errors#relay_outcome_pending");
  await expect(page.locator("#relay_outcome_pending")).toBeFocused();
  await openContents(page);
  await search.fill("X-Request-Id");
  await search.press("ArrowDown");
  await expect(nav.locator(".docs-results a").first()).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("#request-id")).toBeFocused();
  await openContents(page);
  await search.fill("gemini");
  await expect(nav.locator(".docs-results a[href='/docs?section=gemini']")).toBeVisible();
  await expect(nav.locator(".docs-results a[href='/docs?section=nano-banana']")).toBeVisible();
  expect(await fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("guide-search.png"), animations: "disabled" });
  await search.fill("/v1/images/edits");
  await search.press("Enter");
  await expect(page).toHaveURL("/docs?section=image-edits");
  await page.goBack();
  await expect(page).toHaveURL("/docs?section=status#request-id");
});

test("policies use the operator's public texts, optional original links and support without a session", async ({ page }, info) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const calls: string[] = [];
  const external: string[] = [];
  const support = "https://support.example/help";
  const original = "https://docs.example/privacy";
  const text = "О документе\n\nЗдесь отображается текст, опубликованный владельцем сервиса.\n\nВторая часть документа.";
  await page.route("https://**", route => { external.push(route.request().url()); return route.abort(); });
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false, model_status: true,
    policy_documents: ["privacy", "terms"], policy_links: { support, privacy: original, refunds: "https://docs.example/refunds" },
  }) }));
  await page.route("**/api/hosted/v1/public/policies/*", async route => {
    const kind = route.request().url().split("/").at(-1)!;
    calls.push(kind);
    expect(await route.request().headerValue("cookie")).toBeNull();
    if (calls.length === 1) return route.fulfill({ status: 503, json: {} });
    return route.fulfill({ json: envelope({ text: kind === "privacy" ? text : `<a href="https://example.org">text</a>\n${"A".repeat(200)}` }) });
  });
  await page.context().addCookies([{ url: "http://127.0.0.1:1442", name: "private_fixture", value: "test" }]);
  await page.goto("/legal");
  const main = page.getByRole("main");
  await expect(page.getByRole("contentinfo").locator("a[aria-current=page]")).toHaveAttribute("href", "/legal");
  await expect(main.getByRole("link", { name: "Статус моделей" })).toHaveAttribute("href", "/status");
  await expect(main.getByRole("link", { name: "Связаться с поддержкой" })).toHaveAttribute("href", support);
  await expect(main.getByRole("link", { name: "Оплата и возвраты" })).toHaveAttribute("href", "https://docs.example/refunds");
  await main.getByText("Где посмотреть списание за запрос?").press("Enter");
  await expect(main.getByRole("link", { name: "Баланс и списания" })).toHaveAttribute("href", "/docs?section=billing");
  expect(calls).toEqual([]);
  expect(await fits(page)).toBe(true);
  await page.evaluate(() => document.fonts.ready);
  await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0);
  await expect(main.locator("h1")).toBeInViewport({ ratio: 1 });
  await page.screenshot({ path: info.outputPath("policies-and-support.png"), animations: "disabled", fullPage: true });
  const openDocument = async (title: string, kind: string, status: number) => {
    const response = page.waitForResponse(`**/api/hosted/v1/public/policies/${kind}`);
    await main.getByRole("link", { name: title }).click();
    expect((await response).status()).toBe(status);
  };
  await openDocument("Политика конфиденциальности", "privacy", 503);
  await expect(page).toHaveURL("/legal?document=privacy");
  await expect(main.getByRole("alert")).toContainText("Не удалось загрузить документ");
  await main.getByRole("button", { name: "Повторить" }).click();
  await expect(main.locator(".legal-text")).toHaveText(text);
  await expect(main.getByRole("link", { name: "Открыть оригинал" })).toHaveAttribute("href", original);
  const icons = main.locator(".legal-documents a > svg:first-child");
  await expect(icons).toHaveCount(3);
  expect(await icons.evaluateAll(nodes => new Set(nodes.map(node => node.getBoundingClientRect().x)).size)).toBe(1);
  await page.screenshot({ path: info.outputPath("document-reader.png"), animations: "disabled", fullPage: true });
  await openDocument("Условия использования", "terms", 200);
  await expect(main.locator(".legal-text")).toContainText("<a href=");
  await expect(main.locator(".legal-text a")).toHaveCount(0);
  expect(await fits(page)).toBe(true);
  await main.getByRole("link", { name: "Документы и поддержка" }).click();
  await expect(page).toHaveURL("/legal");
  await page.goto("/legal?document=support");
  await expect(main.locator("h1")).toHaveText("Документы и поддержка");
  expect(calls).toEqual(["privacy", "privacy", "terms"]);
  expect(external).toEqual([]);
});

test("image docs switch categories, preserve deep links and select request examples", async ({ page }, info) => {
  await page.goto("/docs?section=responses");
  const modes = page.getByRole("group", { name: "Тип API" });
  const images = modes.getByRole("link", { name: "Изображения" });
  const heading = page.getByRole("heading", { level: 1 });
  await images.press("Enter");
  await expect(page).toHaveURL("/docs?section=image-models");
  await expect(heading).toBeFocused();
  await expect(images).toHaveAttribute("aria-current", "true");
  await expect(page.locator(".docs-request")).toContainText("/v1/images/models");
  await expect(page.locator(".docs-article")).toContainText("поддержка не заявлена");
  await expect(page.locator(".docs-article").getByText("square_2k", { exact: true })).toBeVisible();
  let nav = await openContents(page);
  await expect(nav.getByRole("button", { name: "OpenAI Responses" })).toHaveCount(0);
  await expect(nav.getByRole("link", { name: "GPT Image" })).toBeVisible();
  await expect(nav.getByRole("link", { name: "Grok Imagine" })).toBeVisible();
  await nav.getByRole("link", { name: "Gemini Nano Banana" }).press("Enter");
  await expect(page).toHaveURL("/docs?section=nano-banana");
  await expect(heading).toHaveText("Gemini Nano Banana");
  await expect(page.locator(".docs-request")).toContainText("gemini-nano-banana-2.1");
  await page.getByRole("button", { name: "Python", exact: true }).press("Enter");
  await expect(page.locator(".docs-request")).toContainText("base64.b64decode");
  await expect.poll(() => fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-images.png"), animations: "disabled", fullPage: true });
  await page.goBack();
  await expect(heading).toHaveText("Доступные модели");
  await page.goBack();
  await expect(page).toHaveURL("/docs?section=responses");
  await expect(images).toBeFocused();
  await expect(modes.getByRole("link", { name: "Текст" })).toHaveAttribute("aria-current", "true");
  await page.goto("/docs?section=grok-imagine");
  await expect(heading).toHaveText("Grok Imagine");
  await expect(images).toHaveAttribute("aria-current", "true");
  nav = await openContents(page);
  await expect(nav.getByRole("link", { name: "Grok Imagine" })).toHaveAttribute("aria-current", "page");
  await expect.poll(() => fits(page)).toBe(true);
});

test("image edit docs link to the edit catalog and show a multipart request", async ({ page }, info) => {
  await page.goto("/docs?section=image-models");
  const nav = await openContents(page);
  const edit = nav.getByRole("link", { name: /Редактировать изображение/ });
  await edit.press("Enter");
  await expect(page).toHaveURL("/docs?section=image-edits");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Редактировать изображение");
  const request = page.locator(".docs-request");
  await expect(request).toContainText("/v1/images/edits");
  await expect(request).toContainText("preset=square");
  await expect(request).toContainText("image=@input.png");
  await page.getByRole("button", { name: "Python", exact: true }).press("Enter");
  await expect(request).toContainText("client.images.with_raw_response.edit");
  await expect.poll(() => fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-image-edits.png"), animations: "disabled", fullPage: true });
  await page.getByRole("link", { name: "GET /v1/images/models?operation=edit" }).press("Enter");
  await expect(page).toHaveURL("/docs?section=image-models#operation");
  await expect(page.locator("#operation")).toBeFocused();
});

test("public guides work on direct entry without a session, including narrow screens", async ({ page }, info) => {
  await page.goto("/docs");
  const title = page.getByRole("heading", { level: 1 });
  const request = page.locator(".docs-request code");
  const article = page.locator(".docs-article");
  await expect(title).toHaveText("Быстрый старт");
  await expect(page.locator(".docs-sidebar a[aria-current='page']")).toHaveAttribute("href", "/docs");
  await expect(page.locator("main a[href='/legal']")).toHaveCount(0);
  await expect(article).not.toContainText("Не добавляйте его в код сайта или Git.");
  await expect(page.locator(".docs-address code")).toHaveText(`${new URL(page.url()).origin}/v1`);
  await expect(request).toContainText("/v1/models");
  await expect(article.locator("#docs-responses-hint")).toHaveCount(0);
  expect(await fits(page)).toBe(true);
  if (info.project.name.startsWith("mobile")) {
    await page.evaluate(() => document.fonts.ready);
    const controls = await article.locator(".docs-example-toolbar button").evaluateAll(buttons =>
      buttons.map(button => button.getBoundingClientRect().toJSON()));
    expect(controls).toHaveLength(5);
    expect(controls.every(box => box.y === controls[0]!.y && box.width >= 44 && box.height >= 44)).toBe(true);
  }

  const responseStep = page.getByRole("button", { name: /^Запрос Responses/ });
  await responseStep.click();
  await expect(responseStep).toHaveAccessibleDescription("Для этого запроса выберите модель без поля wire_api.");
  await expect(request).toContainText("/v1/responses");
  await expect(request).toContainText("curl --include");
  await expect(article.locator(".docs-http-headers")).toContainText("x-request-id:");
  await expect(request).toContainText("YOUR_MODEL_ID");
  await expect(article).not.toContainText("Замените YOUR_MODEL_ID");
  await page.screenshot({ path: info.outputPath("api-guide.png"), animations: "disabled", fullPage: true });
  await page.getByRole("button", { name: "PowerShell", exact: true }).click();
  await expect(request).toContainText("Invoke-WebRequest -UseBasicParsing -Method Post");
  await expect(request).toContainText("$reply.Headers['x-request-id']");
  await page.getByRole("button", { name: "Python", exact: true }).click();
  await expect(request).toContainText('os.environ["RELAY_API_KEY"]');
  await expect(request).toContainText("reply._request_id");
  await page.getByRole("button", { name: "Node.js", exact: true }).click();
  await expect(request).toContainText("maxRetries: 0");
  await expect(request).toContainText("reply._request_id");
  expect(await fits(page)).toBe(true);

  const nav = await openContents(page);
  await nav.getByRole("link", { name: "OpenAI SDK", exact: true }).press("Enter");
  await expect(page).toHaveURL("/docs?section=sdk");
  await expect(title).toHaveText("OpenAI SDK");
  await expect(title).toBeFocused();
  await expect(page.getByRole("button", { name: "cURL", exact: true })).toHaveCount(0);
  await expect(article).not.toContainText(/Задайте RELAY_API_KEY|Замените YOUR_MODEL_ID/);
  const models = await openBranch(page, "Модели");
  await models.getByRole("link", { name: "GET Список моделей", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=models");
  await expect(page.locator(".docs-sidebar a[aria-current=page]")).toHaveAttribute("href", "/docs?section=models");
  await expect(request).toContainText("client.models.list()");
  await expect(article).not.toContainText("Пустой массив data");
  const modelReply = await article.locator(".docs-response code").textContent();
  expect(modelReply).toBe(JSON.stringify(JSON.parse(modelReply!), null, 2));
  await page.goBack();
  await expect(title).toHaveText("OpenAI SDK");
  await page.goto("/docs?section=responses");
  await expect(title).toHaveText("Создать ответ");
  await expect(article.locator(".docs-params dt").filter({ hasText: /^max_output_tokens$/ })).toBeVisible();
  await expect(article).toContainText("до 4 МиБ");
  await expect(article).toContainText("Idempotency-Key");
  await page.screenshot({ path: info.outputPath("docs-responses.png"), animations: "disabled", fullPage: true });
  const jump = article.getByRole("link", { name: "К примеру запроса", exact: true });
  if (await jump.isVisible()) {
    await jump.press("Enter");
    await expect(page).toHaveURL("/docs?section=responses#request-example");
    await expect(article.locator("#request-example")).toBeFocused();
    await expect(article.getByRole("button", { name: "Скопировать запрос" })).toBeInViewport();
  }
  await openContents(page);
  await nav.getByRole("link", { name: "Ошибки API", exact: true }).click();
  await expect(title).toHaveText("Ошибки API");
  await expect(page.locator(".docs-errors")).toContainText("relay_outcome_pending");
  await expect(page.locator(".docs-errors")).toContainText("relay_idempotency_conflict");
  await expect(page.locator(".docs-errors")).toContainText("relay_cache_not_found");
  await expect(page.locator(".docs-errors")).toContainText("relay_idempotency_key_required");
  await expect(page.locator("#relay_request_too_large")).toContainText("413");
  await expect(page.locator("#relay_websocket_upgrade_required")).toContainText("405");
  await expect(page.locator("#overloaded_error")).toContainText("error.type: overloaded_error");
  await expect(article.locator(".docs-response-status")).toHaveText(["409 Conflict", "200 OK"]);
  await expect(article.locator(".docs-response").first()).toContainText('"type": "relay_error"');
  await expect(article.locator(".docs-response").last()).toContainText("event: error");
  expect(await fits(page)).toBe(true);

  const footer = page.getByRole("contentinfo");
  await expect(footer.getByRole("link", { name: "Документация", exact: true })).toHaveAttribute("href", "/docs");
  await footer.getByRole("link", { name: "Наверх", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=errors#top");
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(0);
  await footer.getByRole("link", { name: "Документы и поддержка" }).click();
  await expect(page).toHaveURL(/\/legal$/);
  await expect(page.getByText("Владелец сервиса пока не опубликовал документы или контакты поддержки.")).toBeVisible();
  await expect(page.getByText("Где получить API-ключ?")).toBeVisible();
  await expect(page.locator("main a[href='/status']")).toHaveCount(0);
  await expect(page.locator("main a[href='/docs?section=status']")).toBeVisible();
  await expect(page.locator("main a[href^='https:']")).toHaveCount(0);
  await expect(page.locator(".landing-brand")).toHaveAttribute("href", "/");
  await page.screenshot({ path: info.outputPath("public-help.png"), animations: "disabled", fullPage: true });
});

test("Responses transports are collapsible, and related links lead to matching headings", async ({ page }) => {
  await page.goto("/docs?section=responses");
  const title = page.getByRole("heading", { level: 1 });
  const nav = await openContents(page);
  const reference = nav.getByRole("list", { name: "Справочник API", exact: true });
  const disclosure = reference.getByRole("button", { name: "OpenAI Responses", exact: true });
  const transports = reference.getByRole("list", { name: "OpenAI Responses", exact: true });
  const streamLink = transports.getByRole("link", { name: "Поток по SSE", exact: true });
  const toggle = nav.getByRole("button", { name: "Содержание", exact: true });
  const related = page.getByRole("navigation", { name: "См. также", exact: true });
  const article = page.getByRole("article");
  await expect(nav.getByRole("list", { name: "Начало работы" }).getByRole("link")).toHaveText([
    "Быстрый старт", "API-ключи", "OpenAI SDK",
  ]);
  await expect(reference.getByRole("button")).toHaveText(["Модели", "OpenAI Responses", "Anthropic Messages", "Google Gemini"]);
  await expect(disclosure).toHaveAttribute("aria-expanded", "false");
  await expect(transports).toBeHidden();
  await disclosure.press("Space");
  await expect(disclosure).toHaveAttribute("aria-expanded", "true");
  await expect(disclosure).toBeFocused();
  await expect(transports.getByRole("link", { name: "POST Создать ответ", exact: true })).toBeVisible();
  await expect(transports.getByRole("link", { name: "WS WebSocket", exact: true })).toBeVisible();
  await expect(streamLink.locator(".docs-method")).toHaveCount(0);
  await disclosure.press("Enter");
  await expect(disclosure).toHaveAttribute("aria-expanded", "false");
  await expect(transports).toBeHidden();
  await disclosure.click();
  await expect(nav.getByRole("list", { name: "Работа с API" }).getByRole("link")).toHaveText([
    "Ограничения", "Баланс и списания", "Ошибки API", "Повтор запроса",
  ]);
  await expect(reference.getByRole("link", { name: "GET Статус запроса", exact: true })).toBeVisible();
  await expect(related.getByRole("link")).toHaveText(["Поток по SSE", "WebSocket", "Подсчёт токенов", "Статус запроса"]);
  await expect(nav.locator("[aria-current=page]")).toHaveAccessibleName("POST Создать ответ");
  expect(await fits(page)).toBe(true);
  if (await toggle.isVisible()) {
    await streamLink.press("Escape");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toBeFocused();
    await openContents(page);
  }

  await streamLink.press("Enter");
  await expect(page).toHaveURL("/docs?section=streaming");
  await expect(title).toHaveText("Поток по SSE");
  await expect(title).toBeFocused();
  await expect(article.locator(".docs-endpoint")).toHaveText("POST/v1/responses");
  await expect(nav.locator("[aria-current=page]")).toHaveText("Поток по SSE");
  await expect(article.locator(".docs-parent")).toHaveText("OpenAI Responses");
  if (await toggle.isVisible()) await expect(toggle).toHaveAttribute("aria-expanded", "false");
  await related.getByRole("link", { name: "WebSocket", exact: true }).press("Enter");
  await expect(page).toHaveURL("/docs?section=websocket");
  await expect(title).toHaveText("WebSocket");
  await page.goBack();
  await expect(title).toHaveText("Поток по SSE");
  await article.locator(".docs-parent").press("Enter");
  await expect(page).toHaveURL("/docs?section=responses");
  await expect(title).toHaveText("Создать ответ");
  await openContents(page);
  await expect(disclosure).toHaveAttribute("aria-expanded", "true");
  await expect(transports.locator("a[aria-current=page]")).toHaveAccessibleName("POST Создать ответ");

  await page.goto("/docs?section=websocket");
  await openContents(page);
  await expect(disclosure).toHaveAttribute("aria-expanded", "true");
  await expect(transports.getByRole("link", { name: "WS WebSocket", exact: true })).toHaveAttribute("aria-current", "page");
  await disclosure.click();
  await expect(disclosure).toHaveAttribute("aria-expanded", "false");
  await expect(transports).toBeHidden();
  await expect(title).toHaveText("WebSocket");

  await page.goto("/docs?section=errors");
  await expect(related.getByRole("link")).toHaveText(["Статус запроса", "Повтор запроса"]);
  await related.getByRole("link", { name: "Повтор запроса", exact: true }).press("Enter");
  await expect(title).toHaveText("Повтор запроса");
  await expect(related.getByRole("link")).toHaveText(["Статус запроса", "Ошибки API"]);
});

test("status terms jump to the exact definition and highlight it once", async ({ page }, info) => {
  const section = "/docs?section=status";
  const deepLink = `${section}#accounting-settled`;
  await page.goto(section);
  const note = page.locator(".docs-notes");
  await expect(note.getByRole("link")).toHaveText(["accounting", "held", "pending", "settled", "released"]);
  const link = note.getByRole("link", { name: "settled", exact: true });
  const field = page.locator("#accounting");
  const value = field.locator("#accounting-settled");
  await expect(link).toHaveAttribute("href", deepLink);
  await expect(link).toHaveCSS("text-decoration-line", "none");
  await expect(link).toHaveCSS("border-radius", "6px");
  await expect(link).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
  await expect(field).toContainText("settled — списание учтено");
  await page.evaluate(async () => {
    await document.fonts.ready;
    window.scrollTo({ top: 96, behavior: "instant" });
  });
  await link.scrollIntoViewIfNeeded();
  await link.focus();
  const readingPosition = await page.evaluate(() => scrollY);
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(deepLink);
  await expect(value).toBeFocused();
  await expect(value).toHaveAttribute("data-docs-highlight", "");
  await expect.poll(() => field.evaluate(row => {
    const headerBottom = Math.max(...Array.from(document.querySelectorAll(".landing-header, .docs-nav-toggle"),
      item => item.getBoundingClientRect().bottom));
    const top = row.getBoundingClientRect().top;
    return top >= headerBottom && top <= headerBottom + 24;
  })).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-term-highlight.png") });
  await expect(value).not.toHaveAttribute("data-docs-highlight");

  const entries = await page.evaluate(() => history.length);
  await link.click();
  await expect(value).toHaveAttribute("data-docs-highlight", "");
  expect(await page.evaluate(() => history.length)).toBe(entries);

  await page.goBack();
  await expect(page).toHaveURL(section);
  await expect(value).not.toHaveAttribute("data-docs-highlight");
  await expect(link).toBeFocused();
  await expect(link).toBeInViewport();
  await expect.poll(async () => Math.abs(await page.evaluate(() => scrollY) - readingPosition)).toBeLessThanOrEqual(3);

  await page.goForward();
  await expect(value).toBeFocused();
  await page.reload();
  await expect(page).toHaveURL(deepLink);
  await expect(value).toHaveAttribute("data-docs-highlight", "");
  await expect(value).toBeInViewport();
  expect(await fits(page)).toBe(true);
});

test("term links open the right section and Back returns to the explanation", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/docs?section=streaming");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Поток по SSE");
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  const link = page.locator(".docs-notes").getByRole("link", { name: "relay_outcome_pending", exact: true });
  await link.scrollIntoViewIfNeeded();
  await link.focus();
  const readingPosition = await page.evaluate(() => scrollY);
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL("/docs?section=errors#relay_outcome_pending");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Ошибки API");
  const error = page.locator("#relay_outcome_pending");
  await expect(error).toBeFocused();
  await expect(error).toBeInViewport();
  await expect(error).toHaveAttribute("data-docs-highlight", "");

  await error.getByRole("link", { name: "X-Request-Id", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=status#request-id");
  await expect(page.locator("#request-id")).toBeFocused();
  await expect(page.locator("#request-id")).toContainText("meta.request_id");

  await page.goBack();
  await expect(error).toBeFocused();
  await page.goBack();
  await expect(page).toHaveURL("/docs?section=streaming");
  await expect(link).toBeFocused();
  await expect(link).toBeInViewport();
  await expect.poll(async () => Math.abs(await page.evaluate(() => scrollY) - readingPosition)).toBeLessThanOrEqual(3);
});

test("localized definitions keep the same deep links", async ({ page }, info) => {
  test.skip(info.project.name !== "desktop-light", "Language parity needs one viewport");
  const path = "/docs?section=status#accounting-settled";
  await page.goto(path);
  for (const [locale, definition] of [["en", "settled: charge recorded"], ["zh-CN", "settled 已记账"]] as const) {
    await page.evaluate(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", locale);
    await expect(page.locator("#accounting")).toContainText(definition);
    await expect(page.locator(".docs-notes").getByRole("link", { name: "settled", exact: true })).toHaveAttribute("href", path);
    await expect(page.locator("#accounting-settled")).toBeInViewport();
  }
});

test("status and streaming examples use the Hosted API", async ({ page }, info) => {
  await page.goto("/docs?section=streaming");
  const title = page.getByRole("heading", { level: 1 });
  const article = page.locator(".docs-article");
  const request = article.locator(".docs-request code");
  const contents = page.getByRole("button", { name: "Содержание", exact: true });
  await expect(title).toHaveText("Поток по SSE");
  await expect(request).toContainText("--no-buffer");
  await expect(request).toContainText('"stream": true');
  await expect(article.locator(".docs-response")).toContainText("event: response.output_text.delta");
  await expect(article.locator(".docs-response")).toContainText("event: response.completed");
  await expect(article).toContainText("relay_upstream_failed");
  expect(await fits(page)).toBe(true);
  if (await contents.isVisible()) {
    await expect(contents).toHaveAttribute("aria-expanded", "false");
    await openContents(page);
    await expect(contents).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator(".docs-sidebar a[aria-current='page']")).toBeVisible();
    expect(await fits(page)).toBe(true);
    await page.screenshot({ path: info.outputPath("docs-contents.png"), animations: "disabled", fullPage: true });
    await contents.click();
  }
  await page.screenshot({ path: info.outputPath("docs-streaming.png"), animations: "disabled", fullPage: true });
  await page.getByRole("button", { name: "Python", exact: true }).press("Enter");
  await expect(request).toContainText("client.responses.with_streaming_response.create");
  await expect(request).toContainText('reply.headers["x-request-id"]');
  await expect(request).toContainText("Stream ended before a terminal event");
  expect(await fits(page)).toBe(true);
  await page.getByRole("button", { name: "Node.js", exact: true }).click();
  await expect(request).toContainText(".withResponse()");
  await expect(request).toContainText("for await (const event of events)");
  await expect(article.locator(".docs-response")).toContainText("event: response.completed");
  expect(await fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-streaming-sdk.png"), animations: "disabled", fullPage: true });
  await article.getByRole("link", { name: "Статус запроса", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=status");
  await expect(title).toBeFocused();
  await expect(page.getByRole("button", { name: "Node.js", exact: true })).toHaveAttribute("aria-pressed", "true");
  const statusUrl = `${new URL(page.url()).origin}/api/hosted/v1/requests/REQUEST_ID/status`;
  await expect(request).toContainText(`fetch("${statusUrl}"`);
  await page.getByRole("button", { name: "Python", exact: true }).click();
  await expect(request).toContainText(`Request("${statusUrl}")`);
  expect(await fits(page)).toBe(true);
  await page.getByRole("button", { name: "cURL", exact: true }).click();
  await expect(request).toContainText(statusUrl);
  await expect(article).toContainText("Retry-After");
  await expect(article).toContainText("charge_micro_usd");
  await expect(article).toContainText("meta.request_id");
  await expect(article.locator(".docs-response")).toContainText('"charge_micro_usd": "360"');
  expect(await fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-status.png"), animations: "disabled", fullPage: true });
  await page.goBack();
  await expect(title).toHaveText("Поток по SSE");

  for (const [id, name, detail] of [
    ["keys", "API-ключи", "Authorization: Bearer YOUR_API_KEY"],
    ["limits", "Ограничения", "4 МиБ (4 194 304 байт)"],
    ["billing", "Баланс и списания", "подтверждённому расходу"],
    ["retries", "Повтор запроса", "Idempotency-Key: ${RELAY_OPERATION_ID:?}"],
  ] as const) {
    const nav = await openContents(page);
    await nav.getByRole("link", { name, exact: true }).click();
    await expect(page).toHaveURL(`/docs?section=${id}`);
    await expect(title).toHaveText(name);
    await expect(title).toBeFocused();
    await expect(article).toContainText(detail);
    if (id === "limits") await expect(article.locator(".docs-notes")).toContainText("max_output_tokens");
    if (id === "billing") await expect(article.locator(".docs-lead")).toHaveCount(0);
    expect(await fits(page)).toBe(true);
    if (await contents.isVisible()) await expect(contents).toHaveAttribute("aria-expanded", "false");
  }

  const responses = await openBranch(page, "OpenAI Responses");
  await responses.getByRole("link", { name: "WS WebSocket", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=websocket");
  await expect(title).toHaveText("WebSocket");
  await expect(article.locator(".docs-lead")).toContainText("один активный ход, даже с разными stream_id");
  await expect(request).toContainText('"X-Relay-Responses-Transport": "upstream"');
  await expect(request).toContainText("previous_response_id");
  await expect(request).toContainText('event.type !== "response.completed"');
  await expect(request).toContainText("await checkStatus(requestId)");
  await expect(request).toContainText('socket.on("close"');
  expect(await fits(page)).toBe(true);
});

test("client OpenAPI downloads from the same origin without a session", async ({ page }) => {
  await page.goto("/docs");
  const nav = await openContents(page);
  const link = nav.getByRole("link", { name: "OpenAPI (YAML)", exact: true });
  await expect(link).toHaveAttribute("href", /^\/(?!\/).*\/inference\.openapi\.yaml(?:\?.*)?$/);
  const response = await page.request.get((await link.getAttribute("href"))!);
  expect(response.ok()).toBe(true);
  const yaml = await response.text();
  for (const path of ["/api/hosted/v1/requests/{id}/status", "/v1/messages",
    "/v1beta/models/{model}:generateContent", "/v1beta/models/{model}:streamGenerateContent",
    "/v1beta/cachedContents", "/v1beta/cachedContents/{id}"]) {
    expect(yaml).toContain(`${path}:`);
  }
  const downloaded = page.waitForEvent("download");
  await link.click();
  const file = await downloaded;
  expect(file.suggestedFilename()).toBe("openapi.yaml");
  expect(await file.failure()).toBeNull();
  await expect(page).toHaveURL("/docs");
});

test("native Python snippets switch with cURL and keep the wire response visible", async ({ page }, info) => {
  await page.goto("/docs?section=messages-sse");
  const request = page.locator(".docs-request code");
  const python = page.getByRole("button", { name: "Python", exact: true });
  const curl = page.getByRole("button", { name: "cURL", exact: true });
  await expect(curl).toHaveAttribute("aria-pressed", "true");
  await python.press("Enter");
  await expect(python).toHaveAttribute("aria-pressed", "true");
  await expect(request).toContainText("client.messages.stream(");
  await expect(page.locator(".docs-response").first()).toContainText("event: message_stop");
  await expect(page.locator(".docs-response").last()).toContainText('"type":"overloaded_error"');
  expect(await fits(page)).toBe(true);

  const count = (await openBranch(page, "Google Gemini")).getByRole("link", { name: "POST Подсчёт токенов", exact: true });
  await count.click();
  await expect(page).toHaveURL("/docs?section=gemini-count");
  await expect(python).toHaveAttribute("aria-pressed", "true");
  await expect(request).toContainText("client.models.count_tokens(");
  await expect(page.locator(".docs-response")).toContainText('"totalTokens"');
  await python.scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath("docs-gemini-python.png"), animations: "disabled" });
  await curl.click();
  await expect(curl).toHaveAttribute("aria-pressed", "true");
  await expect(request).toContainText(":countTokens");
  expect(await fits(page)).toBe(true);
});

test("Claude and Gemini topics have stable links and their own examples", async ({ page }, info) => {
  await page.goto("/docs?section=messages");
  const title = page.getByRole("heading", { level: 1 });
  const article = page.locator(".docs-article");
  const request = article.locator(".docs-request code");
  const reply = article.locator(".docs-response code");
  const messages = await openBranch(page, "Anthropic Messages");
  const sse = messages.getByRole("link", { name: "Поток по SSE", exact: true });
  const cache = messages.getByRole("link", { name: "Кэш запросов", exact: true });
  const threads = messages.getByRole("link", { name: "Продолжение диалога", exact: true });
  await expect(title).toHaveText("Создать сообщение");
  await expect(messages.getByRole("link", { name: "POST Создать сообщение", exact: true })).toHaveAttribute("aria-current", "page");
  await expect(cache).toHaveAttribute("href", "/docs?section=messages-cache");
  await expect(article.locator(".docs-details")).toContainText("message_threads.json");
  await expect(request).toContainText(`${new URL(page.url()).origin}/v1/messages`);
  await expect(request).toContainText("anthropic-version: 2026-10-21");
  await expect(reply).toContainText('"stop_reason": "stop_sequence"');
  await expect(reply).toContainText('"stop_sequence": "<END>"');
  await sse.press("Enter");
  await expect(page).toHaveURL("/docs?section=messages-sse");
  await expect(title).toBeFocused();
  await expect(page.locator(".docs-sidebar a[aria-current=page]")).toHaveAttribute("href", "/docs?section=messages-sse");
  await expect(article).toContainText(/берите последнее значение каждого счётчика/i);
  await expect(article).not.toContainText(/не складывайте|не считайте/i);
  await expect(request).toContainText('"stream": true');
  await expect(reply).toHaveCount(2);
  await expect(article.locator(".docs-response-status")).toHaveText(["200 OK", "200 OK"]);
  await expect(reply.first()).toContainText("event: ping");
  await expect(reply.first()).toContainText("event: message_stop");
  await expect(reply.last()).toContainText("event: error");
  await expect(reply.last()).toContainText('"type":"overloaded_error"');
  await expect(reply.last()).not.toContainText("event: message_stop");
  expect(await fits(page)).toBe(true);
  await page.screenshot({ path: info.outputPath("docs-claude-sse.png"), animations: "disabled" });

  await openContents(page);
  await cache.press("Enter");
  await expect(page).toHaveURL("/docs?section=messages-cache");
  await expect(title).toHaveText("Кэш запросов");
  await expect(article).toContainText("токены вне кэша + запись + чтение");
  await expect(article).not.toContainText(/не складывайте|не считайте/i);
  await expect(request).toContainText('cache_control: { type: "ephemeral", ttl: "5m" }');
  await expect(reply).toContainText('"cache_creation_input_tokens": 4096');
  await expect(reply).toContainText('"cache_read_input_tokens": 4096');
  expect(await fits(page)).toBe(true);

  await page.goBack();
  await expect(title).toHaveText("Поток по SSE");
  await expect(request).toContainText('"stream": true');
  await page.goForward();
  await expect(title).toHaveText("Кэш запросов");
  await openContents(page);
  await threads.press("Enter");
  await expect(page).toHaveURL("/docs?section=messages-threads");
  await page.reload();
  await openContents(page);
  await expect(threads).toHaveAttribute("aria-current", "page");
  await expect(title).toHaveText("Продолжение диалога");
  await expect(request).toContainText('"anthropic-beta": "message-threads-2026-08-12"');
  await expect(request).toContainText('type: "continue", previous_message_id: first.id');
  await expect(reply).toContainText('"id": "msg_thread_second"');
  expect(await fits(page)).toBe(true);

  const gemini = await openBranch(page, "Google Gemini");
  await gemini.getByRole("link", { name: "POST Поток по SSE", exact: true }).click();
  await expect(title).toHaveText("Поток по SSE");
  await expect(page).toHaveURL("/docs?section=gemini-sse");
  await expect(title).toBeFocused();
  await expect(article.locator(".docs-parent")).toHaveText("Google Gemini");
  await expect(request).toContainText(":streamGenerateContent?alt=sse");
  await expect(request).toContainText("x-goog-api-key:");
  await expect(reply.first()).toContainText('"finishReason":"STOP"');
  await expect(reply.last()).toContainText('data: {"error":{"code":503,"message":"relay_outcome_pending"');
  expect(await fits(page)).toBe(true);
  await openContents(page);
  await gemini.getByRole("link", { name: "Кэш Gemini", exact: true }).press("Enter");
  await expect(page).toHaveURL("/docs?section=gemini-cache");
  await expect(title).toHaveText("Кэш Gemini");
  await expect(request).toContainText('post("/v1beta/cachedContents"');
  await expect(request).toContainText("cachedContent: name");
  await expect(article.locator(".docs-details")).toContainText("data.cache_storage.name");
  await expect(reply).toContainText('"cachedContentTokenCount": 4096');
  expect(await fits(page)).toBe(true);
  await openContents(page);
  await gemini.getByRole("link", { name: "POST Сгенерировать текст", exact: true }).click();
  await expect(page).toHaveURL("/docs?section=gemini");
  await expect(title).toHaveText("Сгенерировать текст");
  await expect(request).toContainText(":generateContent");
  await expect(reply).toContainText('"thoughtsTokenCount": 4');
});

test("examples and contents remain reachable while reading", async ({ page }, info) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/docs?section=messages");
  const example = page.locator("#request-example");
  const nav = page.locator(".docs-nav-body");
  const copy = example.getByRole("button", { name: "Скопировать запрос", exact: true });
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Создать сообщение");
  await page.screenshot({ path: info.outputPath("docs-claude.png"), animations: "disabled" });
  const width = page.viewportSize()!.width;
  if (width >= 960) {
    await page.setViewportSize({ width, height: 1600 });
    await expect(example).toHaveCSS("position", "sticky");
    const details = (await page.locator(".docs-details").boundingBox())!;
    const panel = (await example.boundingBox())!;
    expect(panel.x).toBeGreaterThan(details.x + details.width);
    expect(details.width).toBeGreaterThan(panel.width);
    await page.evaluate(() => window.scrollTo({ top: 320, behavior: "instant" }));
    await expect(copy).toBeInViewport();
    await expect(nav.getByRole("link", { name: "POST Создать сообщение", exact: true })).toBeInViewport();
    await page.setViewportSize({ width, height: 600 });
    await expect(example).toHaveCSS("position", "static");
    expect(await example.evaluate(panel => panel.scrollHeight - panel.clientHeight)).toBe(0);
  } else {
    await page.getByRole("link", { name: "К примеру запроса", exact: true }).press("Enter");
    await expect(page).toHaveURL("/docs?section=messages#request-example");
    await expect(example).toBeFocused();
    await expect(copy).toBeInViewport();
    if (width <= 700) {
      const toggle = page.getByRole("button", { name: "Содержание", exact: true });
      await expect(toggle).toBeInViewport();
      const before = await example.boundingBox();
      await toggle.press("Enter");
      await expect(toggle).toHaveAttribute("aria-expanded", "true");
      await expect(nav.getByRole("link", { name: "POST Создать сообщение", exact: true })).toBeInViewport();
      expect(await example.boundingBox()).toEqual(before);
      const panel = (await nav.boundingBox())!;
      await page.mouse.click(panel.x / 2, panel.y + 8);
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
      await expect(nav).toBeHidden();
      expect(await example.boundingBox()).toEqual(before);
    }
  }
  expect(await fits(page)).toBe(true);
});

test("both cabinets link to the API docs and keys jump directly to landing connections", async ({ page }) => {
  for (const path of ["/app/overview", "/admin/overview"]) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    const menu = page.getByRole("button", { name: "Меню", exact: true });
    if (await menu.isVisible()) await menu.click();
    const account = page.locator(".sidebar-account-nav");
    const profile = account.getByRole("link", { name: "Профиль", exact: true });
    const docsLink = account.getByRole("link", { name: "Документация API", exact: true });
    await expect(docsLink).toHaveAttribute("href", "/docs");
    // Wait for the mobile drawer to settle before comparing screen coordinates.
    await docsLink.hover();
    const profileBox = (await profile.boundingBox())!;
    const docsBox = (await docsLink.boundingBox())!;
    expect(docsBox.x).toBe(profileBox.x);
    expect(docsBox.width).toBe(profileBox.width);
    expect(docsBox.height).toBeGreaterThanOrEqual(44);
    const group = docsLink.locator("..");
    await expect(group).toHaveCSS("border-top-width", "1px");
    await expect(group).toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await expect(docsLink).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    await docsLink.click();
    await expect(page).toHaveURL("/docs");
    await expect(page.getByRole("heading", { name: "Быстрый старт", exact: true })).toBeVisible();
  }
  await page.getByRole("link", { name: "К API-ключам", exact: true }).click();
  await expect(page).toHaveURL("/app/keys");
  const guide = page.getByRole("link", { name: /Как подключить/ });
  await expect(guide).toBeVisible();
  await page.context().route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  const popup = page.waitForEvent("popup");
  await guide.click();
  const docs = await popup;
  await expect(docs).toHaveURL("/#connection");
  await expect(docs.locator("#connection-title")).toBeInViewport();
  await expect(page).toHaveURL("/app/keys");
  await docs.close();
});

test("quick start aligns its API address and key link when they fit", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/docs");
  const address = page.getByRole("button", { name: /^Скопировать адрес API:/ });
  const keys = page.getByRole("link", { name: "К API-ключам", exact: true });
  await expect(keys).toHaveAttribute("href", "/app/keys");
  await page.evaluate(() => document.fonts.ready);
  const addressBox = (await address.boundingBox())!;
  const keyBox = (await keys.boundingBox())!;
  expect(Math.min(addressBox.height, keyBox.height)).toBeGreaterThanOrEqual(44);
  const width = page.viewportSize()!.width;
  if (width === 1440) {
    expect(keyBox.y).toBeCloseTo(addressBox.y);
    expect(keyBox.x).toBeGreaterThanOrEqual(addressBox.x + addressBox.width);
  } else if (width <= 390) {
    expect(keyBox.y).toBeGreaterThan(addressBox.y);
    expect(keyBox.width).toBeCloseTo(addressBox.width);
  }
  await address.click();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`${new URL(page.url()).origin}/v1`);
  await expect(page.locator(".docs-request")).toContainText(`${new URL(page.url()).origin}/v1/models`);
  expect(await fits(page)).toBe(true);
});

test("copy uses the displayed request, and falls back to selectable text", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/docs");
  await page.getByRole("button", { name: "PowerShell", exact: true }).click();
  const request = await page.locator(".docs-request code").textContent();
  const copy = page.getByRole("button", { name: "Скопировать запрос", exact: true });
  await copy.click();
  await expect.poll(() => page.evaluate(async () => (await navigator.clipboard.readText()).replaceAll("\r\n", "\n"))).toBe(request);
  await page.evaluate(() => Object.defineProperty(navigator.clipboard, "writeText", {
    configurable: true,
    value: () => Promise.reject(new Error("Clipboard blocked")),
  }));
  await copy.click();
  const manual = page.getByRole("textbox", { name: "Скопировать запрос", exact: true });
  await expect(manual).toHaveValue(request!);
  await manual.focus();
  expect(await manual.evaluate((field: HTMLTextAreaElement) => [field.selectionStart, field.selectionEnd])).toEqual([0, request!.length]);
});
