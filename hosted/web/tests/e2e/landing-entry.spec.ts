import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";

function clientNavigation(page: Page) {
  const compact = page.viewportSize()!.width <= 640;
  const connection = page.locator("#connection");
  const control = connection.getByRole(compact ? "combobox" : "tablist", { name: "Клиенты и инструменты" });
  const item = (name: string) => control.getByRole(compact ? "option" : "tab", { name, exact: true });
  return {
    compact, control,
    choices: control.getByRole(compact ? "option" : "tab"),
    panel: (name: string) => connection.getByRole(compact ? "region" : "tabpanel", { name, exact: true }),
    choose: (name: string) => compact ? control.selectOption({ label: name }) : item(name).click(),
    keyboard: (name: string) => compact ? control : item(name),
    selected: (name: string) => compact ? expect(control.locator("option:checked")).toHaveText(name) : expect(item(name)).toHaveAttribute("aria-selected", "true"),
  };
}

async function visibleHeading(page: Page, id: string) {
  const heading = page.locator(`#${id}`).getByRole("heading").first();
  await expect(heading).toBeInViewport({ ratio: 1 });
  await expect.poll(() => heading.evaluate(element =>
    element.getBoundingClientRect().top - document.querySelector(".landing-header")!.getBoundingClientRect().bottom,
  )).toBeGreaterThanOrEqual(-1);
}

test("landing opens the cabinet directly without a guide or real requests", async ({ page, baseURL }, testInfo) => {
  const external: string[] = [], errors: string[] = [];
  const origin = new URL(baseURL!).origin;
  page.on("request", request => { if (new URL(request.url()).origin !== origin) external.push(request.url()); });
  page.on("pageerror", error => errors.push(error.message));
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Нейросети. В ваших приложениях.");
  await expect(page.getByRole("img", { name: /^Схема подключения:/ })).toBeVisible();
  await expect(page.locator(".landing-hero")).not.toContainText(/демо|образец|в разработке|прототип/i);
  await expect(page.getByRole("link", { name: "Начать", exact: true })).toHaveAttribute("href", "/app/overview");
  await expect(page.getByRole("link", { name: "Начать", exact: true }).locator("svg")).toHaveAttribute("data-icon", "arrow-right");
  const dashboard = page.getByRole("banner").getByRole("link", { name: "В кабинет", exact: true });
  await expect(dashboard).toHaveClass(/\bkey-secondary\b/);
  await expect(dashboard.locator("svg")).toHaveCount(0);
  const pricing = page.locator('.landing-actions a[href="#pricing"]');
  await expect(pricing).toBeVisible();
  await expect(pricing.locator("svg")).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: testInfo.outputPath("landing.png") });
  await page.getByRole("link", { name: "Начать", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator("body")).not.toHaveCSS("overflow", "hidden");
  await expect(page.getByRole("button", { name: "Баланс: 42,80 USD", exact: true })).toBeVisible();
  await expect(page).not.toHaveURL(/welcome=/);
  await page.reload();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.goto("/"); await page.getByRole("link", { name: "Начать", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(errors).toEqual([]); expect(external).toEqual([]);
});

for (const [name, landingUrl] of [["Начать", "/"], ["В кабинет", "/?client=relay"]] as const) {
  test(`${name}: keep the landing visible until the cabinet is ready`, async ({ page }) => {
    const previewModule = "**/src/preview/PreviewApp.tsx*";
    const gate = Promise.withResolvers<void>();
    await page.route(previewModule, async route => {
      await gate.promise;
      await route.continue();
    });
    await page.goto(landingUrl);
    const landing = page.locator(".landing-home");
    const heading = landing.getByRole("heading", { level: 1 });
    const hero = landingUrl === "/";
    const section = page.locator(hero ? "#top" : "#connection");
    if (!hero) await visibleHeading(page, "connection");
    await page.evaluate(() => document.fonts.ready);
    const top = (await section.boundingBox())!.y;
    const requested = page.waitForRequest(previewModule);
    try {
      const link = landing.getByRole("link", { name, exact: true });
      if (hero) await link.press("Enter");
      else {
        // The sticky link is already visible; locator.click() can scroll it into view again.
        const { x, y, width, height } = (await link.boundingBox())!;
        await page.mouse.click(x + width / 2, y + height / 2);
      }
      await requested;
      await expect(page).toHaveURL(landingUrl);
      await expect(heading).toBeVisible();
      await expect(page.locator(".integration-unavailable, .relay-shell")).toHaveCount(0);
    } finally {
      gate.resolve();
    }
    await expect(page).toHaveURL("/app/overview");
    await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
    await expect(page.locator("#hosted-content")).toBeFocused();
    await page.goBack();
    await expect(page).toHaveURL(landingUrl);
    await expect(heading).toBeVisible();
    await expect.poll(async () => Math.abs((await section.boundingBox())!.y - top)).toBeLessThanOrEqual(2);
    await page.goForward();
    await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  });
}

test("removed guide cannot be enabled by legacy links", async ({ page }) => {
  for (const path of ["/app/overview?welcome=1", "/preview.html?welcome=1", "/admin/overview?welcome=1"]) {
    await page.goto(path);
    await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.locator(".getting-started, .welcome-dialog")).toHaveCount(0);
    await expect(page.locator("body")).not.toHaveCSS("overflow", "hidden");
    expect(await page.evaluate(() => sessionStorage.getItem("relay-hosted-preview:welcome-dismissed"))).toBeNull();
  }
});

test("disabled session storage does not prevent direct entry", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, "sessionStorage", { get() { throw new DOMException("Storage denied", "SecurityError"); } });
  });
  await page.goto("/preview.html?welcome=1");
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("unintegrated sign-in routes never invent a customer or owner session", async ({ page }) => {
  for (const path of ["/login", "/admin/login"]) {
    await page.goto(path);
    await expect(page.getByText("Вход, баланс и использование требуют подключения к серверу. Пока страница работает локально.", { exact: true })).toBeVisible();
    await expect(page.locator(".relay-shell")).toHaveCount(0);
    await expect(page.getByRole("link", { name: "На главную", exact: true })).toHaveAttribute("href", "/");
  }
});

test("section deep links preserve theme on direct cabinet entry", async ({ page }) => {
  await page.route("**/public/models", route => route.fulfill({ status: 503 }));
  await page.goto("/#connection");
  await visibleHeading(page, "connection");
  const originalTheme = await page.locator(".relay-app").evaluate(element => getComputedStyle(element).colorScheme);
  const nextTheme = originalTheme === "dark" ? "light" : "dark";
  await page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ }).click();
  await expect(page.locator(".relay-app")).toHaveCSS("color-scheme", nextTheme);
  await expect(page.getByRole("link", { name: "В кабинет", exact: true })).toHaveAttribute("href", "/app/overview");
  await page.getByRole("link", { name: "В кабинет", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Обзор", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.locator(".relay-app")).toHaveCSS("color-scheme", nextTheme);
  await page.reload(); await expect(page.locator(".relay-app")).toHaveCSS("color-scheme", nextTheme);
  await page.goto("/#contacts");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await expect(page.getByRole("contentinfo")).toBeInViewport({ ratio: .99 });
});

test("landing theme and direct entry work without browser storage", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, "localStorage", { get() { throw new DOMException("Storage denied", "SecurityError"); } });
  });
  await page.goto("/");
  const originalTheme = await page.locator(".relay-app").evaluate(element => getComputedStyle(element).colorScheme);
  await page.getByRole("button", { name: /^(Dark|Light) theme$/ }).click();
  await expect(page.locator(".relay-app")).not.toHaveCSS("color-scheme", originalTheme);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.getByRole("link", { name: "Get started", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("woven diagram retains all geometry and is still under reduced motion", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await expect(page.locator("html")).toHaveCSS("scroll-snap-type", "none");
  await expect(page.locator(".weave-thread")).toHaveCount(66);
  await expect(page.locator(".weave-request")).toHaveCount(9);
  await expect(page.locator(".request-weave")).toHaveAttribute("data-motion", "paused");
  for (const path of await page.locator(".weave-request").all()) await expect(path).toHaveCSS("animation-name", "none");
  const before = await page.locator(".weave-request").evaluateAll(elements => elements.map(element => getComputedStyle(element).strokeDashoffset));
  await page.waitForTimeout(160);
  expect(await page.locator(".weave-request").evaluateAll(elements => elements.map(element => getComputedStyle(element).strokeDashoffset))).toEqual(before);
  await expect(page.locator(".weave-labels")).toHaveText("Ваше приложениеRelayМодель");
  await expect(page.locator(".landing-header .landing-brand strong")).toHaveText("Relay Hosted");
  await expect(page.locator(".ascii-flow, canvas")).toHaveCount(0);
});

test("woven strands fit vertically without clipping at short and wide sizes", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  const viewport = page.viewportSize()!;
  const sizes = [viewport, { width: viewport.width, height: viewport.width <= 360 ? 568 : 600 }];
  if (viewport.width > 1000) sizes.push({ width: 2560, height: 1440 });
  for (const size of sizes) {
    await page.setViewportSize(size);
    const envelope = await page.locator(".request-weave-art").evaluate(element => {
      const art = element.getBoundingClientRect();
      const stage = element.parentElement!.getBoundingClientRect();
      const strokes = Array.from(element.querySelectorAll("path"), path => {
        const rect = path.getBoundingClientRect();
        const matrix = path.getScreenCTM()!;
        const halfStroke = parseFloat(getComputedStyle(path).strokeWidth) * Math.max(Math.abs(matrix.a), Math.abs(matrix.d)) / 2;
        return { top: rect.top - halfStroke, bottom: rect.bottom + halfStroke };
      });
      const labels = document.querySelector(".weave-labels")!.getBoundingClientRect();
      return {
        artTop: art.top, artBottom: art.bottom, stageTop: stage.top,
        top: Math.min(...strokes.map(stroke => stroke.top)),
        bottom: Math.max(...strokes.map(stroke => stroke.bottom)),
        labelsTop: labels.top,
      };
    });
    expect(envelope.top).toBeGreaterThan(envelope.artTop);
    expect(envelope.top).toBeGreaterThan(envelope.stageTop);
    expect(envelope.bottom).toBeLessThan(envelope.artBottom);
    expect(envelope.artBottom).toBeLessThanOrEqual(envelope.labelsTop - 8);
  }
});

test("mobile weave labels leave room for an installation name", async ({ page }) => {
  test.skip(page.viewportSize()!.width > 700, "Mobile layout");
  await page.goto("/");
  const labels = page.locator(".weave-labels");
  await labels.locator("strong").evaluate(element => { element.textContent = "Atelier Cloud"; });
  await page.evaluate(() => document.fonts.ready);
  const layout = await labels.evaluate(row => {
    const [input, brand, output] = Array.from(row.children, label => {
      const text = document.createRange();
      text.selectNodeContents(label);
      return text.getBoundingClientRect();
    });
    const center = row.querySelector("strong")!;
    return {
      brandFits: center.scrollWidth <= center.clientWidth,
      before: brand!.left - input!.right,
      after: output!.left - brand!.right,
      above: row.getBoundingClientRect().top - row.parentElement!.querySelector("svg")!.getBoundingClientRect().bottom,
    };
  });
  expect(layout.brandFits).toBe(true);
  expect(layout.before).toBeGreaterThanOrEqual(8);
  expect(layout.after).toBeGreaterThanOrEqual(8);
  expect(layout.above).toBeGreaterThanOrEqual(8);
});

test("request strokes are spread across each weave band", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/");
  const bands = await page.locator(".weave-band").evaluateAll(groups => groups.map(group => {
    const threads = Array.from(group.querySelectorAll(".weave-thread"), path => path.getAttribute("d"));
    const requests = Array.from(group.querySelectorAll(".weave-request"));
    return {
      thirds: requests.map(path => Math.floor(3 * threads.indexOf(path.getAttribute("d")) / threads.length)).sort(),
      phases: requests.map(path => getComputedStyle(path).strokeDashoffset),
    };
  }));
  expect(bands.map(band => band.thirds)).toEqual([[0, 1, 2], [0, 1, 2], [0, 1, 2]]);
  expect(new Set(bands.flatMap(band => band.phases)).size).toBe(9);

  await page.emulateMedia({ reducedMotion: "no-preference" });
  await expect(page.locator(".request-weave")).toHaveAttribute("data-motion", "running");
  const offsets = await page.locator(".weave-request").evaluateAll(paths => Promise.all(paths.map(async path => {
    const animation = path.getAnimations()[0]!;
    animation.pause();
    await animation.ready;
    const duration = Number(animation.effect!.getTiming().duration);
    return [0, .25, .5, .75].map(progress => {
      animation.currentTime = duration * progress;
      return parseFloat(getComputedStyle(path).strokeDashoffset);
    });
  })));
  for (const samples of offsets) {
    samples.forEach((position, index) => expect(samples[0]! - position).toBeCloseTo(25 * index));
  }
});

test("the three weave bands meet above the Relay label", async ({ page }) => {
  await page.goto("/");
  const crossing = await page.locator(".weave-band > .weave-thread:nth-of-type(12)").evaluateAll(paths => {
    const label = document.querySelector(".weave-labels > strong")!.getBoundingClientRect();
    return paths.map(path => {
      const strand = path as SVGPathElement;
      const x = new DOMPoint(label.x + label.width / 2, label.y).matrixTransform(strand.getScreenCTM()!.inverse()).x;
      let start = 0, end = strand.getTotalLength();
      while (end - start > 0.01) {
        const mid = (start + end) / 2;
        if (strand.getPointAtLength(mid).x < x) start = mid;
        else end = mid;
      }
      return strand.getPointAtLength((start + end) / 2).y;
    });
  });
  expect(crossing).toHaveLength(3);
  expect(Math.max(...crossing) - Math.min(...crossing)).toBeLessThan(1);
});

test("request strokes travel linearly without theme resets and pause offscreen", async ({ page }) => {
  await page.setViewportSize({ width: page.viewportSize()!.width, height: 600 });
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.goto("/");
  const diagram = page.locator(".request-weave"), packet = page.locator(".weave-request").first();
  await expect(diagram).toHaveAttribute("data-motion", "running");
  await expect(packet).toHaveCSS("animation-timing-function", "linear");
  const offset = await packet.evaluate(element => getComputedStyle(element).strokeDashoffset);
  await expect.poll(() => packet.evaluate(element => getComputedStyle(element).strokeDashoffset)).not.toBe(offset);
  await diagram.hover();
  const time = await packet.evaluate(element => Number(element.getAnimations()[0]!.currentTime));
  await page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ }).click();
  expect(await packet.evaluate(element => Number(element.getAnimations()[0]!.currentTime))).toBeGreaterThan(time);
  await page.keyboard.press("End");
  await expect.poll(() => diagram.locator("svg").evaluate(element => element.getBoundingClientRect().bottom)).toBeLessThanOrEqual(0);
  await expect(diagram).toHaveAttribute("data-motion", "paused");
  await expect(packet).toHaveCSS("animation-play-state", "paused");
  const paused = await packet.evaluate(async element => {
    // CSS pause has a pending frame; sample only after the browser commits it.
    await Promise.all(element.getAnimations().map(animation => animation.ready));
    return getComputedStyle(element).strokeDashoffset;
  });
  await page.waitForTimeout(180);
  expect(await packet.evaluate(element => getComputedStyle(element).strokeDashoffset)).toBe(paused);
  await page.getByRole("link", { name: /Наверх$/ }).click();
  await expect(diagram).toHaveAttribute("data-motion", "running");
  await page.emulateMedia({ reducedMotion: "reduce" });
  await expect(diagram).toHaveAttribute("data-motion", "paused");
  await expect(packet).toHaveCSS("animation-name", "none");
});

test("landing has three sections in one document with a compact footer in the last", async ({ page }) => {
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/");
  expect(await page.locator(".landing-main > section").evaluateAll(sections => sections.map(section => section.id)))
    .toEqual(["top", "pricing", "connection"]);
  const main = page.getByRole("main");
  await expect(main.getByRole("heading", { level: 2 })).toHaveText([pricesTitle, "Способы подключения"]);
  const connection = main.getByRole("region", { name: "Способы подключения", exact: true });
  await expect(connection.locator(".landing-connection-inner").getByRole("link")).toHaveCount(0);
  await clientNavigation(page).selected("SDK");
  const heading = (await connection.getByRole("heading", { level: 2 }).boundingBox())!;
  const section = (await connection.boundingBox())!;
  expect(heading.x + heading.width / 2).toBeCloseTo(section.x + section.width / 2);
  await expect(connection.getByRole("heading", { level: 2 })).toHaveCSS("text-align", "center");
  const footer = page.getByRole("contentinfo");
  await expect(footer.getByRole("heading")).toHaveCount(0);
  await expect(footer.getByRole("link")).toHaveText(["Документация", "Документы и поддержка", "Наверх"]);
  await expect(footer.getByRole("link", { name: "Документация", exact: true })).toHaveAttribute("href", "/docs");
  await expect(footer.getByRole("link", { name: "Документы и поддержка" })).toHaveAttribute("href", "/legal");
  await expect(footer.getByRole("link", { name: "Наверх" })).toHaveAttribute("href", "#top");
  await expect(page.locator(".landing dialog")).toHaveCount(0);
  await expect(main.getByRole("table")).toHaveAccessibleName(pricesTitle);
  await expect(main.getByRole("table")).toHaveAccessibleDescription(previewTextUnit);
  await expect(page.locator("html")).toHaveCSS("scroll-snap-type", "none");
  await footer.getByRole("link", { name: "Документация", exact: true }).press("Enter");
  await expect(page).toHaveURL(/\/docs$/);
  await expect(page.getByRole("heading", { level: 1, name: "Быстрый старт" })).toBeVisible();
});

test("connection examples switch by keyboard, copy without sending, and fit the landing", async ({ page }, testInfo) => {
  const requests: string[] = [];
  page.on("request", request => {
    if (new URL(request.url()).pathname.startsWith("/v1/")) requests.push(request.url());
  });
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/#connection");
  const connection = page.getByRole("region", { name: "Способы подключения", exact: true });
  const tab = (name: string) => connection.getByRole("tab", { name, exact: true });
  const clients = clientNavigation(page);
  const formats = connection.getByRole("tablist", { name: "Форматы примеров" });
  const snippet = (name: string) => connection.getByRole("tabpanel", { name, exact: true }).locator("code");
  const copy = connection.getByRole("button", { name: "Скопировать пример" });
  const api = clients.panel("SDK");
  await expect(clients.choices).toHaveText(["SDK", "Relay Desktop", "ChatGPT", "Claude Code", "Claude Desktop", "OpenCode", "Kilo Code", "Antigravity CLI", "Images API", "Другие клиенты"]);
  await expect(api.getByRole("tab")).toHaveText(["cURL", "Node.js", "Python"]);
  await expect(api.getByRole("tablist")).toHaveCount(1);
  await expect(api.getByRole("list")).toHaveCount(0);
  const listBox = (await clients.control.boundingBox())!;
  const panelBox = (await api.boundingBox())!;
  expect(listBox.y + listBox.height).toBeLessThanOrEqual(panelBox.y);
  expect(listBox.x).toBe(panelBox.x);
  expect(await clients.control.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  if (!clients.compact) {
    const rows = await clients.choices.evaluateAll(tabs => tabs.map(tab => tab.getBoundingClientRect().top));
    expect(new Set(rows).size).toBe(listBox.width > 1040 ? 1 : 2);
    const last = (await clients.choices.last().boundingBox())!;
    expect(last.x + last.width).toBeLessThanOrEqual(listBox.x + listBox.width);
  }
  const sample = api.locator(".landing-format-panel:visible");
  await expect(sample.getByRole("button", { name: "Скопировать пример" })).toHaveCount(1);
  const buttonBox = (await copy.boundingBox())!;
  const sampleBox = (await sample.boundingBox())!;
  expect(buttonBox.y).toBeGreaterThanOrEqual(sampleBox.y);
  expect(sampleBox.x + sampleBox.width - buttonBox.x - buttonBox.width).toBeLessThanOrEqual(16);
  const firstLine = (await sample.locator(".landing-code-line").first().boundingBox())!;
  expect(firstLine.y).toBeLessThan(buttonBox.y + buttonBox.height);
  expect(firstLine.x + firstLine.width).toBeLessThanOrEqual(buttonBox.x);
  expect((await formats.getByRole("tab", { name: "cURL" }).boundingBox())!.y).toBe((await tab("Python").boundingBox())!.y);
  await expect(tab("cURL")).toHaveAttribute("aria-selected", "true");
  const curl = snippet("cURL");
  await expect(curl).toContainText("curl 'https://relay.example/v1/responses'");
  await expect(curl).toContainText("Bearer YOUR_API_KEY");
  await expect(curl).toContainText('"model": "YOUR_MODEL_ID"');
  await expect(curl).toContainText('"max_output_tokens": 128');
  await expect(curl.locator(".landing-code-key")).toContainText(["--data-binary", '"model"']);
  await copy.click();
  expect((await page.evaluate(() => navigator.clipboard.readText())).replaceAll("\r\n", "\n")).toBe(await curl.textContent());
  await expect(api.locator("p")).toHaveCount(0);
  await page.screenshot({ path: testInfo.outputPath("landing-connection.png") });
  await tab("cURL").press("ArrowRight");
  await expect(tab("Node.js")).toBeFocused();
  await expect(snippet("Node.js")).toContainText("client.responses.create(");
  await expect(snippet("Node.js")).toContainText("maxRetries: 0");
  await tab("Node.js").press("ArrowRight");
  await expect(tab("Python")).toBeFocused();
  await expect(snippet("Python")).toContainText("client.responses.create(");
  await copy.click();
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied.replaceAll("\r\n", "\n")).toBe(await snippet("Python").textContent());
  expect(copied).toContain('api_key="YOUR_API_KEY"');
  expect(copied).toContain("max_retries=0");
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
  await tab("cURL").click();
  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, "writeText", { value: () => Promise.reject(new Error("Clipboard denied")) });
  });
  await copy.click();
  await expect(connection.getByRole("textbox")).toHaveValue(await curl.textContent() ?? "");
  await clients.keyboard("SDK").press("End");
  await clients.selected("Другие клиенты");
  await expect(clients.keyboard("Другие клиенты")).toBeFocused();
  await clients.keyboard("Другие клиенты").press("Home");
  await clients.selected("SDK");
  await clients.keyboard("SDK").press(clients.compact ? "ArrowDown" : "ArrowRight");
  await expect(clients.keyboard("Relay Desktop")).toBeFocused();
  await expect(clients.panel("Relay Desktop").getByRole("link", { name: "API-ключи в кабинете Relay Hosted" })).toHaveAttribute("href", "/app/keys");
  await connection.getByRole("button", { name: "Скопировать адрес API" }).press("Enter");
  const manualAddress = connection.getByRole("textbox", { name: "Скопировать адрес API" });
  await expect(manualAddress).toHaveValue("https://relay.example/v1");
  await expect(manualAddress).toBeFocused();
  expect(await manualAddress.evaluate((el: HTMLInputElement) => el.value.slice(el.selectionStart!, el.selectionEnd!))).toBe("https://relay.example/v1");
  await clients.keyboard("Relay Desktop").press("Home");
  await expect(clients.keyboard("SDK")).toBeFocused();
  await expect(tab("cURL")).toHaveAttribute("aria-selected", "true");
  await expect(connection.getByRole("textbox")).toHaveCount(0);
  expect(requests).toEqual([]);
});

test("client guides open inline with their setup methods and copyable examples", async ({ page }, testInfo) => {
  test.skip(!["desktop-light", "mobile-dark"].includes(testInfo.project.name), "Check wide and narrow guide layouts");
  const unexpected: string[] = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (url.pathname.startsWith("/v1/") || (url.protocol.startsWith("http") && url.hostname !== "127.0.0.1")) unexpected.push(url.href);
  });
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto("/?client=kilocode");
  await visibleHeading(page, "connection");
  const connection = page.locator("#connection");
  const clients = clientNavigation(page);
  const guide = connection.locator(".landing-example");
  const code = () => guide.locator("code:visible");
  await clients.selected("Kilo Code");
  await expect(clients.keyboard("Kilo Code")).toBeInViewport({ ratio: .99 });
  await expect(guide.getByRole("listitem").first()).toContainText("VS Code");
  await expect(guide.getByRole("listitem").nth(1)).toContainText(/Provider API.*OpenAI Responses/);
  for (const [name, text, fragment] of [["Kilo Code", "OpenAI Responses", "/v1"], ["Claude Code", "Anthropic Messages", "claude --model YOUR_MODEL_ID"], ["ChatGPT", "codex --profile hosted", 'env_key = "RELAY_API_KEY"'], ["OpenCode", "opencode.jsonc", "openai-compatible/responses"], ["Images API", "RELAY_OPERATION_ID", "/v1/images/generations"], ["Antigravity CLI", "Gemini API", "agy"]] as const) {
    await clients.choose(name);
    await expect(guide).toContainText(text);
    await expect(guide.locator('a[href*="client=sdk"]')).toHaveCount(0);
    await expect(code()).toContainText(fragment);
    await expect(guide.getByRole("listitem").first()).toBeVisible();
    if (name === "Images API") {
      await expect(guide.getByRole("link", { name: "Выбрать модель для изображений" })).toHaveAttribute("href", "/docs?section=image-models");
      await expect(code()).toContainText('"Idempotency-Key": os.environ["RELAY_OPERATION_ID"]');
    }
    await guide.getByRole("button", { name: name === "Kilo Code" ? "Скопировать адрес API" : "Скопировать пример" }).click();
    expect((await page.evaluate(() => navigator.clipboard.readText())).replaceAll("\r\n", "\n")).toEqual(await code().textContent());
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
    if (name === "ChatGPT") {
      await expect(page).toHaveURL(/[?&]client=codex(?:&|$)/);
      await expect(guide.getByRole("tab", { name: "Codex CLI", exact: true })).toHaveAttribute("aria-selected", "true");
      await page.screenshot({ path: testInfo.outputPath("guide-codex.png") });
    }
    if (name === "Claude Code" || name === "Antigravity CLI") {
      const isClaude = name === "Claude Code";
      const protocol = isClaude ? "Anthropic Messages" : "Gemini API";
      const modelsPath = isClaude ? "/v1/models" : "/v1beta/models";
      for (const shell of ["Bash", "PowerShell"]) {
        const auth = isClaude
          ? (shell === "Bash" ? "Authorization: Bearer ${MESSAGES_API_KEY:?}" : 'Authorization = "Bearer $env:MESSAGES_API_KEY"')
          : (shell === "Bash" ? "x-goog-api-key: ${GEMINI_GATEWAY_KEY:?}" : "'x-goog-api-key' = $env:GEMINI_GATEWAY_KEY");
        const version = shell === "Bash" ? "anthropic-version: 2026-10-21" : "'anthropic-version' = '2026-10-21'";
        await guide.getByRole("tab", { name: "CLI", exact: true }).click();
        await guide.getByRole("radio", { name: shell, exact: true }).click();
        const variable = isClaude ? "ANTHROPIC_BASE_URL" : "GOOGLE_GEMINI_BASE_URL";
        await expect(code()).toContainText(shell === "Bash" ? `${variable}="` : `$env:${variable} = $env:`);
        if (isClaude) await expect(guide).toContainText("JetBrains");
        else await expect(guide).toContainText('"modelProvider": "gemini"');
        await guide.getByRole("tab", { name: protocol, exact: true }).click();
        await expect(code()).toContainText(isClaude ? "/v1/messages" : "/v1beta/models/YOUR_MODEL_ID:generateContent");
        await expect(code()).toContainText(auth);
        if (isClaude) await expect(code()).toContainText(version);
        await expect(code()).toContainText(isClaude ? '"messages"' : '"contents"');
        await expect(code()).not.toContainText(/\/responses|RELAY_API_KEY|relay\.example/);
        await guide.getByRole("tab", { name: "Ключ и модели" }).click();
        await expect(code()).toContainText(modelsPath);
        await expect(code()).toContainText(auth);
        if (isClaude) await expect(code()).toContainText(version);
      }
      await guide.getByRole("tab", { name: "CLI", exact: true }).click();
      await expect(code()).toContainText(isClaude ? "$env:ANTHROPIC_API_KEY = $env:MESSAGES_API_KEY" : "$env:GEMINI_API_KEY = $env:GEMINI_GATEWAY_KEY");
      await expect(code()).not.toContainText("RELAY_API_KEY");
      await expect(code()).toHaveText(isClaude ? /claude --model YOUR_MODEL_ID$/ : /\bagy$/);
    }
  }
  await page.reload();
  await clients.selected("Antigravity CLI");
  await page.goto("/?client=claude");
  await clients.selected("Claude Code");
  await clients.choose("Claude Desktop");
  await expect(page).toHaveURL(/\?client=claude-desktop$/);
  await page.reload();
  await clients.selected("Claude Desktop");
  await expect(guide.getByRole("listitem")).toHaveText([/Configure Third-Party Inference/, /Gateway.*Static API key.*Anthropic Messages/, /Models.*Apply Changes/]);
  await expect(guide).not.toContainText(/relay\.example|RELAY_API_KEY|claude --model/);
  await connection.locator(".landing-connection-workspace").screenshot({ path: testInfo.outputPath("claude-desktop-guide.png") });
  await clients.choose("Relay Desktop");
  const desktopGuide = clients.panel("Relay Desktop");
  await expect(desktopGuide.getByRole("tablist")).toHaveCount(0);
  const steps = desktopGuide.getByRole("listitem");
  await expect(steps).toHaveText([
    /API-ключи в кабинете Relay Hosted.*создайте ключ.*скопируйте.*сохранённый/i,
    /Скачайте и установите Relay Desktop/,
    /На устройстве.*Подключения.*Источники API.*Добавить источник.*Свой API.*имя, адрес и ключ/,
  ]);
  await expect(steps.nth(0).getByRole("link")).toHaveAttribute("href", "/app/keys");
  await expect(steps.nth(1).getByRole("link")).toHaveAttribute("href", "https://github.com/F0RLE/zenith-relay/releases/latest");
  await expect(desktopGuide.locator("img")).toHaveCount(0);
  await expect(desktopGuide.getByRole("term")).toHaveText(["Через пул", "Напрямую"]);
  await expect(desktopGuide.getByRole("definition")).toHaveText([
    /Добавить в пул.*Доступ.*Локальный API.*Запустить API.*Пул.*Подключить.*выберите приложение/,
    "На карточке источника нажмите «Запустить» и выберите приложение из списка доступных.",
  ]);
  const firstRequest = desktopGuide.getByText("В приложении выберите модель и отправьте первый запрос.");
  await expect(firstRequest).toBeVisible();
  await expect(desktopGuide).not.toContainText(/владельц|приглашени|код устройства|выберите протокол/i);
  const address = steps.nth(2).getByRole("group", { name: "Адрес API", exact: true });
  await expect(address.locator("code")).toHaveText("https://relay.example/v1");
  const addressCopy = address.getByRole("button", { name: "Скопировать адрес API" });
  await expect(address.locator("pre, .landing-code-number")).toHaveCount(0);
  await addressCopy.locator("code").click();
  await expect(address.getByRole("status")).toHaveText("Скопировано.");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(await code().innerText());
  const valueBox = (await code().boundingBox())!;
  const copyBox = (await addressCopy.boundingBox())!;
  const iconBox = (await addressCopy.locator("svg").boundingBox())!;
  expect(copyBox.height).toBeGreaterThanOrEqual(44);
  expect(iconBox.x - valueBox.x - valueBox.width).toBeGreaterThanOrEqual(0);
  expect(iconBox.x - valueBox.x - valueBox.width).toBeLessThanOrEqual(12);
  expect(Math.abs(iconBox.y + iconBox.height / 2 - valueBox.y - valueBox.height / 2)).toBeLessThanOrEqual(2);
  const stepBox = (await guide.getByRole("list").boundingBox())!;
  const routesBox = (await desktopGuide.getByRole("term").first().boundingBox())!;
  if (page.viewportSize()!.width > 760) {
    expect(routesBox.x).toBeGreaterThan(stepBox.x + stepBox.width);
    await connection.locator(".landing-connection-workspace").screenshot({ path: testInfo.outputPath("desktop-api-guide.png") });
  } else {
    expect(routesBox.y).toBeGreaterThan(stepBox.y + stepBox.height);
    await page.goto("/?client=relay");
    await visibleHeading(page, "connection");
    await expect(steps.first().getByRole("link")).toBeInViewport({ ratio: 1 });
    await page.screenshot({ path: testInfo.outputPath("desktop-api-guide.png") });
    await firstRequest.scrollIntoViewIfNeeded();
    await expect(firstRequest).toBeInViewport({ ratio: 1 });
    const lastLine = (await firstRequest.boundingBox())!;
    const footer = (await page.getByRole("contentinfo").boundingBox())!;
    expect(footer.y).toBeGreaterThanOrEqual(lastLine.y + lastLine.height);
    await page.screenshot({ path: testInfo.outputPath("desktop-api-guide-routes.png") });
  }
  await clients.choose("Другие клиенты");
  await expect(connection.getByRole("link", { name: /установите Relay Desktop/ })).toHaveCount(0);
  await expect(code()).toHaveText("https://relay.example/v1");
  await guide.getByRole("tab", { name: "Ключ и модели" }).click();
  await expect(code()).toContainText("https://relay.example/v1/models");
  await expect(code()).toContainText("read -rsp");
  const terminal = guide.getByRole("radiogroup", { name: "Терминал" });
  await expect(terminal.getByRole("radio", { name: "Bash" })).toBeChecked();
  await terminal.getByRole("radio", { name: "Bash" }).press("ArrowRight");
  await expect(terminal.getByRole("radio", { name: "PowerShell" })).toBeChecked();
  await expect(code()).toContainText("-AsSecureString");
  await guide.getByRole("tab", { name: "Текстовый запрос" }).click();
  await expect(code()).toContainText("Invoke-RestMethod -Method Post");
  await expect(code()).toContainText("https://relay.example/v1/responses");
  await expect(terminal.getByRole("radio", { name: "PowerShell" })).toBeChecked();
  const toolbar = guide.locator(".landing-code-toolbar");
  await toolbar.getByRole("button", { name: "Скопировать пример" }).click();
  expect((await page.evaluate(() => navigator.clipboard.readText())).replaceAll("\r\n", "\n")).toEqual(await code().textContent());
  await toolbar.scrollIntoViewIfNeeded();
  await guide.locator(".landing-format-panel:visible").screenshot({ path: testInfo.outputPath("terminal-switch.png") });
  await terminal.getByRole("radio", { name: "Bash" }).check();
  await expect(code()).toContainText("curl '");
  await clients.selected("Другие клиенты");
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
  expect(unexpected).toEqual([]);
  await page.screenshot({ path: testInfo.outputPath("guide-hosted.png") });
});

async function expectSectionEntry(page: Page, id: string, edge: "start" | "end" = "start") {
  if (id === "top" && page.viewportSize()!.width <= 700) {
    await expect.poll(() => page.locator(".landing-hero").evaluate(hero => {
      const header = document.querySelector(".landing-header")!.getBoundingClientRect();
      return { scroll: scrollY, gap: Math.round(hero.getBoundingClientRect().top - header.bottom) };
    })).toEqual({ scroll: 0, gap: 24 });
    return;
  }
  await expect.poll(() => page.locator(`#${id}`).evaluate((section, edge) => {
    const { top, bottom, height } = section.getBoundingClientRect();
    const header = document.querySelector(".landing-header")!.getBoundingClientRect().bottom;
    const viewport = document.documentElement.clientHeight;
    const body = section.firstElementChild!;
    const connectionBody = section.querySelector(".landing-connection-inner");
    const content = (connectionBody ?? body).getBoundingClientRect();
    const availableBottom = section.querySelector(".landing-footer")?.getBoundingClientRect().top ?? viewport;
    const compact = height <= viewport - header + 2;
    const aligned = compact
      ? Math.abs((content.top - header) - (availableBottom - content.bottom)) <= 2
      : content.top >= top - 2 && content.bottom <= bottom + 2;
    return {
      atEdge: Math.abs(edge === "start" ? top - header : bottom - viewport) <= 2,
      onlySection: top <= header + 2 && bottom >= viewport - 2,
      aligned,
      settled: body.getAnimations().length === 0,
    };
  }, edge)).toEqual({ atEdge: true, onlySection: true, aligned: true, settled: true });
}

const pricesTitle = "Цены";
const priceUnit = "USD за 1 млн токенов · вход / выход";
const previewTextUnit = `${priceUnit} · Для запросов до 272 тыс. входных токенов включительно.`;

test("pricing switches documented context tiers without changing the published catalog", async ({ page }) => {
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/#pricing");
  const tiers = page.getByRole("group", { name: "Контекст", exact: true });
  const short = tiers.getByRole("button", { name: /Короткий · ≤ 272/ });
  const long = tiers.getByRole("button", { name: /Длинный · > 272/ });
  const table = page.getByRole("table", { name: pricesTitle });
  const official = table.locator(".price-official .price-pair");
  const relay = table.locator(".price-retail .price-pair");
  await expect(short).toHaveAttribute("aria-pressed", "true");
  const nextModels = page.getByRole("button", { name: "Следующие модели" });
  if (await nextModels.count()) await nextModels.click();
  await long.click();
  await expect(long).toHaveAttribute("aria-pressed", "true");
  await expect(table).toHaveAccessibleDescription(/свыше 272 тыс/);
  await expect(table.getByRole("rowheader").first()).toHaveText("gpt-6.2-astra");
  await expect(official.first()).toHaveText("$16,00 / $60,00");
  await expect(relay.first()).toHaveText("$0,48 / $1,80");
  await short.click();
  await expect(official.first()).toHaveText("$8,00 / $40,00");
  const nextProvider = page.getByRole("button", { name: "Следующая компания" });
  await nextProvider.click();
  await tiers.getByRole("button", { name: /Длинный · > 100/ }).click();
  await expect(table.getByRole("rowheader")).toHaveText(["claude-haiku-5-5"]);
  await expect(official).toHaveText(["$0,50 / $2,50"]);
  await expect(relay).toHaveText(["$0,015 / $0,075"]);
  await nextProvider.click();
  await expect(tiers).toHaveCount(0);
  await nextProvider.click();
  const grokShort = tiers.getByRole("button", { name: /Короткий · < 200/ });
  const grokLong = tiers.getByRole("button", { name: /Длинный · ≥ 200/ });
  await expect(grokShort).toHaveAttribute("aria-pressed", "true");
  await expect(official.first()).toHaveText("$2,00 / $6,00");
  await grokLong.click();
  await expect(grokLong).toHaveAttribute("aria-pressed", "true");
  await expect(table).toHaveAccessibleDescription(/от 200 тыс/);
  await expect(official).toHaveText(["$4,00 / $12,00", "$4,00 / $12,00", "$4,00 / $12,00", "$2,50 / $5,00"]);
  await expect(relay.first()).toHaveText("$0,12 / $0,36");
  await page.getByRole("button", { name: "Изображения", exact: true }).click();
  await expect(tiers).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("pricing rotates providers only while the prices are visible and idle", async ({ page }) => {
  await page.clock.install();
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/#pricing");
  const prices = page.locator("#pricing");
  const provider = prices.locator('.price-pager[data-kind="providers"] > span');
  const next = prices.getByRole("button", { name: "Следующая компания", exact: true });
  const firstPrice = prices.getByRole("rowheader").first();

  await expect(provider).toHaveText("OpenAI");
  await expect(provider).toHaveAttribute("aria-live", "off");
  await page.clock.fastForward(8_001);
  await expect(provider).toHaveText("Anthropic");
  await expect(firstPrice).toHaveText("claude-fable-5-2");

  await expect(firstPrice).toBeInViewport({ ratio: .95 });
  const cell = (await firstPrice.boundingBox())!;
  await page.mouse.move(cell.x + cell.width / 2, cell.y + cell.height / 2);
  await expect(provider).toHaveAttribute("aria-live", "polite");
  await page.clock.fastForward(16_000);
  await expect(provider).toHaveText("Anthropic");
  await page.mouse.move(1, 1);
  await expect(provider).toHaveAttribute("aria-live", "off");
  await page.clock.fastForward(8_001);
  await expect(provider).toHaveText("Google");

  await next.focus();
  await expect(provider).toHaveAttribute("aria-live", "polite");
  await page.clock.fastForward(16_000);
  await expect(provider).toHaveText("Google");
  await next.press("Enter");
  await expect(provider).toHaveText("xAI");
  await expect(next).toBeFocused();

  await prices.evaluate(element => element.focus({ preventScroll: true }));
  await page.mouse.move(1, 1);
  await expect(provider).toHaveAttribute("aria-live", "off");
  await page.clock.fastForward(8_001);
  await expect(provider).toHaveText("OpenAI");
  await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
  await expect(provider).toHaveAttribute("aria-live", "polite");
  await page.clock.fastForward(16_000);
  await expect(provider).toHaveText("OpenAI");
});

test("provider slides follow the arrows and respect reduced motion", async ({ page }) => {
  await page.clock.install();
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/#pricing");
  const prices = page.locator("#pricing");
  const pager = prices.locator('.price-pager[data-kind="providers"]');
  const provider = pager.locator(":scope > span");
  const viewport = prices.locator(".pricing-provider-viewport");
  const incoming = viewport.locator('[data-price-slide="current"]');
  const leaving = viewport.locator('[data-price-slide="leaving"]');
  const frame = () => viewport.evaluate(element => {
    const { top, height } = element.getBoundingClientRect();
    const sectionTop = element.closest("#pricing")!.getBoundingClientRect().top;
    return [top - sectionTop, height].map(Math.round);
  });
  const holdNextSlide = () => viewport.evaluate(element => {
    function hold(event: Event) {
      if ((event as AnimationEvent).animationName !== "pricing-provider-enter") return;
      element.removeEventListener("animationstart", hold);
      for (const animation of element.getAnimations({ subtree: true })) {
        animation.pause();
        animation.currentTime = 140;
      }
    }
    element.addEventListener("animationstart", hold);
  });
  const finishSlide = () => incoming.evaluate(element => element.getAnimations().forEach(animation => animation.finish()));
  const previous = prices.getByRole("button", { name: "Предыдущая компания", exact: true });
  const next = prices.getByRole("button", { name: "Следующая компания", exact: true });
  await expect(pager.getByRole("button")).toHaveCount(2);
  await expect(provider).toHaveText("OpenAI");
  await page.evaluate(() => document.fonts.ready);
  const textFrame = await frame();
  await holdNextSlide();
  await previous.click();
  await expect(provider).toHaveText("xAI");
  await expect(viewport).toHaveAttribute("data-price-direction", "previous");
  await expect(leaving).toHaveCSS("visibility", "visible");
  await expect(leaving).toHaveAttribute("inert", "");
  await expect(viewport.getByRole("table")).toHaveCount(1);
  await expect(leaving.getByText("gpt-6.2-astra", { exact: true })).toBeAttached();
  const offsets = await viewport.evaluate(element => {
    const { left, width } = element.getBoundingClientRect();
    const offset = (state: string) => element.querySelector(`[data-price-slide="${state}"]`)!.getBoundingClientRect().left - left;
    return { incoming: offset("current"), leaving: offset("leaving"), width, gap: parseFloat(getComputedStyle(element).getPropertyValue("--space-4")) };
  });
  expect(offsets.incoming).toBeLessThan(-1);
  expect(offsets.leaving).toBeGreaterThan(1);
  expect(Math.abs(offsets.leaving - offsets.incoming - offsets.width - offsets.gap)).toBeLessThanOrEqual(1);
  expect(await frame()).toEqual(textFrame);

  await next.press("Enter");
  await next.press("Enter");
  await expect(provider).toHaveText("xAI");
  await holdNextSlide();
  await finishSlide();
  await expect(provider).toHaveText("Anthropic");
  await expect(viewport).toHaveAttribute("data-price-direction", "next");
  await expect(incoming).toHaveCSS("animation-name", "pricing-provider-enter");
  await finishSlide();
  await expect(leaving).toHaveCount(0);
  await expect(next).toBeFocused();
  expect(await frame()).toEqual(textFrame);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);

  await page.emulateMedia({ reducedMotion: "reduce" });
  await prices.getByRole("button", { name: "Изображения", exact: true }).click();
  const imagesFrame = await frame();
  await next.click();
  await expect(provider).toHaveText("Google");
  await expect(prices.getByRole("rowheader").first()).toHaveText("gemini-nano-banana-2.1");
  await expect(incoming).toHaveCSS("animation-name", "none");
  await expect(incoming).toHaveCSS("transform", "none");
  await expect(leaving).toHaveCount(0);
  expect(await frame()).toEqual(imagesFrame);
  await prices.evaluate(element => element.focus({ preventScroll: true }));
  await page.mouse.move(1, 1);
  await expect(provider).toHaveAttribute("aria-live", "polite");
  await page.clock.fastForward(16_000);
  await expect(provider).toHaveText("Google");
});

test("OpenAI demo price details follow Short and Long without moving the table", async ({ page }, testInfo) => {
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/#pricing");
  const table = page.getByRole("table", { name: pricesTitle });
  const model = table.locator('[data-model-id="gpt-6.2-astra"]');
  const name = "Детали тарифа модели gpt-6.2-astra";
  const price = model.getByRole("button", { name, exact: true });
  const details = model.getByRole("group", { name, exact: true });
  const values = details.locator(".price-breakdown-rates dd");
  await price.scrollIntoViewIfNeeded();
  await page.evaluate(() => document.fonts.ready);
  const layout = () => table.evaluate(node => [node.offsetWidth, node.offsetHeight, node.offsetTop]);
  const before = await layout();
  await price.hover();
  await expect(details).toHaveAttribute("data-positioned", "true");
  await expect(details).toBeInViewport({ ratio: 1 });
  await expect(details.locator(".hosted-tooltip-note")).toHaveText("USD за 1 млн токенов");
  await expect(details.locator(".price-breakdown-rates dt")).toHaveText(["Вход", "Выход", "Чтение кэша", "Запись кэша"]);
  await expect(details.locator('[data-component="cacheRead"]')).toHaveCSS("border-block-start-style", "solid");
  await expect(values).toHaveText(["$0,24", "$1,2", "$0,024", "$0,24"]);
  expect(await layout()).toEqual(before);
  await page.mouse.move(0, 0);
  await expect(details).toHaveCount(0);
  await page.getByRole("button", { name: /Длинный · > 272/ }).click();
  await model.getByRole("link").focus();
  await page.keyboard.press("Tab");
  await expect(price).toBeFocused();
  await expect(price).toHaveCSS("outline-style", "solid");
  await expect(values).toHaveText(["$0,48", "$1,8", "$0,048", "$0,48"]);
  await expect(details).toBeInViewport({ ratio: 1 });
  await expect(details).toHaveCSS("opacity", "1");
  await page.screenshot({ path: testInfo.outputPath("landing-openai-long.png") });
  await page.keyboard.press("Escape");
  await expect(details).toHaveCount(0);
  await expect(price).toBeFocused();
});

test.describe("touch demo pricing", () => {
  test.use({ hasTouch: true });
  test("OpenAI demo details open and close on tap", async ({ page }, testInfo) => {
    test.skip(!testInfo.project.name.startsWith("mobile"), "Touch at phone widths.");
    await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
    await page.goto("/#pricing");
    const price = page.getByRole("button", { name: "Детали тарифа модели gpt-6.2-astra", exact: true });
    const details = page.locator(".price-breakdown-panel:popover-open");
    await price.tap();
    await expect(details.locator('[data-component="cacheRead"] dd')).toHaveText("$0,024");
    await expect(details).toBeInViewport({ ratio: 1 });
    expect(await details.locator(".hosted-tooltip-content").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await price.tap();
    await expect(details).toHaveCount(0);
  });
});

function compactPriceStop(page: Page) {
  return page.route("**/public/models", route => route.fulfill({ json: publicPrices(
    Array.from({ length: 4 }, (_, i) => ({
      model: `fixture-${i}`, revision: "1", effective_at_s: 1_780_000_000,
      rates: { input: "1.000000000000", output: "2.000000000000" }, official: null,
    })),
  ) }));
}

test("the footer appears at the bottom only when the third stop opens", async ({ page }) => {
  await compactPriceStop(page);
  await page.goto("/");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  const { width, height } = page.viewportSize()!;
  const footer = page.getByRole("contentinfo");
  await page.mouse.move(width / 2, height / 2);
  await expectSectionEntry(page, "top");
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "pricing");
  await page.mouse.wheel(0, -40);
  await expectSectionEntry(page, "top", "end");
  await page.keyboard.press("PageDown");
  await expectSectionEntry(page, "pricing");
  await expect(footer).not.toBeInViewport();
  await page.keyboard.press("PageDown");
  await expectSectionEntry(page, "connection");
  await expect(footer).toBeInViewport({ ratio: .99 });
  expect((await footer.evaluate(element => element.getBoundingClientRect().bottom))).toBeCloseTo(height);
  await expect(page.locator(".landing-header")).toBeInViewport({ ratio: 1 });
  await footer.getByRole("link", { name: /Наверх$/ }).click();
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(0);
  await expect(footer).not.toBeInViewport();
});

test("space does not scroll the landing but still activates buttons", async ({ page }) => {
  await compactPriceStop(page);
  await page.goto("/");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);

  async function expectBlockedSpace(key: "Space" | "Shift+Space") {
    const before = await page.evaluate(() => scrollY);
    const keypress = await page.evaluateHandle(() => ({
      prevented: new Promise<boolean>(resolve => {
        function onSpace(event: KeyboardEvent) {
          if (event.key !== " ") return;
          window.removeEventListener("keydown", onSpace);
          resolve(event.defaultPrevented);
        }
        window.addEventListener("keydown", onSpace);
      }),
    }));
    await page.keyboard.press(key);
    expect(await keypress.evaluate(({ prevented }) => prevented)).toBe(true);
    await keypress.dispose();
    expect(await page.evaluate(() => scrollY)).toBe(before);
  }

  await expectBlockedSpace("Space");
  await page.keyboard.press("PageDown");
  await expectSectionEntry(page, "pricing");
  await expectBlockedSpace("Shift+Space");

  const landing = page.locator(".landing-home");
  const theme = await landing.getAttribute("data-theme");
  await page.locator("[data-theme-toggle]").press("Space");
  await expect(landing).toHaveAttribute("data-theme", theme === "light" ? "dark" : "light");
});

test("a short wheel step leaves prices for connection without waiting on scrolling", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Measure both stops on a viewport where they fit");
  await page.setViewportSize({ width: 1280, height: 800 });
  await compactPriceStop(page);
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  await page.mouse.move(640, 400);
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "pricing");

  const responsiveness = page.evaluate(() => new Promise<number>(resolve => {
    const initial = scrollY;
    function onWheel() {
      const start = performance.now();
      const check = () => {
        if (scrollY <= initial + 40) return;
        window.removeEventListener("scroll", check);
        clearTimeout(timeout);
        resolve(performance.now() - start);
      };
      const timeout = setTimeout(() => {
        window.removeEventListener("scroll", check);
        resolve(Infinity);
      }, 1000);
      window.addEventListener("scroll", check);
    }
    window.addEventListener("wheel", onWheel, { once: true });
  }));
  await page.mouse.wheel(0, 40);
  expect(await responsiveness).toBeLessThan(150);
  await expectSectionEntry(page, "connection");
  await page.mouse.wheel(0, -40);
  await expectSectionEntry(page, "pricing", "end");
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "connection");
  await expect(page.getByRole("contentinfo")).toBeInViewport({ ratio: .99 });
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollHeight - innerHeight - scrollY)).toBe(0);
});

test("one wheel notch advances from an anchored price table on a short desktop", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Exercise a standard wheel step on a short desktop viewport");
  await page.setViewportSize({ width: 1280, height: 540 });
  await compactPriceStop(page);
  await page.goto("/#pricing");
  await page.evaluate(() => document.fonts.ready);
  await visibleHeading(page, "pricing");
  await page.mouse.move(640, 300);
  await page.mouse.wheel(0, 120);
  await expectSectionEntry(page, "connection");
});

test("one short wheel step leaves the real pricing preview at desktop heights", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Exercise the preview pagination breakpoint");
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  for (const height of [800, 900, 940]) {
    await page.setViewportSize({ width: 1440, height });
    await page.goto("/#pricing");
    await expect(page.getByRole("table", { name: pricesTitle }).getByRole("rowheader")).toHaveCount(height <= 900 ? 4 : 10);
    await page.evaluate(() => document.fonts.ready);
    await expect.poll(() => page.locator("#pricing").evaluate(section => Math.round(section.getBoundingClientRect().top))).toBe(88);
    await page.mouse.move(720, 360);
    await page.mouse.wheel(0, 40);
    await expectSectionEntry(page, "connection");
  }
});

test("tall desktops use compact sections and move only to reachable stops", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-dark", "Exercise 2K and 4K once.");
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));

  for (const [width, height] of [[2560, 1440], [3840, 2160]] as const) {
    await page.setViewportSize({ width, height });
    await page.goto(`/?layout=${height}`);
    await expect(page.getByRole("table", { name: pricesTitle }).getByRole("rowheader")).toHaveCount(10);
    await page.evaluate(() => document.fonts.ready);

    const layout = await page.evaluate(() => {
      const box = (selector: string) => document.querySelector(selector)!.getBoundingClientRect();
      const header = box(".landing-header");
      const hero = box(".landing-hero");
      return {
        heroGap: hero.top - header.bottom,
        heroHeight: hero.height,
        pricingGap: box("#pricing h2").top - hero.bottom,
        connectionGap: box("#connection h2").top - box("#pricing .pricing-block").bottom,
        footerGap: box(".landing-footer").top - box(".landing-connection-workspace").bottom,
        pricingStart: Math.round(box("#pricing").top - header.bottom),
        limit: document.documentElement.scrollHeight - document.documentElement.clientHeight,
      };
    });
    expect(layout.heroGap).toBe(32);
    expect(layout.heroHeight).toBeLessThanOrEqual(760);
    expect(layout.pricingGap).toBeGreaterThanOrEqual(72);
    expect(layout.pricingGap).toBeLessThanOrEqual(112);
    expect(layout.connectionGap).toBeLessThanOrEqual(136);
    expect(layout.footerGap).toBeGreaterThanOrEqual(32);
    const pricingStop = Math.min(layout.pricingStart, layout.limit);
    expect(pricingStop).toBeGreaterThan(0);
    await page.mouse.move(width / 2, height / 2);
    await page.mouse.wheel(0, 40);
    const position = () => expect.poll(() => page.evaluate(() => scrollY));
    await position().toBe(pricingStop);
    await visibleHeading(page, "pricing");

    if (pricingStop < layout.limit) {
      await expect(page.getByRole("contentinfo")).not.toBeInViewport();
      await page.mouse.wheel(0, 40);
      await position().toBe(layout.limit);
      await page.keyboard.press("PageUp");
      await position().toBe(pricingStop);
      await page.keyboard.press("PageDown");
      await position().toBe(layout.limit);
    } else {
      await page.mouse.wheel(0, 500);
      await position().toBe(layout.limit);
    }
    await visibleHeading(page, "connection");
    const footer = page.getByRole("contentinfo");
    await expect(footer).toBeInViewport({ ratio: .99 });
    await footer.getByRole("link", { name: "Наверх" }).click();
    await position().toBe(0);
  }
});

test("switching guides uses the space below without moving the tabs or footer", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-dark", "Cover the compact desktop layout");
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  const clients = clientNavigation(page);
  const footer = page.getByRole("contentinfo");
  const chat = clients.panel("ChatGPT");
  const position = () => page.evaluate(() => ({
    scroll: scrollY,
    tabs: document.querySelector(".landing-example-tabs")!.getBoundingClientRect().top,
    footer: document.querySelector(".landing-footer")!.getBoundingClientRect().top,
  }));

  for (const [width, height] of [[1001, 1081], [1782, 1200], [2560, 1440]] as const) {
    await page.setViewportSize({ width, height });
    await page.goto("/?client=claude-desktop");
    await expect(page.getByRole("table", { name: pricesTitle }).getByRole("rowheader")).toHaveCount(10);
    await page.evaluate(() => document.fonts.ready);
    await page.keyboard.press("End");
    await expect(footer).toBeInViewport({ ratio: .99 });
    const before = await position();

    await clients.choose("ChatGPT");
    await expect(chat).toBeInViewport({ ratio: .99 });
    await expect(footer).toBeInViewport({ ratio: .99 });
    expect(await position()).toEqual(before);

    await chat.getByRole("tab", { name: "Текстовый запрос" }).click();
    await chat.getByRole("radio", { name: "PowerShell", exact: true }).check();
    await expect(chat).toBeInViewport({ ratio: .99 });
    await expect(footer).toBeInViewport({ ratio: .99 });
    await visibleHeading(page, "connection");
    expect(await position()).toEqual(before);

    await clients.choose("Claude Desktop");
    await expect(clients.panel("Claude Desktop")).toBeInViewport({ ratio: .99 });
    expect(await position()).toEqual(before);
  }
});

test("middle click on the landing does not start autoscroll or break links", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "desktop-light", "Exercise middle-button browser behavior");
  await compactPriceStop(page);
  await page.goto("/#pricing");
  const heading = page.locator("#pricing h2");
  const middleDown = page.evaluate(() => new Promise<boolean>(resolve => {
    window.addEventListener("mousedown", event => resolve(event.button === 1 && event.defaultPrevented), { once: true });
  }));
  await heading.click({ button: "middle" });
  expect(await middleDown).toBe(true);
  await page.mouse.move(720, 480);
  await expectSectionEntry(page, "pricing");
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "connection");
  const link = page.locator(".landing-footer a[href='/legal']");
  const [tab] = await Promise.all([page.context().waitForEvent("page"), link.click({ button: "middle" })]);
  await expect(tab).toHaveURL(/\/legal$/);
  await tab.close();
});

test("a tall connection section starts at its edge and keeps the full guide readable", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "mobile-dark", "Use the narrowest layout with a short viewport");
  await page.setViewportSize({ width: 320, height: 540 });
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  await expect(page.getByRole("table", { name: pricesTitle }).getByRole("rowheader")).toHaveCount(4);
  const { priceEnd, connectionStart } = await page.evaluate(() => {
    const height = document.documentElement.clientHeight;
    const header = document.querySelector(".landing-header")!.getBoundingClientRect().bottom;
    const price = document.querySelector("#pricing .pricing-block")!.getBoundingClientRect();
    const connection = document.querySelector("#connection")!.getBoundingClientRect();
    return {
      priceEnd: Math.round(price.bottom - height),
      connectionStart: Math.round(connection.top - header),
    };
  });
  await page.evaluate(top => window.scrollTo({ top, behavior: "instant" }), priceEnd);
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(priceEnd);
  await page.mouse.move(160, 300);
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "connection");
  const footer = page.getByRole("contentinfo");
  await expect(footer).toBeInViewport({ ratio: .99 });
  await page.mouse.wheel(0, 40);
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(connectionStart + 40);
  await page.waitForTimeout(180);
  expect(await page.evaluate(() => scrollY)).toBe(connectionStart + 40);
  await expect(footer).toBeInViewport({ ratio: .99 });
  const copy = page.locator("#connection .copy-control button").first();
  await copy.focus();
  await expect.poll(() => copy.evaluate(element =>
    element.getBoundingClientRect().bottom - document.querySelector(".landing-footer")!.getBoundingClientRect().top,
  )).toBeLessThanOrEqual(0);
  await page.keyboard.press("End");
  await expect(footer).toBeInViewport({ ratio: .99 });
  await page.setViewportSize({ width: 320, height: 340 });
  await page.goto("/?short#contacts");
  await expect(footer).toBeInViewport({ ratio: .99 });
});

async function clockedLandingWheel(page: Page) {
  const now = Date.now();
  await page.clock.install({ time: now });
  await compactPriceStop(page);
  await page.goto("/");
  await expect(page.getByRole("table", { name: pricesTitle }).getByRole("rowheader")).toHaveCount(4);
  await page.evaluate(() => document.fonts.ready);
  await page.clock.pauseAt(now + 60_000);
  const landing = page.locator(".landing-home");
  return (deltaY: number, deltaX = 0) => landing.dispatchEvent("wheel", { deltaY, deltaX });
}

test("trackpad momentum and rapid wheel events do not leak past their stop", async ({ page }) => {
  const wheel = await clockedLandingWheel(page);
  // Start below the intent threshold, then send a tail that outlasts the turn.
  for (const delta of [2, 3, 4, 65, 120, 88, 54, 28, 13, 7, 3, 1]) {
    await wheel(delta, delta === 28 ? 30 : 0);
    await page.clock.runFor(40);
  }
  await expectSectionEntry(page, "pricing");
  await page.clock.runFor(160);
  await wheel(500);
  await page.clock.runFor(384);
  await expectSectionEntry(page, "connection");
});

test("one fade hands off directly between stops without showing their edges", async ({ page }) => {
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  const { width, height } = page.viewportSize()!;
  await page.mouse.move(width / 2, height / 2);
  const positions = await page.evaluateHandle(() => {
    const positions: number[] = [];
    window.addEventListener("scroll", () => positions.push(scrollY), { passive: true });
    return positions;
  });
  await page.mouse.wheel(0, 40);
  const compactOpening = width <= 700;
  if (compactOpening) await expect.poll(() => page.evaluate(() => scrollY)).toBeGreaterThan(0);
  else await expect.poll(() => page.locator("#pricing .pricing-block").evaluate(body =>
    body.getAnimations().some(animation => Number(animation.currentTime) > 0 && +getComputedStyle(body).opacity < 1),
  )).toBe(true);
  await page.mouse.wheel(0, -4);
  await expectSectionEntry(page, "pricing");
  const seen = await positions.jsonValue();
  await positions.dispose();
  if (compactOpening) {
    expect(new Set(seen).size).toBeGreaterThan(1);
    expect(seen).toEqual([...seen].sort((a, b) => a - b));
  } else expect([...new Set(seen)]).toEqual([await page.evaluate(() => scrollY)]);
  await page.mouse.wheel(0, -40);
  await expectSectionEntry(page, "top", "end");
});

test("a late wheel tail does not swallow a deliberate reversal", async ({ page }) => {
  const wheel = await clockedLandingWheel(page);
  await wheel(40);
  await page.clock.runFor(300);
  if (page.viewportSize()!.width <= 700) {
    const { y, end } = await page.locator("#pricing").evaluate(section =>
      ({ y: scrollY, end: scrollY + section.getBoundingClientRect().top - document.querySelector(".landing-header")!.getBoundingClientRect().height }));
    expect(y).toBeGreaterThan(0);
    expect(y).toBeLessThanOrEqual(end);
  } else await expect.poll(() => page.locator("#pricing .pricing-block").evaluate(body =>
    body.getAnimations().some(animation => Number(animation.currentTime) > 0),
  )).toBe(true);
  await wheel(-4);
  await page.clock.runFor(80);
  await expectSectionEntry(page, "pricing");
  await wheel(-40);
  await page.clock.runFor(384);
  await expectSectionEntry(page, "top", "end");
});

test("a short touch swipe advances from the hero to prices and then connection", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "mobile-light", "Run the native touch gesture on the phone viewport");
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
  await compactPriceStop(page);
  await page.goto("/");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  async function swipe() {
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 195, y: 520 }] });
    for (const y of [505, 490, 475, 460]) {
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 195, y }] });
      await page.waitForTimeout(32);
    }
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  }
  await swipe();
  await expectSectionEntry(page, "pricing");
  await swipe();
  await expectSectionEntry(page, "connection");
  await expect(page.getByRole("contentinfo")).toBeInViewport({ ratio: .99 });
});

test("a fast touch scroll inside the guide stops at its start until the next swipe", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "mobile-light");
  await page.setViewportSize({ width: 390, height: 568 });
  await compactPriceStop(page);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 2 });
  await page.goto("/?client=codex");
  await expectSectionEntry(page, "connection");
  const start = await page.evaluate(() => scrollY);
  await page.evaluate(top => window.scrollTo({ top, behavior: "instant" }), start + 55);
  await expect.poll(() => page.evaluate(() => scrollY)).toBe(start + 55);
  const swipeDown = async () => {
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 90, y: 220 }] });
    for (const y of [250, 320, 385, 465])
      await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 90, y }] });
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  };
  await swipeDown();
  await expectSectionEntry(page, "connection");
  await page.waitForTimeout(450); // Let compositor momentum finish after lift-off.
  expect(Math.abs(await page.evaluate(() => scrollY) - start)).toBeLessThanOrEqual(2);
  await swipeDown();
  await expectSectionEntry(page, "pricing", "end");
});

test("reduced motion keeps the stops without a scroll or fade animation", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([]) }));
  await page.goto("/");
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  const { width, height } = page.viewportSize()!;
  await page.mouse.move(width / 2, height / 2);
  await page.mouse.wheel(0, 40);
  await expectSectionEntry(page, "pricing");
  await expect(page.locator("#pricing .pricing-block")).toHaveCSS("opacity", "1");
});

const publicPrices = (items: object[], has_more = false) => ({
  data: { items, has_more }, meta: { api_version: "1", request_id: "a80ad6f8-4ffe-4e0d-8ae5-71daa4a2ff62" },
});

test("a footer deep link holds through price loading until the visitor scrolls", async ({ page }) => {
  const footer = page.getByRole("contentinfo");
  for (const scrollAway of [false, true]) {
    const prices = Promise.withResolvers<void>();
    await page.route("**/public/models", async route => {
      await prices.promise;
      await route.fulfill({ json: publicPrices(["fixture-a", "fixture-b", "fixture-c", "fixture-d"].map(model => ({
        model, revision: "1", effective_at_s: 1_780_000_000, rates: { input: "1.000000000000", output: "2.000000000000" }, official: null,
      }))) });
    }, { times: 1 });
    await page.goto(`/?earlyScroll=${scrollAway}#contacts`);
    await expect(footer).toBeInViewport({ ratio: .99 });
    if (scrollAway) {
      await page.emulateMedia({ reducedMotion: "reduce" });
      const { width, height } = page.viewportSize()!;
      await page.mouse.move(width / 2, height / 2);
      await page.mouse.wheel(0, -160);
      await expectSectionEntry(page, "pricing", "end");
    }
    prices.resolve();
    await expect(page.getByRole("rowheader")).toHaveText(["fixture-a", "fixture-b", "fixture-c", "fixture-d"]);
    if (scrollAway) await expect(footer).not.toBeInViewport();
    else await expect(footer).toBeInViewport({ ratio: .99 });
  }
});

test("prices show server order, exact rates and component-specific savings", async ({ page }, testInfo) => {
  const listed = (model: string, input: string, output: string, official: object | null) =>
    ({ model, revision: "1", effective_at_s: 1_780_000_000, rates: { input, output }, official });
  const comparison = (input: string, output: string, inSaving: number | null, outSaving: number | null) =>
    ({ input, output, source: "https://prices.example.org/text", discount_tenths: { input: inSaving, output: outSaving } });
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices([
    listed("fixture-popular", "0.030000000000", "0.150000000000", comparison("2.000000000000", "10.000000000000", 985, 985)),
    listed("fixture-split", "0.125000000000", "0.625000000000", comparison("4.000000000000", "10.000000000000", 968, 937)),
    listed("fixture-no-comparison", "4.000000000001", "10.000000000000", null),
    listed("fixture-output-only", "0.250000000000", "3.000000000000", comparison("0.200000000000", "9.000000000000", null, 666)),
  ], true) }));
  await page.goto("/#pricing");
  const pricing = page.getByRole("region", { name: pricesTitle, exact: true });
  await expect(pricing.getByRole("columnheader")).toHaveText(["Модель", "Официальная цена", "Цена Relay Hosted", "Скидка"]);
  await expect(pricing.getByRole("group", { name: "Контекст", exact: true })).toHaveCount(0);
  await expect(pricing.getByRole("table")).toHaveAccessibleDescription(priceUnit);
  await expect(pricing.locator("#landing-price-note")).toBeHidden();
  await expect(pricing.getByText("Цена Relay Hosted (демо)", { exact: true })).toHaveCount(0);
  await expect(pricing.locator(".price-breakdown-trigger")).toHaveCount(0);
  await expect(pricing.getByRole("rowheader")).toHaveText(["fixture-popular", "fixture-split", "fixture-no-comparison", "fixture-output-only"]);
  await expect(pricing.getByRole("row").filter({ hasText: "fixture-popular" })).toContainText("-98,5");
  await expect(pricing.getByRole("row").filter({ hasText: "fixture-split" })).toContainText(/-96,8\s?% вход.*-93,7\s?% выход/);
  const exactPrice = pricing.getByText("$4,000000000001", { exact: true });
  await expect(exactPrice).toBeVisible();
  if (page.viewportSize()!.width >= 1400) {
    expect(await exactPrice.evaluate(element => {
      const digits = document.createRange();
      digits.selectNodeContents(element);
      return digits.getClientRects().length;
    })).toBe(1);
  }
  await expect(pricing.getByRole("row").filter({ hasText: "fixture-output-only" }).locator("s")).toHaveText("$9,00");
  await expect(pricing.getByRole("row").filter({ hasText: "fixture-no-comparison" }).locator(".price-discount")).toHaveCount(0);
  await expect(pricing.getByRole("link").first()).toHaveAttribute("href", "https://prices.example.org/text");
  await expect(pricing.getByRole("link", { name: "Все модели и тарифы" })).toHaveAttribute("href", "/app/models");
  await visibleHeading(page, "pricing");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const { x, width } = (await pricing.boundingBox())!;
  const table = (await pricing.getByRole("table").boundingBox())!;
  expect(table.width).toBeCloseTo(width);
  expect(table.x + table.width / 2).toBeCloseTo(x + width / 2);
  await page.screenshot({ path: testInfo.outputPath("landing-prices.png") });
  await page.evaluate(() => scrollTo({ top: 0, behavior: "instant" }));
  await page.screenshot({ path: testInfo.outputPath("landing-flow.png"), fullPage: true });
  await page.setViewportSize({ width: 320, height: 470 });
  await page.locator("#pricing .pricing-block").evaluate(body =>
    window.scrollBy({ top: body.getBoundingClientRect().top - document.querySelector(".landing-header")!.getBoundingClientRect().bottom + 10, behavior: "instant" }),
  );
  const code = pricing.getByRole("rowheader", { name: "fixture-popular" }).locator("code");
  expect(await code.evaluate(element => element.getClientRects().length)).toBe(1);
  for (const link of await pricing.getByRole("link").all()) {
    expect((await link.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  }
  const before = await page.evaluate(() => scrollY);
  await page.mouse.move(190, 410);
  await page.mouse.wheel(0, 52);
  await expect.poll(() => page.evaluate(() => scrollY)).toBeGreaterThan(before + 24);
  await page.waitForTimeout(200);
  expect(await page.evaluate(() => scrollY)).toBeLessThan(before + 72);
  await expect(page.locator("#connection")).not.toBeInViewport();
  await page.keyboard.press("End");
  await expect(page.getByRole("contentinfo")).toBeInViewport({ ratio: .99 });
});

test("a complete public price list without references only shows model and Relay prices", async ({ page }) => {
  await page.route("**/public/models", route => route.fulfill({ json: publicPrices(
    Array.from({ length: 4 }, (_, index) => ({
      model: `fixture-${index}`, revision: "1", effective_at_s: 1_780_000_000,
      rates: { input: "0.600000000000", output: "2.400000000000" }, official: null,
    })),
  ) }));
  await page.goto("/#pricing");
  const pricing = page.getByRole("region", { name: pricesTitle, exact: true });
  await expect(pricing.getByRole("rowheader")).toHaveCount(4);
  await expect(pricing.getByRole("columnheader")).toHaveText(["Модель", "Цена Relay Hosted"]);
  await expect(pricing.getByRole("link")).toHaveCount(0);
});

test("the local preview uses official rates and estimates 97% savings", async ({ page }) => {
  await page.clock.setFixedTime(new Date("2026-11-22T12:00:00Z"));
  await page.route("**/public/models", route => route.fulfill({ status: 503 }), { times: 1 });
  const response = page.waitForResponse(response => response.url().endsWith("/public/models") && response.status() === 503);
  await page.goto("/#pricing");
  await response;
  const table = page.getByRole("table", { name: pricesTitle });
  await expect(table).toHaveAccessibleDescription(previewTextUnit);
  await expect(page.getByText(pricesTitle, { exact: true })).toBeVisible();
  await expect(table.getByRole("columnheader")).toHaveText(["Модель", "Официальная цена", "Цена Relay Hosted (демо)", "Скидка"]);
  await expect(page.locator("#landing-price-note")).toBeHidden();
  const models: string[] = [], official: string[] = [], relay: string[] = [];
  const nextPage = page.getByRole("button", { name: "Следующие модели" });
  for (;;) {
    models.push(...await table.getByRole("rowheader").allTextContents());
    official.push(...await table.locator(".price-official .price-pair").allTextContents());
    relay.push(...await table.locator(".price-retail .price-pair").allTextContents());
    const count = await table.getByRole("rowheader").count();
    expect(count).toBeLessThanOrEqual(10);
    await expect(table.locator(".price-retail .price-breakdown-trigger")).toHaveCount(count);
    for (const column of [".price-official", ".price-retail"]) {
      const positions = await table.locator(`${column} .price-pair`).evaluateAll(pairs => pairs.map(pair => {
        const [input, slash, output] = Array.from(pair.children, token => {
          const range = document.createRange();
          range.selectNodeContents(token);
          return range.getBoundingClientRect();
        });
        return { axis: slash!.left, before: slash!.left - input!.right, after: output!.left - slash!.right };
      }));
      for (const { axis, before, after } of positions) {
        expect(Math.abs(axis - positions[0]!.axis)).toBeLessThanOrEqual(1);
        expect(before).toBeGreaterThan(0);
        expect(before).toBeLessThanOrEqual(5);
        expect(Math.abs(before - after)).toBeLessThanOrEqual(1);
      }
    }
    await expect(table.locator(".price-discount")).toHaveText(Array(count).fill(/^-97\s?%$/));
    await expect(table.getByRole("link")).toHaveCount(count);
    if (!await nextPage.count() || !await nextPage.isEnabled()) break;
    expect(models.length).toBeLessThan(10);
    await nextPage.click();
  }
  expect(models).toEqual([
    "gpt-6.2-astra", "gpt-6-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-6-sol", "gpt-5.6-sol",
    "gpt-6.1-terra", "gpt-5.6-terra", "gpt-6-luna", "gpt-5.6-luna",
  ]);
  expect(official).toEqual([
    "$8,00 / $40,00", "$10,00 / $50,00", "$2,00 / $10,00", "$2,00 / $10,00", "$2,00 / $10,00",
    "$4,00 / $20,00", "$1,00 / $5,00", "$2,00 / $12,00", "$0,10 / $0,50", "$0,20 / $1,20",
  ]);
  expect(relay).toEqual([
    "$0,24 / $1,20", "$0,30 / $1,50", "$0,06 / $0,30", "$0,06 / $0,30", "$0,06 / $0,30",
    "$0,12 / $0,60", "$0,03 / $0,15", "$0,06 / $0,36", "$0,003 / $0,015", "$0,006 / $0,036",
  ]);
  await expect(page.getByRole("link", { name: "Все модели и тарифы" })).toHaveCount(0);
  await expect(table.getByRole("link").first()).toHaveAttribute("href", "https://developers.openai.com/api/docs/pricing");
  const provider = page.getByRole("button", { name: "Следующая компания" });
  async function expectProviderRows(expected: [string, string][]) {
    const { width, height } = page.viewportSize()!;
    const limit = width <= 700 || height <= 900 ? 4 : 10;
    for (let offset = 0; offset < expected.length; offset += limit) {
      const visible = expected.slice(offset, offset + limit);
      await expect(table.getByRole("rowheader")).toHaveText(visible.map(([model]) => model));
      await expect(table.locator(".price-official .price-pair")).toHaveText(visible.map(([, price]) => price));
      if (offset + limit < expected.length) await nextPage.click();
    }
  }
  await provider.click();
  await expectProviderRows([
    ["claude-fable-5-2", "$8,00 / $40,00"], ["claude-opus-5-5", "$4,00 / $20,00"],
    ["claude-sonnet-5-5", "$2,00 / $10,00"], ["claude-haiku-5-5", "$0,10 / $0,50"],
    ["claude-fable-5-1", "$10,00 / $50,00"], ["claude-opus-5", "$5,00 / $25,00"],
    ["claude-sonnet-5", "$2,00 / $10,00"], ["claude-haiku-4-5", "$1,00 / $5,00"],
  ]);
  await expect(table).toHaveAccessibleDescription(/Haiku: для запросов до 100 тыс/);
  await provider.click();
  await expectProviderRows([
    ["gemini-4-carbon", "$2,00 / $10,00"], ["gemini-4-argon", "$2,00 / $10,00"],
    ["gemini-4-neon", "$3,00 / $15,00"], ["gemini-4-hydrogen", "$1,50 / $7,50"],
    ["gemini-3.8-flash", "$0,75 / $3,75"], ["gemini-3.6-flash", "$0,75 / $3,75"],
    ["gemini-3.5-flash-lite", "$0,30 / $2,50"],
  ]);
  await provider.click();
  await expect(page.locator('#pricing .price-pager[data-kind="providers"] > span')).toHaveText("xAI");
  await expectProviderRows([
    ["grok-4.7", "$2,00 / $6,00"], ["grok-4.6", "$2,00 / $6,00"],
    ["grok-4.5", "$2,00 / $6,00"], ["grok-4.3", "$1,25 / $2,50"],
  ]);
  await expect(table.getByRole("link").first()).toHaveAttribute("href", "https://docs.x.ai/developers/pricing");
  const resolution = page.getByRole("group", { name: "Разрешение", exact: true });
  await expect(resolution).toHaveCount(0);
  await page.getByRole("button", { name: "Изображения", exact: true }).click();
  const oneK = resolution.getByRole("button", { name: "1K", exact: true });
  const twoK = resolution.getByRole("button", { name: "2K", exact: true });
  await expect(oneK).toHaveAttribute("aria-pressed", "true");
  await expect(table.getByRole("rowheader")).toHaveText(["gpt-image-2.6-sunburst", "gpt-image-2.6-flare"]);
  await expect(table).toHaveAccessibleDescription(/За 1 изображение 1024 × 1024 в низком качестве/);
  await expect(page.locator("#landing-price-note")).toBeHidden();
  await expect(table.locator(".price-official s")).toHaveText(Array(2).fill("≈ $0,025"));
  await expect(table.locator(".price-image-rate")).toHaveText(Array(2).fill("≈ $0,00074"));
  await expect(table.getByRole("link").first()).toHaveAttribute("href", /image-generation#calculating-costs$/);
  const imageDetails = table.getByRole("button", { name: /Детали тарифа модели gpt-image/ });
  const pricePanel = page.locator(".price-breakdown-panel:popover-open");
  await expect(imageDetails).toHaveCount(2);
  await imageDetails.first().click();
  await expect(pricePanel).toHaveText("За 1 изображение 1024 × 1024 в низком качестве");
  await page.keyboard.press("Escape");
  await twoK.click();
  await expect(twoK).toHaveAttribute("aria-pressed", "true");
  await expect(table).toHaveAccessibleDescription(/2048 × 2048 в низком качестве/);
  await expect(table.locator(".price-official s")).toHaveText(Array(2).fill("≈ $0,05"));
  await expect(table.locator(".price-image-rate")).toHaveText(Array(2).fill("≈ $0,0015"));
  await imageDetails.last().click();
  await expect(pricePanel).toHaveText("За 1 изображение 2048 × 2048 в низком качестве");
  await page.keyboard.press("Escape");
  await provider.click();
  await expect(twoK).toHaveAttribute("aria-pressed", "true");
  await expect(table).toHaveAccessibleDescription(/За 1 изображение 2048 × 2048 · Текст запроса/);
  await expect(table.getByRole("rowheader")).toHaveText(["gemini-nano-banana-2.1", "gemini-3-pro-image", "gemini-3.1-flash-image"]);
  await expect(table.locator(".price-breakdown-trigger")).toHaveCount(0);
  await expect(table.locator(".price-official s")).toHaveText(["≈ $0,05", "≈ $0,13", "≈ $0,1"]);
  await expect(table.locator(".price-image-rate")).toHaveText(["≈ $0,0015", "≈ $0,004", "≈ $0,003"]);
  await oneK.click();
  await expect(oneK).toHaveAttribute("aria-pressed", "true");
  await expect(table).toHaveAccessibleDescription(/За 1 изображение 1024 × 1024 · Текст запроса/);
  await expect(table.getByRole("rowheader")).toHaveText(["gemini-nano-banana-2.1", "gemini-3-pro-image", "gemini-3.1-flash-image", "gemini-3.1-flash-lite-image"]);
  await expect(table.locator(".price-official s")).toHaveText(["≈ $0,034", "≈ $0,13", "≈ $0,067", "≈ $0,034"]);
  await expect(table.locator(".price-image-rate")).toHaveText(["≈ $0,001", "≈ $0,004", "≈ $0,002", "≈ $0,001"]);
  await page.getByRole("button", { name: "Текст", exact: true }).click();
  await expect(resolution).toHaveCount(0);
  await expect(table.getByRole("rowheader").first()).toHaveText("gpt-6.2-astra");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("landing actions have keyboard and press feedback without motion dependence", async ({ page }) => {
  await page.goto("/");
  const start = page.getByRole("link", { name: "Начать", exact: true });
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "К содержимому", exact: true })).toBeFocused();
  await start.focus();
  await expect(start).toHaveCSS("outline-style", "none");
  await start.hover(); await page.mouse.down();
  await expect(start).toHaveCSS("transform", "matrix(1, 0, 0, 1, 0, 1)");
  await page.mouse.move(0, 0); await page.mouse.up();
  await page.emulateMedia({ reducedMotion: "reduce" });
  await start.hover();
  await expect(start).toHaveCSS("transition-duration", "0s");
  await page.mouse.down(); await expect(start).toHaveCSS("transform", "none");
  await page.mouse.move(0, 0); await page.mouse.up();
  await expect(page.locator(".landing")).toBeVisible();
});

test("header controls keep keyboard navigation in both themes without focus rings", async ({ page }) => {
  await page.goto("/");
  for (const theme of ["light", "dark"]) {
    await page.evaluate(value => localStorage.setItem("relay-hosted-theme", value), theme);
    await page.reload();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "К содержимому", exact: true })).toBeFocused();
    for (const control of await page.locator(".landing-header :is(a, button, select):visible").all()) {
      await page.keyboard.press("Tab");
      await expect(control).toBeFocused();
      await expect(control).toHaveCSS("outline-style", "none");
      await expect(control).toHaveCSS("outline-width", "0px");
    }
    const cabinet = page.getByRole("link", { name: "В кабинет", exact: true });
    await expect(cabinet).toBeFocused();
    await expect(cabinet.locator("span")).toHaveCSS("text-decoration-line", "underline");
    await expect(cabinet.locator("svg")).toHaveCount(0);
    const toggle = page.locator(".landing-header .key-icon");
    await toggle.click();
    await expect(toggle).toHaveCSS("outline-style", "none");
  }
});

test("landing controls and content fit with readable type at narrow widths", async ({ page }) => {
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  await expect(page.getByRole("heading", { level: 1 })).toHaveCSS("font-family", /Golos Text/);
  const touchSized = await page.evaluate(() => matchMedia("(max-width: 700px), (pointer: coarse)").matches);
  for (const control of await page.locator(".landing a:visible, .landing button:visible, .landing select:visible").all()) {
    if (await control.evaluate(element => element.classList.contains("skip-link"))) continue;
    const box = (await control.boundingBox())!;
    const headerAction = await control.evaluate(element => !!element.closest(".landing-header-actions"));
    expect(box.height).toBeGreaterThanOrEqual(headerAction && !touchSized ? 40 : 44);
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width);
  }
  expect(await page.locator(".landing :is(h1, h2, h3, p)").evaluateAll(elements => elements.every(element => element.scrollWidth <= element.clientWidth))).toBe(true);
});

test("landing jumps to public prices without replacing the main entry", async ({ page }) => {
  await page.goto("/");
  const theme = await page.locator(".landing-home").getAttribute("data-theme");
  await expect(page.locator(".landing-copy p")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Начать", exact: true })).toHaveAttribute("href", "/app/overview");
  const models = page.getByRole("link", { name: "Модели и цены", exact: true });
  await expect(models).toHaveAttribute("href", "#pricing");
  await page.keyboard.press("Tab");
  await models.focus();
  await expect(models).toHaveCSS("text-decoration-line", "underline");
  await models.press("Enter");
  await expect(page).toHaveURL(/#pricing$/);
  await visibleHeading(page, "pricing");
  await expect(page.locator(".landing-home")).toHaveAttribute("data-theme", theme!);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});

test("short landing keeps actions and flow labels visible in every locale", async ({ page }, testInfo) => {
  const width = page.viewportSize()!.width;
  const height = width <= 360 ? 568 : 720;
  await page.setViewportSize({ width, height });
  await page.goto("/");
  for (const [locale, label, cabinet] of [
    ["en", "Models & pricing", "Dashboard"],
    ["ru", "Модели и цены", "В кабинет"],
    ["zh-CN", "模型与价格", "控制台"],
  ] as const) {
    await page.evaluate(value => localStorage.setItem("relay-hosted-locale", value), locale);
    await page.reload();
    await page.evaluate(() => document.fonts.ready);
    await expect(page.getByRole("link", { name: label, exact: true })).toBeInViewport();
    await expect(page.getByRole("link", { name: cabinet, exact: true })).toBeInViewport({ ratio: 1 });
    expect(await page.locator(".landing-brand strong").evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    const header = (await page.locator(".landing-header-inner").boundingBox())!;
    for (const control of await page.locator(".landing-header :is(a, button, select):visible").all()) {
      const box = (await control.boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(header.x - 1);
      expect(box.x + box.width).toBeLessThanOrEqual(header.x + header.width + 1);
    }
    const geometry = await page.evaluate(() => {
      const actions = document.querySelector(".landing-actions")!.getBoundingClientRect();
      const labels = document.querySelector(".weave-labels")!.getBoundingClientRect();
      const weave = document.querySelector(".request-weave")!.getBoundingClientRect();
      const art = document.querySelector(".request-weave-art")!.getBoundingClientRect();
      return { actionsBottom: actions.bottom, labelsTop: labels.top, labelsBottom: labels.bottom, weaveTop: weave.top, artBottom: art.bottom, clientWidth: document.documentElement.clientWidth, scrollWidth: document.documentElement.scrollWidth };
    });
    expect(geometry.scrollWidth).toBeLessThanOrEqual(geometry.clientWidth);
    expect(geometry.weaveTop).toBeGreaterThanOrEqual(geometry.actionsBottom);
    expect(geometry.labelsTop).toBeGreaterThan(geometry.weaveTop);
    expect(geometry.artBottom).toBeLessThanOrEqual(geometry.labelsTop - 8);
    expect(geometry.labelsBottom).toBeLessThanOrEqual(height);
    for (const link of await page.locator(".landing-actions a").all()) {
      const box = (await link.boundingBox())!;
      expect(box.height).toBeGreaterThanOrEqual(44);
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(width);
    }
    await page.screenshot({ path: testInfo.outputPath(`landing-short-${locale}.png`) });
  }
});

test("header, hero, prices, connection and footer share the reading column", async ({ page }, testInfo) => {
  await page.goto("/");
  await page.evaluate(() => document.fonts.ready);
  const widths = testInfo.project.name.startsWith("desktop")
    ? [561, 768, 1024, 1440, 1920, 2560]
    : [page.viewportSize()!.width];
  for (const width of widths) {
    await page.setViewportSize({ width, height: 1440 });
    const layout = await page.evaluate(() => {
      const rect = (selector: string) => {
        const { x, right, width, height } = document.querySelector(selector)!.getBoundingClientRect();
        return { x, right, width, height };
      };
      return {
        header: rect(".landing-header-inner"),
        logo: rect(".landing-header .landing-brand"),
        cabinet: rect(".landing-header-actions > a"),
        headerFrame: rect(".landing-header"),
        mainFrame: rect(".landing-main"),
        footerFrame: rect(".landing-footer"),
        hero: rect(".landing-hero"),
        copy: rect(".landing-copy"),
        labels: rect(".weave-labels"),
        connection: rect(".landing-connection-workspace"),
        pricing: rect(".pricing-sheet"),
        footerLinks: rect(".landing-footer-links"),
        footerBrand: rect(".landing-footer-brand"),
        toTop: rect(".landing-top-link"),
        clientWidth: document.documentElement.clientWidth,
        scrollWidth: document.documentElement.scrollWidth,
      };
    });
    expect(layout.scrollWidth).toBeLessThanOrEqual(layout.clientWidth);
    const gutter = width <= 360 ? 16 : width <= 700 ? 20 : width <= 1000 ? 32 : 56;
    expect(Math.abs(layout.hero.width - Math.min(1328, layout.clientWidth - 2 * gutter))).toBeLessThanOrEqual(1);
    expect(Math.abs(layout.hero.x - (layout.clientWidth - layout.hero.right))).toBeLessThanOrEqual(1);
    for (const frame of [layout.headerFrame, layout.mainFrame, layout.footerFrame, layout.header, layout.connection, layout.pricing]) {
      expect(Math.abs(frame.x - layout.hero.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(frame.right - layout.hero.right)).toBeLessThanOrEqual(1);
    }
    expect(Math.abs(layout.footerLinks.x + layout.footerLinks.right - layout.hero.x - layout.hero.right)).toBeLessThanOrEqual(1);
    expect(Math.abs(layout.footerBrand.x - layout.hero.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(layout.toTop.right - layout.hero.right)).toBeLessThanOrEqual(1);
    if (width > 560) {
      expect(layout.footerLinks.x).toBeGreaterThan(layout.footerBrand.right);
      expect(layout.footerLinks.right).toBeLessThan(layout.toTop.x);
    }
    expect(Math.abs(layout.logo.x - layout.hero.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(layout.cabinet.right - layout.hero.right)).toBeLessThanOrEqual(1);
    expect(layout.copy.x).toBeGreaterThan(layout.hero.x);
    expect(layout.copy.right).toBeLessThan(layout.hero.right);
    expect(Math.abs(layout.labels.x - layout.copy.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(layout.labels.right - layout.copy.right)).toBeLessThanOrEqual(1);
  }
});

test("landing scrollbar follows the selected theme rather than system preference", async ({ page }) => {
  await page.goto("/");
  const palettes: Record<string, string> = {
    light: "rgb(129, 144, 135) rgb(244, 243, 238)",
    dark: "rgb(118, 126, 120) rgb(20, 20, 20)",
  };
  for (const theme of ["light", "dark"]) {
    if (await page.locator(".landing-home").getAttribute("data-theme") !== theme) {
      await page.getByRole("button", { name: /^(Тёмная|Светлая) тема$/ }).click();
    }
    await expect(page.locator("html")).toHaveCSS("color-scheme", theme);
    await expect(page.locator("html")).toHaveCSS("scrollbar-color", palettes[theme]!);
  }
  await page.getByRole("link", { name: "Начать", exact: true }).click();
  await expect(page.locator(".landing-home")).toHaveCount(0);
  await expect(page.locator("html")).toHaveCSS("color-scheme", "light dark");
});
