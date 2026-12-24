import { expect, test, type Locator, type Page } from "../../support/bun-playwright";
import { installTauriMock } from "../tauri-mock";
import { chooseOption } from "../operations/helpers";

const applications = [
  { id: "chatgpt", name: "ChatGPT", path: "D:\\Apps\\ChatGPT\\ChatGPT.exe", detected: "C:\\Program Files\\ChatGPT\\ChatGPT.exe" },
  { id: "claude-desktop", name: "Claude Desktop", path: "D:\\Apps\\Claude\\Claude.exe", detected: "C:\\Users\\Test\\AppData\\Local\\Claude\\Claude.exe" },
  { id: "opencode", name: "OpenCode", path: "D:\\Apps\\OpenCode\\OpenCode.exe", detected: "C:\\Users\\Test\\AppData\\Local\\Programs\\OpenCode\\OpenCode.exe" },
] as const;

type InvokeCall = { command: string; args: Record<string, unknown> };

type Tone = "success" | "warning" | "danger" | "muted";

async function expectChain(icon: Locator, https: Tone, websocket = https) {
  const expected = await icon.evaluate((button, tones) => {
    const sample = document.createElement("span");
    button.append(sample);
    const colors = tones.map(tone => {
      sample.style.color = `var(--relay-${tone})`;
      return getComputedStyle(sample).color;
    });
    sample.remove();
    return colors;
  }, [https, websocket]);
  await expect.poll(() => icon.locator("svg path").evaluateAll(paths =>
    paths.map(path => getComputedStyle(path).stroke))).toEqual(expected);
}

for (const [locale, help, sharedProxy, limitation] of [
  ["ru", "Помощь", "У ChatGPT, Codex и Skydive общий выбор прокси", "Часть запросов может идти напрямую"],
  ["en", "Help", "ChatGPT, Codex and Skydive share this proxy setting", "Some components can ignore proxy settings"],
  ["zh-CN", "帮助", "ChatGPT、Codex 和 Skydive 共用此代理设置", "部分组件可能忽略代理"],
] as const) {
  test(`Help explains the shared ChatGPT proxy and its limits (${locale})`, async ({ page }) => {
    await installTauriMock(page, { locale, mode: "local", populated: true });
    await page.goto("/");
    await page.getByRole("button", { name: help, exact: true }).click();
    const paragraph = page.locator(".help-document p").filter({ hasText: sharedProxy });
    await expect(paragraph).toContainText(limitation);
  });
}

test("application proxies are independent and saving never restarts a client", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await openApplications(page);
  const proxies = ["@common", "proxy_synthetic_1", "proxy_synthetic_2"];
  for (const [index, application] of applications.entries()) {
    await selectApplication(page, application);
    const connection = page.locator(`[data-application-connection="${application.id}"]`);
    await expect(connection.getByRole("button", { name: "Application proxy: Default" })).toBeEnabled();
    await chooseOption(page, connection, "Application proxy", proxies[index]);
    await expectChain(connection.locator(".application-connection-status"), "warning");
  }
  await selectApplication(page, applications[0]);
  const chat = page.locator('[data-application-connection="chatgpt"]');
  await expect(chat.getByRole("button", { name: "Application proxy: Common proxy" })).toBeEnabled();
  await expect(chat.locator(".application-connection-status")).toHaveAccessibleName(/launch it from Relay/);
  await chooseOption(page, chat, "Application proxy", "");
  await expect(chat.getByRole("button", { name: "Application proxy: Default" })).toBeEnabled();
  const invoked = await calls(page);
  expect(invoked.filter(({ command }) => command === "set_application_connection").map(({ args }) => args)).toEqual([
    ...applications.map(({ id }, index) => ({ application: id, proxyId: proxies[index], expectedRevision: "0" })),
    { application: "chatgpt", proxyId: null, expectedRevision: "1" },
  ]);
  expect(invoked.filter(({ command }) => /^(launch_|stop_|restart_|attach_|connect_|set_local_common_proxy)/.test(command))).toEqual([]);
});

test("selecting a ChatGPT proxy keeps the row compact without a separate Skydive action", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await openApplications(page);
  const chat = page.locator('[data-application-connection="chatgpt"]');
  await expect(chat.getByRole("button", { name: "Application proxy: Default" })).toBeEnabled();
  const height = await chat.evaluate((element) => element.clientHeight);
  await chooseOption(page, chat, "Application proxy", "proxy_synthetic_1");
  await expectChain(chat.locator(".application-connection-status"), "warning");
  await expect(chat.getByRole("button", { name: /Skydive/ })).toHaveCount(0);
  expect(await chat.evaluate((element) => element.clientHeight)).toBe(height);
  expect(await chat.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
});

test("tunnel status reflects the bridge, not a saved proxy or a pool check", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, commonProxyConfigured: true });
  await page.goto("/");
  await openApplications(page);
  const icon = page.locator('[data-application-connection="chatgpt"] .application-connection-status');
  for (const [status, style, text] of [
    ["launch", "warning", /launch it from Relay/],
    ["tunnel_failed", "danger", /couldn’t open its last HTTPS tunnel/],
    ["tunnel", "success", /last HTTPS tunnel request/],
  ] as const) {
    await overrideCommand(page, { command: "get_application_connection", application: "chatgpt", result: {
      proxyId: "@common", nativeSupported: false, launchSupported: true, status, revision: "1",
    } });
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect(icon).toHaveAccessibleName(text);
    await expectChain(icon, style);
  }
});

test("only clicking the chain checks the selected proxy and never claims live app traffic", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 900 });
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, commonProxyConfigured: true });
  await page.goto("/");
  await openApplications(page);
  const checks = async () => (await calls(page)).filter(call => call.command === "check_application_connection");
  for (const [index, app] of applications.entries()) {
    await selectApplication(page, app);
    const row = page.locator(`[data-application-connection="${app.id}"]`);
    const icon = row.locator(".application-connection-status");
    await expectChain(icon, "muted");
    await icon.click();
    await expect(row.locator(".relay-option-trigger")).toBeEnabled();
    await chooseOption(page, row, "Application proxy", index === 0 ? "@common" : "proxy_synthetic_1");
    await icon.hover();
    await expect(icon).toHaveAccessibleName(/Click to test the proxy/);
    expect(await checks()).toHaveLength(index);
    const height = await row.evaluate(el => el.clientHeight);
    await icon.click();
    const tooltip = page.getByRole("tooltip");
    await expect(tooltip).toHaveText("HTTPS: success\nWebSocket: not confirmed (HTTP 401)\nProxy route: likely VPN");
    await expectChain(icon, "success", "warning");
    expect(await row.evaluate(el => el.clientHeight)).toBe(height);
    await page.mouse.move(0, 0);
    await expect(tooltip).toBeHidden();
    await icon.hover();
    await expect(tooltip).toContainText("WebSocket: not confirmed");
    await expect(icon).not.toHaveAccessibleName(/last HTTPS tunnel request succeeded/);
    expect(await tooltip.evaluate(node => {
      const bounds = node.getBoundingClientRect();
      return bounds.left >= 0 && bounds.right <= innerWidth && bounds.bottom <= innerHeight;
    })).toBe(true);
    expect((await checks()).at(-1)?.args).toEqual({ application: app.id, expectedRevision: "1" });
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect(icon).toHaveAccessibleName(/Click to test/);
    await expect(icon).not.toHaveAccessibleName(/VPN/);
    await expectChain(icon, "warning", "warning");
    expect(await checks()).toHaveLength(index + 1);
  }
  expect((await calls(page)).filter(call => /^(check_local_stored_proxy|launch_|attach_|set_local_common_proxy)/.test(call.command))).toEqual([]);
});

test("each chain link shows its own probe without hiding an app tunnel failure", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", populated: true, theme: "light", commonProxyConfigured: true });
  await page.goto("/");
  await openApplications(page, true);
  const row = page.locator('[data-application-connection="chatgpt"]');
  await chooseOption(page, row, "Прокси приложения", "@common");
  const icon = row.locator(".application-connection-status");
  for (const [reason, color, text] of [["ok", "success", "работает"], ["timeout", "danger", "таймаут"]] as const) {
    await overrideCommand(page, { command: "check_application_connection", result: {
      proxyId: "@common", status: "tunnel_failed", launchSupported: true, revision: "1",
      check: { failed: reason !== "ok", route: "network", https: { stage: "https", reason: "ok", http: 200 },
        websocket: { stage: "upgrade", reason, http: null } },
    } });
    await icon.click();
    await expect(page.getByRole("tooltip")).toHaveText(
      `HTTPS: работает\nWebSocket: ${text}\nПриложению не удалось открыть HTTPS-туннель.`);
    await expectChain(icon, "success", color);
    await expect(icon).toHaveAccessibleName(/Приложению не удалось открыть HTTPS-туннель/);
  }
});

test("a slow check is single-flight, reports CONNECT failure and clears on selection change", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", populated: true });
  await page.goto("/");
  const row = await openClaudeConnection(page, true);
  await chooseOption(page, row, "Прокси приложения", "proxy_synthetic_1");
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> };
      finishProbe?: () => void;
      count: number;
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.count = 0;
    host.__TAURI_INTERNALS__.invoke = (name, args, options) => name !== "check_application_connection"
      ? invoke(name, args, options) : new Promise(resolve => {
        host.count++;
        host.finishProbe = () => resolve({
          proxyId: "proxy_synthetic_1", nativeSupported: true, status: "saved", revision: "1",
          check: { failed: true, route: "local", https: { stage: "connect", reason: "auth", http: 407 }, websocket: null },
        });
      });
  });
  const icon = row.locator(".application-connection-status");
  await icon.focus();
  await page.keyboard.press("Enter");
  await expect(icon).toHaveAttribute("aria-busy", "true");
  await expect(page.getByRole("tooltip")).toContainText("Relay проверяет прокси");
  await expect(row.locator(".relay-option-trigger")).toBeDisabled();
  await page.keyboard.press("Enter");
  expect(await page.evaluate(() => {
    const host = window as unknown as { finishProbe: () => void; count: number };
    host.finishProbe();
    return host.count;
  })).toBe(1);
  await expect(icon).toHaveAttribute("aria-busy", "false");
  await expect(page.getByRole("tooltip")).toContainText(/HTTPS: CONNECT.*HTTP 407/);
  await expect(page.getByRole("tooltip")).not.toContainText("WebSocket");
  await expectChain(icon, "danger", "muted");
  await expect(icon).toBeFocused();
  await chooseOption(page, row, "Прокси приложения", "proxy_synthetic_2");
  await expect(icon).not.toHaveAccessibleName(/407/);
  await expect(icon).toHaveAccessibleName(/Нажмите, чтобы проверить прокси/);
  await expectChain(icon, "warning", "warning");
});

test("stale checks require a settings refresh before another probe", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  const row = await openClaudeConnection(page);
  await chooseOption(page, row, "Application proxy", "proxy_synthetic_1");
  await page.evaluate(() => {
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    tauri.invoke = (name, args, options) => name === "check_application_connection"
      ? Promise.reject({ code: "connection_changed" }) : invoke(name, args, options);
  });
  const icon = row.locator(".application-connection-status");
  await icon.click();
  await expect(icon).toHaveAccessibleName(/settings changed/);
  await icon.click();
  await expect(icon).toHaveAccessibleName(/Click to test/);
  await expect(row.locator(".relay-option-trigger")).toBeEnabled();
});

test("Claude connection is saved without changing sign-in or launching", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await page.evaluate(async () => {
    const tauri = (window as unknown as { __TAURI_INTERNALS__: { invoke: (name: string, args: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
    await tauri.invoke("rename_local_stored_proxy", { proxyId: "proxy_synthetic_1", label: "Work connection" });
  });
  await openApplications(page);
  const form = await selectApplication(page, applications[1]);
  const connection = page.locator('[data-application-connection="claude-desktop"]');
  expect(await connection.evaluate((element) => element.closest(".application-launch-settings") === null)).toBe(true);
  await expect(form.locator("[data-application-connection]")).toHaveCount(0);
  await expect(connection.getByRole("button", { name: "Application proxy: Default" })).toBeEnabled();
  await chooseOption(page, connection, "Application proxy", "proxy_synthetic_1");
  await expectChain(connection.locator(".application-connection-status"), "warning");
  await expect(connection.locator("small, p, [role=alert]")).toHaveCount(0);
  await selectApplication(page, applications[0]);
  await selectApplication(page, applications[1]);
  await expect(connection.getByRole("button", { name: "Application proxy: Work connection" })).toBeEnabled();
  await chooseOption(page, connection, "Application proxy", "");
  await expect(connection.getByRole("button", { name: "Application proxy: Default" })).toBeEnabled();
  const invoked = await calls(page);
  expect(invoked.filter((call) => call.command === "set_application_connection").map((call) => call.args)).toEqual([
    { application: "claude-desktop", proxyId: "proxy_synthetic_1", expectedRevision: "0" },
    { application: "claude-desktop", proxyId: null, expectedRevision: "1" },
  ]);
  expect(invoked.filter((call) => /^(launch_|stop_|restart_|attach_|connect_)/.test(call.command))).toEqual([]);
});

test("a removed application connection is shown as unavailable, not as the default", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await overrideCommand(page, { command: "get_application_connection", result: {
    proxyId: "proxy_removed", nativeSupported: true, status: "saved", revision: "0",
  } });
  const connection = await openClaudeConnection(page);
  await expect(connection.getByRole("button", { name: "Application proxy: Connection unavailable" })).toBeEnabled();
  await expectChain(connection.locator(".application-connection-status"), "danger");
  await connection.locator(".application-connection-status").hover();
  await expect(page.getByRole("tooltip")).toHaveText("Connection unavailable");
});

test("default Claude connection does not depend on reading the proxy pool", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await page.evaluate(() => {
    const tauri = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    tauri.invoke = (name, args, options) => name === "get_local_proxy_pool"
      ? Promise.reject({ code: "synthetic_proxy_pool_unavailable" }) : invoke(name, args, options);
  });
  const connection = await openClaudeConnection(page);
  const icon = connection.locator(".application-connection-status");
  await expectChain(icon, "muted");
  await expect(icon).toHaveAttribute("aria-label", "Connection status: Default");
  await expect(connection.locator("p, small, [role=alert]")).toHaveCount(0);
  expect((await calls(page)).filter((call) => /^(launch_|stop_|restart_|attach_|connect_)/.test(call.command))).toEqual([]);
});

test("a failed save leaves the prior choice intact and shows the error only in the icon tooltip", async ({ page }) => {
  await installTauriMock(page, { locale: "ru", mode: "local", populated: true });
  await page.goto("/");
  await page.evaluate(() => {
    const tauri = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    tauri.invoke = (name, args, options) => name === "set_application_connection"
      ? Promise.reject({ code: "connection_changed" })
      : invoke(name, args, options);
  });
  const connection = await openClaudeConnection(page, true);
  await chooseOption(page, connection, "Прокси приложения", "proxy_synthetic_1");
  await expect(connection.getByRole("alert")).toHaveCount(0);
  const icon = connection.locator(".application-connection-status");
  await expectChain(icon, "danger");
  await icon.hover();
  await expect(page.getByRole("tooltip")).toHaveText("Настройки приложения изменились. Нажмите значок, чтобы обновить.");
  await icon.blur();
  await icon.focus();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await expect(connection.getByRole("button", { name: "Прокси приложения: По умолчанию" })).toBeEnabled();
});

test("upstream protocol is independent per application and does not restart clients", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await openApplications(page);
  const protocols = ["messages", "responses", "gemini"];
  for (const [index, application] of applications.entries()) {
    await selectApplication(page, application);
    const control = page.locator(`[data-application-protocol="${application.id}"]`);
    await expect(control.getByRole("button", { name: /^Request format:/ })).toBeEnabled();
    await chooseOption(page, control, "Request format", protocols[index]);
  }
  await selectApplication(page, applications[0]);
  await expect(page.getByRole("button", { name: "Request format: Anthropic Messages" })).toBeVisible();
  const invoked = await calls(page);
  expect(invoked.filter((call) => call.command === "set_application_upstream_protocol").map((call) => call.args)).toEqual([
    { application: "chatgpt", policy: "messages", expected: "auto" },
    { application: "claude-desktop", policy: "responses", expected: "auto" },
    { application: "opencode", policy: "gemini", expected: "auto" },
  ]);
  expect(invoked.filter((call) => /^(launch_|stop_|restart_|attach_|connect_)/.test(call.command))).toEqual([]);
});

test("OpenCode transport is saved independently of the request format without relaunching", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await openApplications(page);
  const transport = page.locator('[data-application-transport="opencode"]');
  await expect(transport).toHaveCount(0);
  await selectApplication(page, applications[2]);
  await expect(transport.getByRole("button", { name: "Transport: Automatic" })).toBeEnabled();
  await chooseOption(page, transport, "Transport", "websocket");
  await expect(transport.getByRole("status")).toHaveCount(1);
  await chooseOption(page, page, "Request format", "messages");
  await expect(transport.getByRole("button", { name: "Transport: WebSocket" })).toBeEnabled();
  await expect(page.getByText("Reconnect this application to the pool to apply the selection.")).toHaveCount(1);
  await selectApplication(page, applications[1]);
  await expect(transport).toHaveCount(0);
  await selectApplication(page, applications[2]);
  await expect(transport.getByRole("button", { name: "Transport: WebSocket" })).toBeEnabled();
  await chooseOption(page, transport, "Transport", "http");
  await expect(transport.getByRole("button", { name: "Transport: HTTP" })).toBeEnabled();
  await chooseOption(page, transport, "Transport", "auto");
  await expect(transport.getByRole("button", { name: "Transport: Automatic" })).toBeEnabled();
  await expect(page.getByRole("button", { name: "Request format: Anthropic Messages" })).toBeEnabled();
  const invoked = await calls(page);
  expect(invoked.filter(call => call.command === "set_opencode_transport").map(call => call.args)).toEqual([
    { transport: "websocket", expected: "auto" },
    { transport: "http", expected: "websocket" },
    { transport: "auto", expected: "http" },
  ]);
  expect(invoked.filter(call => call.command === "set_application_upstream_protocol")).toHaveLength(1);
  expect(invoked.filter(call => /^(launch_|stop_|restart_|attach_|connect_)/.test(call.command))).toEqual([]);
});

test("a failed OpenCode transport change keeps the prior choice until reload", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await openApplications(page);
  await selectApplication(page, applications[2]);
  const transport = page.locator('[data-application-transport="opencode"]');
  await overrideCommand(page, { command: "set_opencode_transport", failTimes: 1 });
  await chooseOption(page, transport, "Transport", "websocket");
  await expect(transport.getByRole("alert")).toContainText("Could not confirm the transport change");
  const select = transport.getByRole("button", { name: "Transport: Automatic" });
  await expect(select).toBeDisabled();
  await transport.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(select).toBeEnabled();
  await expect(transport.getByRole("alert")).toHaveCount(0);
});

test("proxy reachability never claims an application route is active", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await page.evaluate(async () => {
    const tauri = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = tauri.invoke.bind(tauri);
    const pool = await invoke("get_local_proxy_pool") as { entries: { lastCheck?: unknown }[] };
    pool.entries[0].lastCheck = null;
    pool.entries[1].lastCheck = { ip: "192.0.2.1", checkedAtMs: Date.now(), errorCode: null };
    pool.entries[2].lastCheck = { ip: null, checkedAtMs: Date.now(), errorCode: "proxy_check_timeout" };
    tauri.invoke = (name, args, options) => name === "get_local_proxy_pool" ? Promise.resolve(pool)
      : invoke(name, args, options);
  });
  const connection = await openClaudeConnection(page);
  const states = ["warning", "warning", "danger"] as const;
  for (const [index, status] of states.entries()) {
    await overrideCommand(page, { command: "get_application_connection", result: {
      proxyId: `proxy_synthetic_${index + 1}`, nativeSupported: true, status: "saved", revision: String(index),
    } });
    const icon = connection.locator(".application-connection-status");
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expectChain(icon, status);
    await expect(connection.locator("p, small, [role=alert]")).toHaveCount(0);
    await icon.hover();
    await expect(page.getByRole("tooltip")).toBeVisible();
    if (index === 1) {
      await expect(page.getByRole("tooltip")).toContainText("Saved in the application. Restart it to apply.");
    }
    expect(await icon.evaluate((element) => getComputedStyle(element).color)).not.toBe("rgba(0, 0, 0, 0)");
    await page.screenshot({ path: `output/playwright/claude-connection-${index}-${status}.png` });
    await page.mouse.move(0, 0);
  }
});

test("connection loading and failed reads stay in the icon and retry without launching", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await overrideCommand(page, { command: "get_application_connection", failTimes: 1 });
  const connection = await openClaudeConnection(page);
  const icon = connection.locator(".application-connection-status");
  await expectChain(icon, "danger");
  await expect(connection.locator(".relay-option-trigger")).toBeDisabled();
  await expect(connection.locator("p, small, [role=alert]")).toHaveCount(0);
  await page.keyboard.press("Tab");
  await icon.focus();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await icon.click();
  await expect(connection.locator(".relay-option-trigger")).toBeEnabled();
  await expectChain(icon, "muted");
  expect((await calls(page)).filter((call) => /^(launch_|stop_|restart_|attach_|connect_)/.test(call.command))).toEqual([]);
});

test("refresh reads native settings without starting a proxy probe or claiming application routing", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true, gatewayRunning: false });
  await page.goto("/");
  await page.evaluate(async () => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> };
      finishConnectionRead?: () => void;
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    const pool = await invoke("get_local_proxy_pool") as { entries: { lastCheck?: unknown }[] };
    pool.entries[0].lastCheck = null;
    const setting = { proxyId: "proxy_synthetic_1", nativeSupported: true, status: "saved", revision: "0" };
    let reads = 0;
    host.__TAURI_INTERNALS__.invoke = (name, args, options) => name === "get_local_proxy_pool" ? Promise.resolve(pool)
      : name === "get_application_connection" && (args as { application: string }).application === "claude-desktop" ? reads++ === 0 ? Promise.resolve(setting) : new Promise((resolve) => {
        host.finishConnectionRead = () => resolve(setting);
      }) : invoke(name, args, options);
  });
  const connection = await openClaudeConnection(page);
  const icon = connection.locator(".application-connection-status");
  await expectChain(icon, "warning");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(icon.locator(".spin")).toBeVisible();
  await expect(icon).toHaveAttribute("aria-busy", "true");
  await expect(connection.locator(".relay-option-trigger")).toBeDisabled();
  await page.evaluate(() => (window as unknown as { finishConnectionRead: () => void }).finishConnectionRead());
  await expectChain(icon, "warning");
  await icon.hover();
  await expect(page.getByRole("tooltip")).toContainText("Saved in the application. Restart it to apply.");
  await expect(connection.locator(".relay-option-trigger")).toBeEnabled();
  await expect(connection.locator("p, small, [role=alert]")).toHaveCount(0);
  expect((await calls(page)).filter(({ command }) => /^(check_local_stored_proxy|check_application_connection)$/.test(command))).toEqual([]);
});

test("a late Claude connection read cannot overwrite settings reloaded on focus", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (name: string, args?: unknown, options?: unknown) => Promise<unknown> };
      finishStaleConnectionRead?: () => void;
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = (name, args, options) => {
      if (name !== "get_application_connection" || (args as { application: string }).application !== "claude-desktop") return invoke(name, args, options);
      if (host.finishStaleConnectionRead) return Promise.resolve({
        proxyId: null, nativeSupported: true, status: "default", revision: "0",
      });
      return new Promise((resolve) => {
        host.finishStaleConnectionRead = () => resolve({
          proxyId: "proxy_synthetic_1", nativeSupported: true, status: "saved", revision: "stale",
        });
      });
    };
  });
  const connection = await openClaudeConnection(page);
  await expect(connection.locator(".application-connection-status")).toHaveAttribute("aria-busy", "true");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  const defaultChoice = connection.getByRole("button", { name: "Application proxy: Default" });
  await expect(defaultChoice).toBeEnabled();
  await page.evaluate(async () => {
    (window as unknown as { finishStaleConnectionRead: () => void }).finishStaleConnectionRead();
    await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  });
  await expect(defaultChoice).toBeEnabled();
  await chooseOption(page, connection, "Application proxy", "proxy_synthetic_1");
  expect((await calls(page)).filter(({ command }) => command === "set_application_connection").at(-1)?.args)
    .toEqual({ application: "claude-desktop", proxyId: "proxy_synthetic_1", expectedRevision: "0" });
});

test("unsupported Claude configurations disable saving without offering a service", async ({ page }) => {
  await installTauriMock(page, { locale: "en", claudeConnectionSupported: false });
  await page.goto("/");
  const connection = await openClaudeConnection(page);
  await expect(connection.locator(".relay-option-trigger")).toBeDisabled();
  const icon = connection.locator(".application-connection-status");
  await expectChain(icon, "danger");
  await icon.hover();
  await expect(page.getByRole("tooltip")).toHaveText("This Claude Desktop configuration does not support the selected connection.");
  await expect(connection.locator("p, small, [role=alert]")).toHaveCount(0);
  expect((await calls(page)).filter(({ command }) => command === "set_application_connection")).toEqual([]);
});

test("legacy selections stay visible and can be cleared without a native adapter", async ({ page }) => {
  await installTauriMock(page, { locale: "en" });
  await page.goto("/");
  await overrideCommand(page, { command: "get_application_connection", result: {
    proxyId: "proxy_synthetic_1", nativeSupported: false, status: "legacy", revision: "old",
  } });
  await overrideCommand(page, { command: "set_application_connection", record: true, result: {
    proxyId: null, nativeSupported: false, status: "unsupported", revision: "new",
  } });
  const connection = await openClaudeConnection(page);
  await expectChain(connection.locator(".application-connection-status"), "danger");
  await chooseOption(page, connection, "Application proxy", "");
  await expect(connection.getByRole("button", { name: "Application proxy: Default" })).toBeDisabled();
  expect((await calls(page)).filter(({ command }) => command === "set_application_connection").at(-1)?.args)
    .toEqual({ application: "claude-desktop", proxyId: null, expectedRevision: "old" });
});

test("upstream protocol only offers backend choices and retains the saved value after failure", async ({ page }) => {
  await installTauriMock(page, { locale: "en", mode: "local", populated: true });
  await page.goto("/");
  await overrideCommand(page, { command: "get_application_upstream_protocol", result: {
    policy: "responses", available: ["auto", "responses"], reconnectRequired: true,
  } });
  await overrideCommand(page, { command: "set_application_upstream_protocol", failTimes: 1, record: true });
  await openApplications(page);
  const control = page.locator('[data-application-protocol="chatgpt"]');
  await expect(control.getByText("Reconnect this application to the pool to apply the selection.")).toBeVisible();
  await control.getByRole("button", { name: "Request format: OpenAI Responses" }).click();
  await expect(page.getByRole("option")).toHaveCount(2);
  await page.getByRole("option", { name: "Automatic", exact: true }).click();
  await expect(control.getByRole("alert")).toContainText("Could not confirm the request format change");
  await expect(control.getByRole("button", { name: "Request format: OpenAI Responses" })).toBeDisabled();
  await overrideCommand(page, { command: "get_application_upstream_protocol", result: {
    policy: "auto", available: ["auto"], reconnectRequired: false,
  } });
  await control.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(control.getByRole("button", { name: "Request format: Automatic" })).toBeEnabled();
  expect((await calls(page)).filter(call => call.command === "set_application_upstream_protocol")).toHaveLength(1);
  await expect(control.getByRole("alert")).toHaveCount(0);
});

for (const { width, theme } of [390, 1280].flatMap((width) =>
  (["dark", "light"] as const).map((theme) => ({ width, theme })))) {
  test(`account is outlined and grouped application selectors align at ${width}px in ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await installTauriMock(page, { locale: "ru", mode: "local", populated: true, theme });
    await page.goto("/");
    await openApplications(page, true);
    const settings = page.locator(".integration-chatgpt-settings");
    const control = page.locator('[data-application-protocol="chatgpt"]');
    const reference = settings.locator(".codex-memory-model-menu .relay-option-trigger").first();
    await expect(reference).toBeEnabled();
    const account = settings.locator(".client-setup .relay-option-trigger");
    await expect(account).toHaveCSS("border-top-width", "1px");
    await expect(account).toHaveCSS("border-top-style", "solid");
    expect(await settings.locator("h3, h4").allTextContents()).toEqual([
      "Аккаунт в Codex", "Подключение", "Прокси приложения", "Формат запросов", "WebSocket",
      "Память и фон", "Извлечение памяти", "Сводки памяти", "Фоновые задачи",
    ]);
    const selectors = settings.locator(".gateway-setting-row .relay-option-trigger");
    await expect(selectors).toHaveCount(4);
    for (const trigger of await selectors.all()) {
      await expect(trigger).toHaveCSS("border-top-width", "0px");
      await expect(trigger).toHaveCSS("text-align", "end");
    }
    await control.scrollIntoViewIfNeeded();
    await expect(control.getByRole("button", { name: /^Формат запросов:/ })).toBeEnabled();
    await expect(control.getByRole("heading")).toHaveAccessibleDescription("Автоматически — Relay сам выбирает формат для поставщика модели. Вручную — использует только выбранный.");
    expect(await control.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await page.screenshot({ path: `output/playwright/application-protocol-ru-${width}-${theme}.png` });
    await page.locator(".integration-picker").getByRole("tab", { name: "OpenCode", exact: true }).click();
    const transport = page.locator('[data-application-transport="opencode"]');
    const trigger = transport.getByRole("button", { name: "Транспорт: Автоматически" });
    await expect(trigger).toBeEnabled();
    await expect(trigger).toHaveCSS("border-top-width", "0px");
    await expect(trigger).toHaveCSS("text-align", "end");
    expect(await transport.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
    await trigger.click();
    await expect(page.getByRole("option")).toHaveText(["Автоматически", "WebSocket", "HTTP"]);
    await expect(page.getByRole("option", { name: "HTTP", exact: true })).toBeInViewport();
    await page.screenshot({ path: `output/playwright/opencode-transport-ru-${width}-${theme}.png` });
  });
}

async function calls(page: Page) {
  return page.evaluate(() => (window as unknown as {
    __TAURI_TEST_INVOKES__: InvokeCall[];
  }).__TAURI_TEST_INVOKES__);
}

async function openApplications(page: Page, russian = false) {
  await page.getByRole("button", { name: russian ? "Доступ" : "Access", exact: true }).click();
  await expect(page.locator(".integration-picker")).toBeVisible();
}

async function openClaudeConnection(page: Page, russian = false) {
  await openApplications(page, russian);
  await selectApplication(page, applications[1]);
  return page.locator('[data-application-connection="claude-desktop"]');
}

async function selectApplication(page: Page, application: typeof applications[number]) {
  await page.locator(".application-workspace .integration-picker").getByRole("tab", { name: application.name, exact: true }).click();
  const trigger = page.locator(".application-path-trigger");
  if (await trigger.getAttribute("aria-expanded") === "false") await trigger.click();
  const form = page.locator(`.application-launch-path[data-application="${application.id}"]`);
  await expect(form.getByRole("textbox")).toBeEnabled();
  return form;
}

async function overrideCommand(page: Page, override: { command: string; application?: string; failTimes?: number; error?: string; result?: unknown; record?: boolean }) {
  await page.evaluate((override) => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: { invoke: (command: string, args?: unknown, options?: unknown) => Promise<unknown> };
    }).__TAURI_INTERNALS__;
    const invoke = internals.invoke.bind(internals);
    let remaining = override.failTimes ?? 0;
    internals.invoke = (command, args, options) => {
      if (command !== override.command) return invoke(command, args, options);
      if (command === "get_application_connection" && (args as { application: string }).application !== (override.application ?? "claude-desktop")) return invoke(command, args, options);
      if (override.record) {
        (window as unknown as { __TAURI_TEST_INVOKES__: unknown[] }).__TAURI_TEST_INVOKES__.push({ command, args });
      }
      if (remaining > 0) {
        remaining -= 1;
        return Promise.reject(override.error ?? "Synthetic application setting failure");
      }
      return "result" in override ? Promise.resolve(override.result) : invoke(command, args, options);
    };
  }, override);
}

for (const application of applications) {
  test(`${application.name} path editor keeps the folder picker and Save`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true, gatewayRunning: false });
    await page.goto("/");
    await openApplications(page);
    const form = await selectApplication(page, application);
    await expect(page.locator(".application-path-trigger")).toHaveAttribute("aria-expanded", "true");
    const input = form.getByRole("textbox", { name: "Application path", exact: true });
    const picker = form.getByRole("button", { name: "Browse application", exact: true });
    await expect(input).toHaveValue("");
    await expect(input).toHaveAttribute("placeholder", application.detected);
    await expect(form.getByRole("button")).toHaveCount(3);
    await expect(picker).toHaveText("");
    await expect(picker.locator("svg")).toHaveCount(1);
    await expect(form.locator("p")).toHaveCount(0);
    await expect(form.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
    await expect(form.getByRole("button", { name: "Automatic", exact: true })).toHaveCount(0);

    await input.fill(`  ${application.path}  `);
    await form.getByRole("button", { name: "Save", exact: true }).click();
    await expect(form.getByRole("status")).toHaveText("Saved.");
    await expect(input).toHaveValue(application.path);
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path").map((call) => call.args))
      .toEqual([{ application: application.id, path: application.path }]);

    await form.getByRole("button", { name: "Browse application", exact: true }).click();
    await expect(input).toHaveValue(application.detected);
    expect((await calls(page)).filter((call) => call.command === "pick_application_launch_path").at(-1)?.args)
      .toEqual({ application: application.id, path: application.path });
    await expect(form.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path")).toHaveLength(1);
    await input.press("Enter");
    await expect(form.getByRole("status")).toHaveText("Saved.");
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path").at(-1)?.args)
      .toEqual({ application: application.id, path: application.detected });

    await input.fill("");
    await form.getByRole("button", { name: "Save", exact: true }).click();
    await expect(form.getByRole("status")).toHaveText("Saved.");
    await expect(input).toHaveValue("");
    await expect(form.getByRole("button", { name: "Cancel", exact: true })).toBeVisible();
    await expect(form.getByRole("button", { name: "Automatic", exact: true })).toHaveCount(0);
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path").at(-1)?.args)
      .toEqual({ application: application.id, path: null });
    expect((await calls(page)).filter((call) => /^(launch_|restart_|connect_|attach_|restore_)/.test(call.command))).toEqual([]);
  });

  test(`${application.name} opens the picker at the detected path or unsaved draft`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await openApplications(page);
    const form = await selectApplication(page, application);
    const picker = form.getByRole("button", { name: "Browse application", exact: true });
    await picker.click();
    await expect(form.getByRole("textbox")).toHaveValue(application.detected);
    expect((await calls(page)).filter((call) => call.command === "pick_application_launch_path").at(-1)?.args)
      .toEqual({ application: application.id, path: application.detected });

    await form.getByRole("textbox").fill(`  ${application.path}  `);
    await picker.click();
    await expect(form.getByRole("textbox")).toHaveValue(application.detected);
    expect((await calls(page)).filter((call) => call.command === "pick_application_launch_path").at(-1)?.args)
      .toEqual({ application: application.id, path: application.path });
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path")).toEqual([]);
  });
}

test("paths remain independent when switching application tabs and the API stays visible", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await openApplications(page);
  for (const application of applications) {
    const form = await selectApplication(page, application);
    await form.getByRole("textbox").fill(application.path);
    await form.getByRole("button", { name: "Save", exact: true }).click();
    await expect(form.getByRole("status")).toHaveText("Saved.");
  }
  for (const application of applications) {
    const form = await selectApplication(page, application);
    await expect(form.getByRole("textbox")).toHaveValue(application.path);
    if (application.id === "chatgpt") {
      await expect(page.locator(".oauth-binding-settings")).toBeVisible();
      await expect(page.locator(".codex-feature-control")).toHaveCount(2);
    }
    if (application.id === "claude-desktop") {
      const panel = page.getByRole("tabpanel", { name: "Claude Desktop", exact: true });
      await expect(panel).not.toContainText("configLibrary");
      await expect(panel.getByRole("button", { name: /^(Connect|Launch|Disconnect and restore)$/ })).toHaveCount(0);
    }
  }
  expect((await calls(page)).filter((call) => call.command.includes("claude_desktop"))).toEqual([]);
  await expect(page.locator(".gateway-page")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".application-path-trigger")).toBeFocused();
  await expect(page.locator(".application-launch-path")).toBeHidden();
});

test("a cancelled native picker preserves an unsaved draft", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await overrideCommand(page, { command: "pick_application_launch_path", result: null });
  await openApplications(page);
  const form = await selectApplication(page, applications[1]);
  await form.getByRole("textbox").fill(applications[1].path);
  await form.getByRole("button", { name: "Browse application", exact: true }).click();
  await expect(form.getByRole("textbox")).toHaveValue(applications[1].path);
  await expect(form.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
  await expect(form.getByRole("alert")).toHaveCount(0);
  expect((await calls(page)).filter((call) => call.command === "set_application_launch_path")).toEqual([]);
});

test("launch-path load errors are explicit and retryable", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await overrideCommand(page, { command: "get_application_launch_path", failTimes: Number.MAX_SAFE_INTEGER });
  await openApplications(page);
  const form = page.locator('.application-launch-path[data-application="chatgpt"]');
  await expect(form.getByRole("alert")).toContainText("Could not load the launch path.");
  await expect(form.getByRole("textbox")).toBeDisabled();
  await expect(form.getByRole("button", { name: "Browse application", exact: true })).toBeDisabled();
  await overrideCommand(page, { command: "get_application_launch_path", result: { path: null, detectedPath: applications[0].detected } });
  await form.getByRole("button", { name: "Retry", exact: true }).click();
  await expect(form.getByRole("textbox")).toBeEnabled();
  await expect(form.getByRole("alert")).toHaveCount(0);
});

test("save errors retain the draft without replacing the saved path", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await openApplications(page);
  const form = await selectApplication(page, applications[1]);
  await form.getByRole("textbox").fill(applications[1].path);
  await form.getByRole("button", { name: "Save", exact: true }).click();
  await expect(form.getByRole("status")).toHaveText("Saved.");
  await overrideCommand(page, { command: "set_application_launch_path", failTimes: 1 });
  const draft = "C:\\Synthetic CLI\\claude.exe";
  await form.getByRole("textbox").fill(draft);
  await form.getByRole("button", { name: "Save", exact: true }).click();
  const error = "Could not confirm the launch path. Check the path and write permissions.";
  await expect(form.getByRole("alert")).toHaveText(error);
  await expect(form.getByRole("textbox")).toHaveAccessibleDescription(error);
  await expect(form.getByRole("textbox")).toHaveValue(draft);
  await expect(form.getByRole("status")).toHaveCount(0);
  await expect(form.getByRole("button", { name: "Save", exact: true })).toBeEnabled();
  await selectApplication(page, applications[2]);
  await selectApplication(page, applications[1]);
  await expect(form.getByRole("textbox")).toHaveValue(applications[1].path);
});

test("native picker errors leave the current draft editable", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await overrideCommand(page, { command: "pick_application_launch_path", failTimes: 1 });
  await openApplications(page);
  const form = await selectApplication(page, applications[2]);
  await form.getByRole("textbox").fill(applications[2].path);
  await form.getByRole("button", { name: "Browse application", exact: true }).click();
  await expect(form.getByRole("alert")).toContainText("Could not select the application.");
  await expect(form.getByRole("textbox")).toHaveValue(applications[2].path);
  await expect(form.getByRole("textbox")).toBeEnabled();
  expect((await calls(page)).filter((call) => call.command === "set_application_launch_path")).toEqual([]);
});

for (const mode of ["local"] as const) {
  test(`${mode} mode keeps application launch preferences on this computer`, async ({ page }) => {
    await installTauriMock(page, { mode, locale: "en", populated: true });
    await page.goto("/");
    await openApplications(page);
    for (const application of applications) {
      const form = await selectApplication(page, application);
      await expect(form.getByRole("button")).toHaveCount(3);
      await expect(form.locator("p")).toHaveCount(0);
      await form.getByRole("textbox").fill(application.path);
      await form.getByRole("button", { name: "Save", exact: true }).click();
      await expect(form.getByRole("status")).toHaveText("Saved.");
    }
    expect((await calls(page)).filter((call) => /^(set_application_launch_path|update_remote_|set_remote_|connect_claude_|attach_)/.test(call.command)))
      .toEqual(applications.map((application) => ({ command: "set_application_launch_path", args: { application: application.id, path: application.path } })));
    expect((await calls(page)).filter((call) => call.command.includes("claude_desktop"))).toEqual([]);
  });
}

test("overview keeps Access available without loading launch preferences", async ({ page }) => {
  await installTauriMock(page, { mode: "local", locale: "en", populated: true });
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Overview", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Access", exact: true })).toBeVisible();
  expect((await calls(page)).filter((call) => call.command.includes("application_launch_path"))).toEqual([]);
});

for (const detection of ["missing", "packaged"] as const) {
  test(`${detection} automatic detection does not expose a profile or shell command as a launch path`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true });
    await page.goto("/");
    await overrideCommand(page, { command: "get_application_launch_path", result: {
      path: null,
      detectedPath: detection === "missing" ? null : "shell:AppsFolder\\Anthropic.Claude_test!App",
    } });
    await openApplications(page);
    const form = await selectApplication(page, applications[1]);
    await expect(form.getByRole("textbox")).toHaveValue("");
    await expect(form.getByRole("textbox")).toHaveAttribute("placeholder", detection === "missing"
      ? "Select an application" : "Installed Windows application");
    await expect(form.getByRole("button", { name: "Browse application", exact: true })).toBeEnabled();
    expect((await calls(page)).filter((call) => call.command === "set_application_launch_path")).toEqual([]);
  });
}

for (const locale of ["en", "ru"] as const) {
  for (const scenario of [
    { width: 1160, theme: "light", expanded: false },
    { width: 390, theme: "dark", expanded: false },
    { width: 390, theme: "dark", expanded: true },
  ] as const) {
    test(`application paths fit ${locale} at ${scenario.width}px with sidebar ${scenario.expanded ? "expanded" : "collapsed"}`, async ({ page }) => {
      const russian = locale === "ru";
      await page.setViewportSize({ width: scenario.width, height: 900 });
      await installTauriMock(page, { mode: "local", locale, theme: scenario.theme, populated: true });
      await page.goto("/");
      await openApplications(page, russian);
      if (scenario.expanded) await page.getByRole("button", { name: russian ? "Развернуть боковую панель" : "Expand sidebar", exact: true }).click();
      for (const application of applications) {
        const form = await selectApplication(page, application);
        await expect(form.getByRole("button")).toHaveCount(3);
        await expect(form.getByRole("button", { name: russian ? "Выбрать приложение" : "Browse application", exact: true })).toBeVisible();
        await expect(form.locator("p")).toHaveCount(0);
        await form.getByRole("textbox", { name: russian ? "Путь приложения" : "Application path", exact: true }).fill(application.path);
        await form.getByRole("button", { name: russian ? "Сохранить" : "Save", exact: true }).click();
        await expect(form.getByRole("status")).toBeVisible();
        expect(await form.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        expect(await form.locator("input, button").evaluateAll((elements) => elements.every((element) => {
          const box = element.getBoundingClientRect();
          const form = element.closest("form")!.getBoundingClientRect();
          return box.left >= form.left && box.right <= form.right + 1 && box.right <= innerWidth + 1;
        }))).toBe(true);
        const connection = page.locator(`[data-application-connection="${application.id}"]`);
        await expect(connection.getByRole("button", { name: russian ? "Прокси приложения: По умолчанию" : "Application proxy: Default" })).toBeEnabled();
        expect(await connection.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        await page.screenshot({ path: `output/playwright/launch-path-${application.id}-${locale}-${scenario.width}-${scenario.expanded ? "expanded" : "collapsed"}.png` });
      }
    });
  }
}
