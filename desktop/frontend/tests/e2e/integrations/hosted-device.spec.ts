import { expect, test, type Page } from "../../support/bun-playwright";
import { hostedOwnerSections } from "@shared/hosted/hostedOwnerWorkspace";
import { emitTauriEvent, installTauriMock } from "../tauri-mock";

const navigate = (page: Page, name: string) => page.locator(".relay-sidebar").getByRole("button", { name, exact: true }).click();
async function openConnection(page: Page, locale: "en" | "ru" = "en") {
  const modes = locale === "ru" ? ["На устройстве", "На сервере"] : ["Computer", "Relay Hosted"];
  const menu = page.locator(".mode-picker").getByRole("menu");
  await page.locator(".mode-picker-trigger").click();
  await expect(menu.locator("button")).toHaveText(modes);
  await menu.getByRole("menuitemradio", { name: modes[1], exact: true }).click();
}
const pairedDevice = (origin: string, installation = crypto.randomUUID(), device = crypto.randomUUID(), approval_code = "synthetic review") => ({
  destination: { origin, installation, device }, approval_code,
  invitation: `${origin}/admin/connections#relay-device=${installation}.${device}`,
});

test("Desktop reads a previously paired server and forgets it only on confirmation", async ({page}, info) => {
  const saved = pairedDevice("https://operator.example");
  await installTauriMock(page, { mode: "hosted", locale: "en", populated: true, hostedDevice: saved });
  await page.goto("/");
  const mainNav = page.locator(".sidebar-main-nav");
  await expect(mainNav).toHaveCount(0);
  const pairing = page.locator(".hosted-paired-access");
  const pane = page.locator(".hosted-page .hosted-device-pane");
  await page.evaluate(data => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: {invoke: (cmd:string,args?:Record<string,unknown>)=>Promise<unknown>};
      deviceCalls: string[];
    };
    host.deviceCalls = [];
    const native = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    let reads = 0;
    host.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
      if (!["read_hosted_access","read_hosted_connections","forget_hosted_device"].includes(cmd)) return native(cmd,args);
      host.deviceCalls.push(cmd);
      if (args?.invitation !== data.invitation) throw "invalid_device_invitation";
      if (cmd === "read_hosted_access") return null; // pre-scope server
      if (cmd === "forget_hosted_device") return;
      if (++reads === 5) throw "device_not_authorized";
      const second = args?.after === data.destination.device;
      if (!second && args?.after !== null) throw "invalid_device_cursor";
      return {scope:"connections.read",device_id:data.destination.device,installation_id:data.destination.installation,
        items:[{id:data.destination.device, label:second?"Later source":"First source", proxy_bound:!second,
          credential_state:"stored",verified_models:second?[]:["sample-model"]}],
        next_after:second?null:data.destination.device, expires_at_s:Math.floor(Date.now()/1000)+86400};
    };
  }, saved);
  await expect(pairing.getByRole("textbox", { name: "Approval code for the admin panel" })).toHaveValue(saved.approval_code);
  await expect(pairing.getByText(saved.destination.origin,{exact:true})).toBeVisible();
  await expect(mainNav).toHaveCount(0);
  const calls = () => page.evaluate(() => (window as unknown as {deviceCalls:string[]}).deviceCalls);
  expect(await calls()).toEqual([]);
  await pairing.getByRole("button",{name:"Check access"}).click();
  await expect(mainNav.getByRole("button", { name: "Connections" })).toHaveAttribute("aria-current", "page");
  await expect(pane.getByText("First source")).toBeVisible();
  await openConnection(page);
  await expect(pairing.getByRole("status")).toContainText("Access until");
  await expect(mainNav.locator("[aria-current]")).toHaveCount(0);
  await expect(mainNav.getByRole("button")).toHaveText(["Overview", "Connections", "Pool", "Usage"]);
  await navigate(page, "Usage");
  await expect(pane.getByText("This device was not granted access to this section.")).toBeVisible();
  expect(await calls()).toEqual(["read_hosted_access", ...Array(2).fill("read_hosted_connections")]);
  await navigate(page, "Connections");
  await expect(pane.getByText("First source")).toBeVisible();
  await expect(pane.getByRole("tablist")).toHaveCount(0);
  await expect(pane.getByText("Proxy assigned")).toBeVisible();
  for (const width of [320,1024]) {
    await page.setViewportSize({width,height:760});
    expect(await pane.evaluate(n=>n.scrollWidth<=n.clientWidth)).toBe(true);
  }
  await pane.screenshot({path:info.outputPath("device-sources.png")});
  await pane.getByRole("button",{name:"Next page"}).click();
  await expect(pane.getByText("Later source")).toBeVisible();
  await pane.getByRole("button",{name:"Back",exact:true}).click();
  await expect(page.locator(".hosted-connect").getByRole("alert")).toContainText("no access");
  await expect(mainNav).toHaveCount(0);
  await expect(pane.getByText("Later source")).toHaveCount(0);
  const forget = pairing.getByRole("button",{name:"Forget on this computer"});
  await forget.click();
  await pairing.getByRole("button",{name:"Cancel",exact:true}).click();
  expect(await calls()).not.toContain("forget_hosted_device");
  await forget.click();
  await pairing.getByRole("button",{name:"Confirm local removal"}).click();
  await expect(forget).toHaveCount(0);
  await expect(mainNav).toHaveCount(0);
  expect(await calls()).toEqual(["read_hosted_access",...Array(5).fill("read_hosted_connections"),"forget_hosted_device"]);
});

test("Desktop keeps the server form through sign-in and shares appearance without reopening the owner session", async ({ page }, info) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await installTauriMock(page, { mode: "hosted", locale: "ru", theme: "system", gatewayRunning: true });
  await page.goto("/");
  const origin = "https://relay.example";
  await page.evaluate(origin => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
      adminCalls: { cmd: string; args?: Record<string, unknown> }[];
    };
    host.adminCalls = [];
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!["open_hosted_admin", "close_hosted_admin", "navigate_hosted_admin", "place_hosted_admin", "set_hosted_admin_appearance"].includes(cmd))
        return invoke(cmd, args);
      host.adminCalls.push({ cmd, args });
      if (cmd !== "open_hosted_admin") return;
      if (args?.address === "https://offline.example") throw "device_server_unavailable";
      if (args?.address === "https://other.example") throw "hosted_config_unrecognized";
      if (args?.address !== origin) throw "invalid_hosted_address";
      return { id: args.id, origin };
    };
  }, origin);

  const pane = page.locator(".hosted-connection-form");
  const address = pane.getByRole("textbox", { name: "Адрес сервера", exact: true });
  const signIn = pane.getByRole("button", { name: "Войти", exact: true });
  const sidebar = page.locator(".relay-sidebar");
  const mainNav = page.locator(".sidebar-main-nav");
  await expect(sidebar.getByRole("button", { name: "Настройки", exact: true })).toHaveCount(0);
  const calls = () => page.evaluate(() => (window as unknown as { adminCalls: Array<{ cmd: string; args: Record<string, unknown> }> }).adminCalls);
  const opens = async () => (await calls()).filter(call => call.cmd === "open_hosted_admin").map(call => call.args);
  const state = (id: unknown, value: object) => emitTauriEvent(page, "relay-hosted-admin-state", [id, value]);
  expect(await calls()).toEqual([]);
  await expect(signIn).toBeDisabled();
  await expect(pane.getByRole("textbox")).toHaveCount(1);
  await expect(pane.getByRole("button", { name: "Подготовить код" })).toHaveCount(0);
  for (const [value, message] of [
    ["relay.example/path", /Проверьте адрес сервера/],
    ["https://offline.example", /Сервер недоступен/],
    ["https://other.example", /нет Relay Hosted/],
  ] as const) {
    await address.fill(value);
    await signIn.click();
    await expect(pane.getByRole("alert")).toHaveText(message);
    if (value === "relay.example/path") {
      await pane.getByRole("alert").hover();
      await expect(page.getByRole("tooltip")).toContainText("https://relay.example");
    }
  }
  await address.fill(origin);
  await address.press("Enter");
  await expect.poll(async () => (await opens()).length).toBe(4);
  const first = (await opens()).at(-1)!;
  expect(first).toMatchObject({
    address: origin, appearance: { theme: "dark", locale: "ru", sidebarCollapsed: false }, promptPasskey: true,
  });
  await state(first.id, { kind: "prompting" });
  await expect(signIn).toBeDisabled();
  await expect(address).toHaveValue(origin);
  await expect(mainNav).toHaveCount(0);
  await expect(page.locator(".hosted-admin-pane")).toHaveCount(0);
  await state(first.id, { kind: "cancelled" });
  await expect(signIn).toBeEnabled();
  await expect(signIn).toBeFocused();
  await expect(pane.getByRole("alert")).toHaveCount(0);
  await page.screenshot({ path: info.outputPath("server-address.png") });
  await signIn.click();
  await expect.poll(async () => (await opens()).length).toBe(5);
  const second = (await opens()).at(-1)!;
  const sections = hostedOwnerSections.filter(id => id !== "payment-methods");
  await state(first.id, { kind: "workspace", section: "overview", sections });
  await state(second.id, { kind: "code" });
  await expect(page.locator(".hosted-admin-code")).toBeVisible();
  const lastBounds = async () => (await calls()).filter(call => call.cmd === "place_hosted_admin").at(-1)?.args.bounds;
  const appearance = async () => (await calls()).filter(call => call.cmd === "set_hosted_admin_appearance").at(-1)?.args;
  await expect.poll(lastBounds).toBeTruthy();
  await expect(mainNav).toHaveCount(0);
  await state(second.id, { kind: "workspace", section: "overview", sections });
  await expect(mainNav.getByRole("button")).toHaveText(["Обзор", "Подключения", "Пул", "Использование", "Уведомления", "Рефералы"]);
  await expect(mainNav.getByRole("button", { name: "Обзор" })).toHaveAttribute("aria-current", "page");
  await expect(sidebar).toHaveCount(1);
  await expect(sidebar.locator(".sidebar-nav-utilities").getByRole("button")).toHaveText(["Профиль"]);
  await expect(sidebar.getByRole("button", { name: "Помощь", exact: true })).toBeVisible();
  await expect(page.getByText("Документы", { exact: true })).toHaveCount(0);
  await expect(page.locator(".relay-shell")).not.toHaveAttribute("inert");
  const trigger = page.locator(".mode-picker-trigger");
  const menu = page.locator(".mode-picker").getByRole("menu");
  for (const [width, x] of [[1160, 204], [840, 56]] as const) {
    await page.setViewportSize({ width, height: 760 });
    await expect.poll(lastBounds).toMatchObject({ x });
    if (x === 56) await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { sidebarCollapsed: true } });
    const beforeMenu = (await calls()).length;
    await trigger.click();
    await expect(menu.getByRole("menuitemradio", { name: "На сервере" })).toHaveAttribute("aria-checked", "true");
    const box = (await menu.boundingBox())!;
    await menu.screenshot({ path: info.outputPath(`hosted-active-menu-${width}.png`) });
    await page.keyboard.press("Escape");
    await expect(trigger).toBeFocused();
    await expect(menu).toHaveCount(0);
    expect((await calls()).slice(beforeMenu).filter(call =>
      call.cmd === "close_hosted_admin" || call.cmd === "place_hosted_admin")).toEqual([]);
    expect(box.x + box.width).toBeLessThan(x);
    await expect(mainNav.getByRole("button", { name: "Обзор" })).toHaveAttribute("aria-current", "page");
  }
  await page.setViewportSize({ width: 1160, height: 760 });
  await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { sidebarCollapsed: false } });
  const beforeSidebar = (await calls()).length;
  // Start inside the sidebar: points to the right belong to the native WebView.
  const side = (await sidebar.boundingBox())!;
  const edge = side.x + side.width - 4, middle = side.y + side.height / 2;
  await page.mouse.move(edge, middle);
  await page.mouse.down();
  await page.mouse.move(edge - 64, middle);
  await expect.poll(lastBounds).toMatchObject({ x: 140 });
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await expect.poll(lastBounds).toMatchObject({ x: 204 });
  expect((await calls()).slice(beforeSidebar).filter(call => call.cmd === "set_hosted_admin_appearance")).toEqual([]);
  for (const [action, collapsed, x] of [
    ["Свернуть боковую панель", true, 56], ["Развернуть боковую панель", false, 204],
  ] as const) {
    await sidebar.getByRole("button", { name: action, exact: true }).click();
    await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { sidebarCollapsed: collapsed } });
    await expect.poll(lastBounds).toMatchObject({ x });
    const active = mainNav.getByRole("button", { name: "Обзор" });
    await expect(active).toHaveAttribute("aria-current", "page");
    if (collapsed) await expect(active.locator("span")).toBeHidden();
    else await expect(active.locator("span")).toBeVisible();
  }
  expect((await calls()).slice(beforeSidebar).filter(({ cmd, args }) =>
    cmd === "open_hosted_admin" || cmd === "close_hosted_admin" || cmd === "navigate_hosted_admin"
      || (cmd === "place_hosted_admin" && args.bounds === null))).toEqual([]);

  // A Desktop appearance change must not navigate, reconnect or expose local settings.
  const beforeAppearance = (await calls()).length;
  const openAppearance = sidebar.getByRole("button", { name: "Внешний вид", exact: true });
  await openAppearance.click();
  const dialog = page.getByRole("dialog");
  await expect.poll(lastBounds).toBeNull();
  await dialog.getByRole("button", { name: /^Язык:/ }).click();
  await page.getByRole("option", { name: "简体中文", exact: true }).click();
  await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { locale: "zh-CN" } });
  await expect(dialog).toHaveAccessibleName("外观");
  await page.screenshot({ path: info.outputPath("hosted-appearance-zh-CN.png") });
  await dialog.getByRole("button", { name: /^语言:/ }).click();
  await page.getByRole("option", { name: "跟随系统（Русский）" }).click();
  await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { locale: "ru" } });
  await page.keyboard.press("Escape");
  await expect(openAppearance).toBeFocused();
  await expect.poll(lastBounds).toMatchObject({ x: 204 });
  await expect(mainNav.getByRole("button", { name: "Обзор" })).toHaveAttribute("aria-current", "page");
  expect((await calls()).slice(beforeAppearance).map(call => call.cmd)).not.toContain("close_hosted_admin");
  expect((await opens()).length).toBe(5);

  await state(second.id, { kind: "workspace", section: "overview", sections: hostedOwnerSections });
  await expect(mainNav.getByRole("button")).toHaveText([
    "Обзор", "Подключения", "Пул", "Использование", "Уведомления", "Оплата", "Рефералы",
  ]);
  await expect(mainNav.getByRole("button", { name: "Экономика" })).toHaveCount(0);
  await navigate(page, "Профиль");
  expect(await calls()).toContainEqual({ cmd: "navigate_hosted_admin", args: { id: second.id, section: "profile" } });
  await state(second.id, { kind: "workspace", section: "profile", sections });
  await expect(mainNav.getByRole("button", { name: "Экономика" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Профиль" })).toHaveAttribute("aria-current", "page");
  await openConnection(page, "ru");
  await expect(signIn).toBeEnabled();
  await expect(address).toHaveValue(origin);
  await expect(mainNav.getByRole("button", { name: "Обзор" })).toBeVisible();
  await expect.poll(lastBounds).toBeNull();
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { theme: "light", locale: "ru" } });
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(appearance).toMatchObject({ id: second.id, appearance: { theme: "dark", locale: "ru" } });
  await navigate(page, "Помощь");
  await expect(page.getByRole("heading", { name: "Помощь", exact: true })).toBeVisible();
  await openConnection(page, "ru");
  await signIn.click();
  await expect(sidebar.getByRole("button", { name: "Профиль", exact: true })).toHaveAttribute("aria-current", "page");
  await expect.poll(lastBounds).toBeTruthy();
  expect((await opens()).length).toBe(5);
  expect((await calls()).some(call => call.cmd === "close_hosted_admin" && call.args.id === second.id)).toBe(false);
  await state(second.id, { kind: "guest" });
  await expect(signIn).toBeEnabled();
  await expect(mainNav).toHaveCount(0);
  await expect(sidebar.getByRole("button", { name: "Профиль" })).toHaveCount(0);
  await page.locator(".mode-picker-trigger").click();
  await page.getByRole("menuitemradio", { name: "На устройстве", exact: true }).click();
  await expect(page.getByRole("button", { name: "Остановить API" })).toBeVisible();
  await navigate(page, "Настройки");
  const themes = page.getByRole("group", { name: "Тема" });
  await expect(themes.getByRole("button", { name: "Системная" })).toHaveAttribute("aria-pressed", "true");
  await themes.getByRole("button", { name: "Светлая" }).click();
  await page.getByRole("button", { name: "Язык: Как в системе (Русский)" }).click();
  await page.getByRole("option", { name: "English", exact: true }).click();
  await expect(page.getByRole("button", { name: "Language: English" })).toBeVisible();
  await expect(page.getByRole("group", { name: "Theme" }).getByRole("button", { name: "Light" })).toHaveAttribute("aria-pressed", "true");
  await page.locator(".mode-picker-trigger").click();
  await page.getByRole("menuitemradio", { name: "Relay Hosted" }).click();
  await expect.poll(async () => (await opens()).length).toBe(6);
  const restored = (await opens()).at(-1)!;
  expect(restored).toMatchObject({ address: origin, appearance: { theme: "light", locale: "en" }, promptPasskey: false });
  await expect(page.getByRole("status").filter({ hasText: "Loading" })).toBeVisible();
  await expect(pane).toHaveCount(0);
  await state(restored.id, { kind: "workspace", section: "overview", sections });
  await expect(mainNav.getByRole("button", { name: "Overview", exact: true })).toHaveAttribute("aria-current", "page");
  await expect(pane).toHaveCount(0);
  await expect.poll(lastBounds).toBeTruthy();

  // The native view can take longer to close; the local screen must already be behind it.
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
      finishClosingAdmin?: () => void;
      nativeHideModes: (string | undefined)[];
    };
    host.nativeHideModes = [];
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "close_hosted_admin" || (cmd === "place_hosted_admin" && args?.bounds === null)) {
        host.nativeHideModes.push(document.querySelector<HTMLElement>(".relay-shell")?.dataset.mode);
      }
      const result = invoke(cmd, args);
      if (cmd === "close_hosted_admin") await new Promise<void>(resolve => { host.finishClosingAdmin = resolve; });
      return result;
    };
  });
  await trigger.click();
  await menu.getByRole("menuitemradio", { name: "Computer" }).click();
  await expect(menu).toHaveCount(0);
  await expect(page.locator(".hosted-admin-content")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Stop API" })).toBeVisible();
  await expect.poll(() => page.evaluate(() => "finishClosingAdmin" in window)).toBe(true);
  const hideModes = await page.evaluate(() => (window as unknown as { nativeHideModes: string[] }).nativeHideModes);
  expect(hideModes.length).toBeGreaterThan(0);
  expect(new Set(hideModes)).toEqual(new Set(["local"]));

  // A quick return cannot race the closing WebView, but need not block either screen.
  await openConnection(page);
  await expect(page.getByRole("status").filter({ hasText: "Loading" })).toBeVisible();
  expect((await opens()).length).toBe(6);
  await page.evaluate(() => (window as unknown as { finishClosingAdmin: () => void }).finishClosingAdmin());
  await expect.poll(async () => (await opens()).length).toBe(7);
});

for (const locale of ["ru", "en"] as const) {
  test(`${locale} Hosted sign-in shows inline errors and retries in Relay`, async ({ page }, info) => {
    const ru = locale === "ru";
    const origin = "https://relay.example";
    const failures = [
      ["hosted_admin_window_unavailable", ru ? "Панель не открылась. Проверьте адрес сервера и попробуйте войти через браузер." : "Panel did not open. Check the server address and try signing in through a browser."],
      ["hosted_admin_tls_untrusted", ru ? "Сертификат не подтверждён. Проверьте адрес и сертификат сервера перед входом." : "Untrusted certificate. Check the server address and certificate before signing in."],
      ["hosted_admin_passkey_unsupported", ru ? "Ключ входа здесь недоступен. Используйте другой способ входа или браузер." : "Passkeys are unavailable here. Use another sign-in method or a browser."],
      ["hosted_admin_sign_in_failed", ru ? "Вход не подтверждён. Проверьте адрес сервера и завершите вход заново." : "Sign-in not confirmed. Check the server address and complete sign-in again."],
    ] as const;
    await installTauriMock(page, { mode: "hosted", locale, theme: ru ? "dark" : "light" });
    await page.goto("/");
    await page.evaluate(codes => {
      const host = window as unknown as {
        __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
        adminOpens: unknown[];
      };
      host.adminOpens = [];
      const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
      host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
        if (cmd !== "open_hosted_admin") return invoke(cmd, args);
        const failure = codes[host.adminOpens.length];
        host.adminOpens.push(args);
        throw failure;
      };
    }, failures.map(([code]) => code));

    const connection = page.locator(".hosted-connect-content");
    const pane = connection.locator(".hosted-connection-form");
    const address = pane.getByRole("textbox", { name: ru ? "Адрес сервера" : "Server address" });
    const signIn = pane.getByRole("button", { name: ru ? "Войти" : "Sign in", exact: true });
    const alert = pane.getByRole("alert");
    await address.fill(` ${origin} `);
    const before = await signIn.boundingBox();
    for (const [code, message] of failures) {
      await signIn.click();
      await expect(alert).toHaveText(message);
      await expect(address).toHaveAccessibleDescription(message);
      await expect(address).toHaveValue(` ${origin} `);
      await expect(signIn).toBeEnabled();
      await expect(pane.getByRole("button")).toHaveCount(1);
      expect(await signIn.boundingBox()).toEqual(before);
      await expect(pane.getByRole("link")).toHaveCount(0);
      if (code === "hosted_admin_window_unavailable") {
        const wide = page.viewportSize()!;
        await connection.screenshot({ path: info.outputPath("server-error.png") });
        await page.setViewportSize({ width: 390, height: 760 });
        await expect(alert).toBeVisible();
        expect(await pane.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
        await connection.screenshot({ path: info.outputPath("server-error-narrow.png") });
        await page.setViewportSize(wide);
      }
    }
    expect(await page.evaluate(() => localStorage.getItem("relay.hosted.adminAddress"))).toBeNull();
    await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
    const calls = await page.evaluate(() => (window as unknown as { adminOpens: unknown[] }).adminOpens);
    const request = { id: expect.any(String), address: origin, appearance: { theme: ru ? "dark" : "light", locale, sidebarCollapsed: false }, promptPasskey: true };
    expect(calls).toEqual(failures.map(() => request));
    await address.fill("https://other.example");
    await expect(alert).toHaveCount(0);
  });
}

test("Hosted silently reconnects to the saved server and cancels a pending retry on edit", async ({ page }) => {
  const origin = "https://relay.example";
  await page.clock.install();
  await installTauriMock(page, { mode: "local", locale: "en" });
  await page.addInitScript(origin => localStorage.setItem("relay.hosted.adminAddress", origin), origin);
  await page.goto("/");
  type Host = {
    __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
    attempts: Array<{ id: string; address: string; promptPasskey: boolean }>;
  };
  await page.evaluate(() => {
    const host = window as unknown as Host;
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.attempts = [];
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "close_hosted_admin" || cmd === "place_hosted_admin") return;
      if (cmd !== "open_hosted_admin") return invoke(cmd, args);
      host.attempts.push(args as Host["attempts"][number]);
      if (host.attempts.length === 1) throw "device_server_unavailable";
      return { id: args?.id, origin: args?.address };
    };
  });
  const attempts = () => page.evaluate(() => (window as unknown as Host).attempts);
  const address = page.getByRole("textbox", { name: "Server address" });
  const alert = page.locator(".hosted-pairing-form").getByRole("alert");
  const workspace = { kind: "workspace", section: "overview", sections: ["overview"] };
  const state = async (index: number, value: object) => {
    await emitTauriEvent(page, "relay-hosted-admin-state", [(await attempts())[index]!.id, value]);
  };
  await openConnection(page);
  await expect(alert).toContainText("Retrying");
  await expect(address).toHaveValue(origin);
  await address.focus();
  await page.clock.fastForward(2_100);
  await expect.poll(attempts).toHaveLength(2);
  await expect(address).toBeFocused();
  await expect(address).toBeEditable();
  await expect(alert).toBeVisible();
  await state(1, workspace);
  await expect(page.locator(".hosted-admin-pane")).toBeVisible();
  await state(1, { kind: "unavailable" });
  await expect(alert).toContainText("Retrying");
  // A new outage starts at the initial delay, even after a successful retry.
  await page.clock.fastForward(2_100);
  await expect.poll(attempts).toHaveLength(3);
  await state(2, { kind: "unavailable" });
  await page.evaluate(() => { window.dispatchEvent(new Event("online")); window.dispatchEvent(new Event("online")); });
  await expect.poll(attempts).toHaveLength(4);
  await address.fill("https://other.example");
  await state(3, workspace);
  await page.clock.fastForward(60_000);
  await expect(address).toHaveValue("https://other.example");
  await expect(alert).toHaveCount(0);
  expect(await attempts()).toEqual(Array.from({ length: 4 }, () => expect.objectContaining({ address: origin, promptPasskey: false })));
  await address.press("Enter");
  await expect.poll(attempts).toHaveLength(5);
  expect((await attempts()).at(-1)).toMatchObject({ address: "https://other.example", promptPasskey: true });
  await state(4, { kind: "cancelled" });
  await expect(address).toBeEditable();
  await page.evaluate(() => window.dispatchEvent(new Event("online")));
  await page.clock.fastForward(60_000);
  await expect(alert).toHaveCount(0);
  expect(await attempts()).toHaveLength(5);
});

test("Hosted full sign-in keeps the server origin visible without granting owner navigation", async ({ page }) => {
  await installTauriMock(page, { mode: "hosted", locale: "en" });
  await page.goto("/");
  await page.evaluate(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke(cmd: string, args?: Record<string, unknown>): Promise<unknown> };
      adminOpens: string[]; closedViews: string[];
    };
    host.adminOpens = [];
    host.closedViews = [];
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "open_hosted_admin") {
        host.adminOpens.push(String(args?.id));
        return { id: args?.id, origin: args?.address };
      }
      if (cmd === "close_hosted_admin") { host.closedViews.push(String(args?.id)); return; }
      if (cmd === "place_hosted_admin") return;
      return invoke(cmd, args);
    };
  });
  const origin = "https://relay.example";
  const nav = page.locator(".sidebar-main-nav");
  const pane = page.locator(".hosted-admin-pane");
  const signIn = page.getByRole("button", { name: "Sign in", exact: true });
  const opens = () => page.evaluate(() => (window as unknown as { adminOpens: string[] }).adminOpens);
  const state = (id: string, value: object) => emitTauriEvent(page, "relay-hosted-admin-state", [id, value]);
  await page.getByRole("textbox", { name: "Server address" }).fill(origin);
  await signIn.click();
  await expect.poll(opens).toHaveLength(1);
  const [id] = await opens();
  await state(id, { kind: "sign-in" });
  await expect(pane).toBeVisible();
  await expect(nav).toHaveCount(0);
  await expect(page.locator(".hosted-admin-external")).toContainText(origin);
  await emitTauriEvent(page, "relay-hosted-admin-origin", { id, origin: "https://identity.example" });
  await expect(page.locator(".hosted-admin-external")).toContainText("https://identity.example");
  await page.getByRole("button", { name: "Back", exact: true }).click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { closedViews: string[] }).closedViews)).toEqual([id]);
  await expect(pane).toHaveCount(0);
  await signIn.click();
  await expect.poll(opens).toHaveLength(2);
  const second = (await opens())[1];
  await state(second, { kind: "sign-in" });
  await expect(pane).toBeVisible();
  await state(second, { kind: "workspace", sections: ["overview", "profile"], section: "overview" });
  await expect(nav.getByRole("button", { name: "Overview" })).toBeVisible();
  await expect(page.locator(".hosted-admin-external")).toHaveCount(0);
  await state(second, { kind: "guest" });
  await expect(signIn).toBeEnabled();
  await expect(nav).toHaveCount(0);
});

test("Hosted sidebar reads the selected server view and clears data when access is revoked", async ({ page }, info) => {
  const { destination: target, invitation, approval_code } = pairedDevice("https://operator.example");
  await installTauriMock(page, { mode: "hosted", locale: "en", theme: "system", hostedDevice: { destination: target, invitation, approval_code } });
  await page.goto("/");
  const pane = page.locator(".hosted-page .hosted-device-pane");
  await page.evaluate(({target, invitation}) => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
      hostedReads: Array<{cmd: string; args: unknown}>;
      hostedRevoked: boolean;
      hostedTotalsOnly: boolean;
    };
    host.hostedReads = [];
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    const anchor = Date.now(), expires_at_s = Math.floor(anchor / 1000) + 3600;
    const request_id = "3578de23-4f5a-42df-820d-37697e991123";
    const meta = { installation_id: target.installation, device_id: target.device, expires_at_s };
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!cmd.startsWith("read_hosted_")) return invoke(cmd, args);
      if (args?.invitation !== invitation) throw "device_target_changed";
      host.hostedReads.push({ cmd, args });
      if (host.hostedRevoked) throw "device_not_authorized";
      if (cmd === "read_hosted_access") return { ...meta, result: ["overview.read", "usage.read"] };
      if (cmd === "read_hosted_connections") return { ...meta, scope: "connections.read", items: [], next_after: null };
      if (cmd === "read_hosted_overview") {
        const hours = Number(args?.hours);
        const requests = hours === 24 ? [0, 1, 3, 5, 2, 4, 2, 3, 0, 0, 0, 0, 0, 2, 1, 5, 4, 3, 0, 0, 0, 0, 0, 0]
          : Array.from({ length: hours / 24 }, (_, n) => hours === 168 && n === 6 ? 1 : 0);
        const buckets = requests.map((n, i) => {
          const measured = hours === 24 && n > 0 && i !== 13;
          return { requests: String(n), input_tokens: measured ? String(200 * n + i * 13) : null,
            output_tokens: measured ? String(24 * n + i * 5) : null,
            generation: measured ? { samples: "1", tokens_per_second: 36 + i * 1.2 } : null };
        });
        const total_tokens = hours === 168 ? null : String(buckets.reduce((s, b) => s + Number(b.input_tokens) + Number(b.output_tokens), 0));
        return { ...meta, result: {
          hours, as_of_ms: anchor, requests: String(requests.reduce((a, b) => a + b)), errors: hours === 24 ? "1" : "0", total_tokens,
          token_samples: hours === 24 ? "33" : "0", partial_tokens: hours === 24 ? "1" : "0", active_requests: "3", active_attempts: "2",
          ...(host.hostedTotalsOnly ? {} : { buckets, metrics: {
            pool: { members: "4", ready: "2", busy: "1" },
            generation: hours === 24 ? { samples: "11", tokens_per_second: 42.5 } : null,
          } }),
        } };
      }
      const f = args?.filter as { model: string | null; execution: string | null; hours: number; before: string | null; as_of_ms: number | null };
      const items = f.model ? [{ request_id, started_at_ms: anchor - 60_000, model: f.model, execution: "failed",
        diagnostic_code: "upstream_status", tokens: null, partial_tokens: false }] : [];
      return { ...meta, result: { ...f, as_of_ms: anchor, next_before: null, items } };
    };
  }, {target, invitation});
  await page.getByRole("button", { name: "Check access" }).click();
  await expect(page.locator(".sidebar-main-nav button[aria-current=page]")).toHaveText("Overview");
  const band = pane.locator(".overview-metrics");
  const analytics = pane.locator(".overview-analytics");
  const trend = analytics.locator(".overview-chart.tokens");
  const requests = analytics.locator(".overview-chart.requests");
  const speed = analytics.locator(".overview-chart.speed");
  await expect(band.locator("strong")).toHaveText(["2 / 4", "3", "1"]);
  await expect(requests.locator(".overview-chart-summary")).toHaveText("35");
  await expect(band.locator('[data-relay-tooltip="Busy: 1"]')).toBeVisible();
  await expect(band.locator('[data-relay-tooltip="Attempts in flight: 2"]')).toBeVisible();
  await expect(trend.locator(".overview-chart-summary")).toHaveAttribute("data-relay-tooltip", "Measured for 33 of 35 requests · 1 partial");
  await expect(trend.locator(".overview-chart-dot.is-input")).toHaveCount(11);
  await expect(trend.locator(".overview-chart-dot.is-output")).toHaveCount(11);
  await expect(trend.locator(".overview-chart-dot.is-cache-rate")).toHaveCount(0);
  const input = trend.getByRole("button", { name: "Input", exact: true });
  await input.click();
  await expect(input).toHaveAttribute("aria-pressed", "false");
  await expect(trend.locator(".overview-chart-dot.is-input")).toHaveCount(0);
  await trend.locator(".overview-chart-canvas").press("End");
  await expect(trend.getByRole("tooltip").locator("dt")).toHaveText(["Output"]);
  await input.press("Space");
  await expect(trend.locator(".overview-chart-dot.is-input")).toHaveCount(11);
  await expect(requests.locator(".overview-chart-bar")).toHaveCount(12);
  await expect(speed.locator(".overview-chart-dot")).toHaveCount(11);
  await expect(speed.locator(".overview-chart-summary")).toHaveText("42.5 tok/s");
  await expect(speed.locator(".overview-chart-summary")).toHaveAttribute("data-relay-tooltip", "Measured streams: 11");
  await expect(analytics.locator(".overview-chart")).toHaveCount(3);
  await expect(page.locator(".relay-page-header")).toContainText(target.origin);
  await expect(page.locator(".relay-page-header").getByRole("button")).toHaveCount(1);
  for (const [width, theme] of [[1600, "dark"], [320, "light"]] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.setViewportSize({ width, height: 900 });
    await expect.poll(() => pane.evaluate(n => Math.max(0, n.scrollWidth - n.clientWidth)),
      { message: `Hosted overview overflow at ${width}px` }).toBe(0);
    expect(await band.locator(":scope > div").evaluateAll(cells => cells.every(cell =>
      cell.scrollWidth <= cell.clientWidth && cell.querySelector("strong")!.scrollWidth <= cell.querySelector("strong")!.clientWidth))).toBe(true);
    const [a, b] = await Promise.all([requests.boundingBox(), speed.boundingBox()]);
    expect(a!.y === b!.y).toBe(width === 1600);
    for (const axis of await analytics.locator(".overview-chart-x-axis").all()) {
      const labels = axis.locator("span:visible");
      await expect(labels).toHaveCount(width === 1600 ? 5 : 3);
      expect(await labels.evaluateAll(ticks => {
        const bounds = ticks.map(tick => tick.getBoundingClientRect());
        return bounds.every((tick, index) => index === 0 || tick.left - bounds[index - 1]!.right >= 4);
      })).toBe(true);
    }
    await expect(requests.locator(".overview-chart-points > li")).toHaveCount(24);
    await page.screenshot({ path: info.outputPath(`hosted-overview-${theme}-${width}.png`) });
  }
  const period = analytics.getByRole("tablist");
  await expect(period.getByRole("tab", { selected: true })).toHaveCSS("border-radius", "8px");
  await period.getByRole("tab", { name: "24 hours" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(period.getByRole("tab", { name: "7 days" })).toBeFocused();
  await expect(requests.locator(".overview-chart-points > li")).toHaveCount(7);
  await expect(requests.locator(".overview-chart-x-axis span:visible")).toHaveCount(3);
  await expect(requests.locator(".overview-chart-bar")).toHaveCount(1);
  await expect(trend.locator(".overview-chart-summary")).toHaveText("—");
  await expect(trend.locator(".overview-chart-dot")).toHaveCount(0);
  await expect(speed.locator(".overview-chart-summary")).toHaveText("—");
  await expect(speed.locator(".overview-chart-dot")).toHaveCount(0);
  await period.getByRole("tab", { name: "30 days" }).click();
  await expect(requests.locator(".overview-chart-points > li")).toHaveCount(30);
  await expect(requests.locator(".overview-chart-x-axis span:visible")).toHaveCount(3);
  await expect(requests.locator(".overview-chart-summary")).toHaveText("0");
  await expect(trend.locator(".overview-chart-summary")).toHaveText("0");
  await expect(requests.locator(".overview-chart-bar")).toHaveCount(0);
  await page.evaluate(() => { (window as unknown as { hostedTotalsOnly: boolean }).hostedTotalsOnly = true; });
  const refresh = page.locator(".relay-page-header").getByRole("button", { name: "Refresh", exact: true });
  await refresh.click();
  await expect(analytics.getByText("This server provides totals only.")).toBeVisible();
  await expect(analytics.locator(".overview-chart-canvas")).toHaveCount(0);
  await expect(requests.locator(".overview-chart-summary")).toHaveText("0");
  await navigate(page, "Help");
  await expect(page.getByRole("heading", { name: "Help", exact: true })).toBeVisible();
  await navigate(page, "Connections");
  await expect(pane.getByText("No saved connections")).toBeVisible();
  await navigate(page, "Usage");
  await expect(pane.getByText("No requests match these filters.")).toBeVisible();
  const modelFilter = pane.getByRole("textbox", { name: "Model", exact: true });
  const search = pane.getByRole("button", { name: "Search", exact: true });
  await modelFilter.fill("/fixture-text");
  await expect(modelFilter).toHaveAttribute("aria-invalid", "true");
  await expect(search).toBeDisabled();
  await modelFilter.fill(" fixture-text ");
  await expect(modelFilter).toHaveAttribute("aria-invalid", "false");
  await search.click();
  await pane.getByText("fixture-text", { exact: true }).click();
  await expect(pane.getByText("upstream_status", { exact: true })).toBeVisible();
  for (const width of [1024, 320]) {
    await page.setViewportSize({ width, height: 760 });
    await pane.screenshot({ path: info.outputPath(`hosted-usage-${width}.png`) });
    const layout = await pane.evaluate(n => {
      const right = n.getBoundingClientRect().right;
      return {
        overflow: n.scrollWidth - n.clientWidth,
        clipped: [...n.querySelectorAll("*")].filter(e => e.getBoundingClientRect().right > right + 1)
          .map(e => `${e.tagName}.${e.getAttribute("class") ?? ""}`),
      };
    });
    expect(layout, `Hosted usage at ${width}px`).toEqual({ overflow: 0, clipped: [] });
  }
  const reads = await page.evaluate(() => (window as unknown as { hostedReads: Array<{cmd:string;args:unknown}> }).hostedReads);
  expect(reads.map(r => r.cmd)).toEqual(["read_hosted_access", ...Array(4).fill("read_hosted_overview"), "read_hosted_connections", "read_hosted_usage", "read_hosted_usage"]);
  expect(reads.filter(r => r.cmd === "read_hosted_overview").map(r => r.args)).toEqual(
    [24, 168, 720, 720].map(hours => ({ invitation, hours })),
  );
  expect(reads.at(-1)?.args).toEqual({ invitation, filter: { hours: 24, model: "fixture-text", execution: null, before: null, as_of_ms: null } });
  await page.evaluate(() => { (window as unknown as { hostedRevoked: boolean }).hostedRevoked = true; });
  await refresh.click();
  const connect = page.locator(".hosted-connect");
  await expect(connect.getByRole("alert")).toContainText("no access");
  await expect(connect.getByRole("textbox", { name: "Server address", exact: true })).toBeVisible();
  await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
  await expect(pane.getByText("fixture-text", { exact: true })).toHaveCount(0);
  await expect(pane.getByRole("tablist")).toHaveCount(0);
  await expect(analytics).toHaveCount(0);
  const afterRevocation = await page.evaluate(() => (window as unknown as { hostedReads: Array<{cmd:string}> }).hostedReads.map(r => r.cmd));
  expect(afterRevocation).toEqual([...reads.map(r => r.cmd), "read_hosted_usage"]);
});

test("Desktop prepares pool changes without claiming membership until the server refreshes", async ({ page }, info) => {
  const hostedDevice = pairedDevice("http://localhost:1443");
  const { invitation, destination: { installation, device } } = hostedDevice;
  await installTauriMock(page, { mode: "hosted", locale: "en", hostedDevice });
  await page.goto("/");
  const source = crypto.randomUUID(), operation_id = crypto.randomUUID();
  const revision = "ac".repeat(32);
  await page.evaluate(({ installation, device, source, operation_id, invitation, revision }) => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
      poolMode: "reader" | "writer" | "included" | "stale";
      changed: unknown[];
    };
    const invoke = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.poolMode = "reader";
    host.changed = [];
    const expires_at_s = Math.floor(Date.now() / 1000) + 86400;
    const meta = { installation_id: installation, device_id: device, expires_at_s };
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (!["read_hosted_access", "read_hosted_connections", "prepare_hosted_pool_change"].includes(cmd)) return invoke(cmd, args);
      if (args?.invitation !== invitation) throw "device_target_changed";
      if (cmd === "read_hosted_access") return { ...meta, result: [] };
      if (cmd === "prepare_hosted_pool_change") {
        host.changed.push(args.change);
        if (host.poolMode === "stale") throw "desktop_pool_changed";
        return { operation_id, source_id: source, action: "include", expires_at_s: Math.floor(Date.now() / 1000) + 300 };
      }
      const in_pool = host.poolMode === "included", pool_access = host.poolMode !== "reader";
      return { ...meta, scope: "connections.read", next_after: null, pool_access, items: [{
        id: source, label: "Checked source", credential_state: "stored", proxy_bound: true, verified_models: ["fixture-text"],
        pool: { state: "enabled", in_pool, draining: false, action: pool_access ? (in_pool ? "exclude" : "include") : null,
          revision: pool_access ? revision : null },
      }] };
    };
  }, { installation, device, source, operation_id, invitation, revision });
  const pane = page.locator(".hosted-page .hosted-device-pane");
  await page.getByRole("button", { name: "Check access" }).click();
  await expect(page.locator(".sidebar-main-nav button[aria-current=page]")).toHaveText("Connections");
  await expect(pane.getByText("Outside pool", { exact: true })).toBeVisible();
  await expect(pane.getByRole("button", { name: "Add to pool" })).toHaveCount(0);
  await navigate(page, "Pool");
  await expect(pane.getByText("No members or eligible connections on this page.", { exact: true })).toBeVisible();
  await expect(pane.getByText("Checked source", { exact: true })).toHaveCount(0);
  const refresh = page.locator(".relay-page-header").getByRole("button", { name: "Refresh", exact: true });
  await page.evaluate(() => Object.assign(window, { poolMode: "writer" }));
  await refresh.click();
  await pane.getByRole("button", { name: "Add to pool" }).click();
  const review = pane.getByRole("textbox", { name: /Confirm in Admin/ });
  await expect(review).toHaveValue(operation_id);
  await expect(review).toBeFocused();
  await expect(pane.getByText("Outside pool", { exact: true })).toBeVisible();
  await page.setViewportSize({ width: 320, height: 760 });
  expect(await pane.evaluate(n => n.scrollWidth <= n.clientWidth)).toBe(true);
  await pane.screenshot({ path: info.outputPath("desktop-pool-review-320.png") });
  await page.evaluate(() => Object.assign(window, { poolMode: "included" }));
  await refresh.click();
  await expect(review).toHaveCount(0);
  await expect(pane.getByText("In pool", { exact: true })).toBeVisible();
  await navigate(page, "Connections");
  await expect(pane.getByText("Checked source", { exact: true })).toBeVisible();
  await expect(pane.getByRole("button", { name: "Remove from pool" })).toHaveCount(0);
  await navigate(page, "Pool");
  await expect(pane.getByText("In pool", { exact: true })).toBeVisible();
  await page.evaluate(() => Object.assign(window, { poolMode: "stale" }));
  await pane.getByRole("button", { name: "Remove from pool" }).click();
  await expect(pane.getByRole("alert")).toHaveText("The connection changed. Refresh before trying again.");
  const changes = await page.evaluate(() => (window as unknown as { changed: unknown[] }).changed);
  expect(changes).toEqual(["include", "exclude"].map(action => ({ source_id: source, action, expected_revision: revision })));
});

test("API source copy previews a batch and recovers or clears each source separately", async ({ page }, info) => {
  const origin = "https://operator.example";
  const installation = "00000000-0000-4000-8000-000000000001";
  const device = "00000000-0000-4000-8000-000000000002";
  const operation = "00000000-0000-4000-8000-000000000003";
  const source = "00000000-0000-4000-8000-000000000004";
  const other = "00000000-0000-4000-8000-000000000005";
  const otherOperation = "00000000-0000-4000-8000-000000000006";
  const invalid = "00000000-0000-4000-8000-000000000007";
  const hostedDevice = pairedDevice(origin, installation, device, "test-device-review");
  const { invitation } = hostedDevice;
  await installTauriMock(page, { mode: "hosted", locale: "en", populated: true, hostedDevice });
  await page.goto("/");
  await page.evaluate(({ origin, installation, device, operation, invitation, source, other, otherOperation, invalid }) => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
      copyCalls: string[];
      copyAccessRevoked: boolean;
    };
    const native = host.__TAURI_INTERNALS__.invoke.bind(host.__TAURI_INTERNALS__);
    host.copyCalls = [];
    const plan = {
      origin, installation_id: installation, device_id: device, operation_id: operation,
      source_id: source, label: "Synthetic local source", endpoint: "https://api.example/v1",
      proxy: { endpoint: "http://proxy.example:8080", authenticated: true, binding_id: "00000000-0000-4000-8000-000000000008" },
    };
    const codes = [`copy1.${"ab".repeat(500)}`, `copy1.${"cd".repeat(500)}`];
    const peer = { ...plan, operation_id: otherOperation, source_id: other, label: "Second source" };
    let pending = false, committed = false, removed = false;
    const review = () => ({ code: (removed ? codes.slice(1) : codes).join("\n"), plans: removed ? [peer] : [plan, peer] });
    const meta = { installation_id: installation, device_id: device, expires_at_s: Math.floor(Date.now() / 1000) + 3600 };
    host.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
      if (cmd === "read_hosted_access") {
        if (host.copyAccessRevoked) throw "device_not_authorized";
        return { ...meta, result: [] };
      }
      if (cmd === "read_hosted_connections") return { ...meta, scope: "connections.read", items: [], next_after: null };
      if (cmd === "forget_hosted_device") {
        if (pending) throw "copy_review_pending";
        return;
      }
      if (!cmd.includes("hosted_copy")) return native(cmd, args);
      host.copyCalls.push(cmd);
      if (args?.invitation !== invitation) throw "device_target_changed";
      if (cmd === "get_hosted_copy") return pending ? review() : null;
      if (cmd === "save_hosted_copy_review" && JSON.stringify(args.operations) === JSON.stringify([operation, otherOperation])) return;
      if (cmd === "list_hosted_copy_sources") return [plan, peer, { source_id: invalid, label: "Unavailable source" }]
        .map(({ source_id, label }) => ({ id: source_id, label }));
      if (cmd === "prepare_hosted_copy" && JSON.stringify(args?.sourceIds) === JSON.stringify([source, other, invalid])) {
        pending = true;
        return { review: review(), unavailable: [invalid] };
      }
      if (cmd === "hosted_copy_status" && args?.operationId === otherOperation) return "awaiting_approval";
      if (cmd === "clear_hosted_copy" && args?.operationId === otherOperation) { pending = false; return null; }
      if (args?.operationId !== operation) throw "device_target_changed";
      if (cmd === "hosted_copy_status") return committed ? "committed" : "approved";
      if (cmd === "confirm_hosted_copy") {
        committed = true;
        throw "copy_result_unconfirmed";
      }
      if (cmd === "clear_hosted_copy") {
        removed = true;
        return review();
      }
      throw "unexpected_copy_action";
    };
  }, { origin, installation, device, operation, invitation, source, other, otherOperation, invalid });
  await expect(page.getByRole("textbox", { name: "Approval code for the admin panel" })).toHaveValue("test-device-review");
  await page.getByRole("button", { name: "Check access" }).click();
  await expect(page.locator(".sidebar-main-nav button[aria-current=page]")).toHaveText("Connections");
  const calls = () => page.evaluate(() => (window as unknown as { copyCalls: string[] }).copyCalls);
  expect(await calls()).toEqual([]);
  const panel = page.locator(".hosted-copy");
  await panel.locator("summary").click();
  await panel.getByRole("checkbox", { name: "Synthetic local source" }).check();
  await panel.getByRole("checkbox", { name: "Second source" }).check();
  await panel.getByRole("checkbox", { name: "Unavailable source" }).check();
  await panel.getByRole("button", { name: "Review copy" }).click();
  await expect(panel.getByText("Shared proxy", { exact: true })).toHaveCount(2);
  await expect(panel.getByText("Local sources stay unchanged.", { exact: false })).toBeVisible();
  await expect(panel.getByText("Cannot copy this source.", { exact: false })).toBeVisible();
  await expect(panel.getByRole("textbox", { name: /Paste in Admin/ })).toHaveValue(/^copy1\.[a-f]+\ncopy1\.[a-f]+$/);
  await expect(panel.getByRole("button", { name: "Copy to server" })).toHaveCount(0);
  expect(await calls()).toEqual(["get_hosted_copy", "list_hosted_copy_sources", "prepare_hosted_copy"]);
  await panel.getByRole("button", { name: "Save review file" }).click();
  expect((await calls()).at(-1)).toBe("save_hosted_copy_review");
  for (const width of [320, 1024]) {
    await page.setViewportSize({ width, height: 760 });
    expect(await panel.evaluate(n => n.scrollWidth <= n.clientWidth)).toBe(true);
    await panel.screenshot({ path: info.outputPath(`copy-${width}.png`) });
  }
  const copied = panel.getByRole("listitem").filter({ hasText: "Synthetic local source" });
  const untouched = panel.getByRole("listitem").filter({ hasText: "Second source" });
  const check = copied.getByRole("button", { name: "Check server result" });
  await check.click();
  await expect(copied.getByRole("status")).toContainText("Approved");
  await expect(untouched.getByRole("status")).toHaveText("Awaiting approval");
  await copied.getByRole("button", { name: "Copy to server" }).click();
  await expect(copied.getByRole("alert")).toContainText("Result not confirmed");
  await check.click();
  await expect(copied.getByRole("status")).toContainText("Saved on the server outside the pool");
  await copied.getByRole("button", { name: "Clear local review" }).click();
  await copied.getByRole("button", { name: "Confirm clearing the review" }).click();
  await expect(copied).toHaveCount(0);
  await panel.locator("summary").click();
  await panel.locator("summary").click();
  await expect(untouched.getByRole("status")).toHaveText("Awaiting approval");
  await expect(panel.getByRole("textbox", { name: /Paste in Admin/ })).toHaveValue(/^copy1\.(?:cd)+$/);
  expect((await calls()).filter(x => x === "confirm_hosted_copy")).toHaveLength(1);

  await openConnection(page);
  await page.evaluate(() => Object.assign(window, { copyAccessRevoked: true }));
  const pairing = page.locator(".hosted-paired-access");
  await pairing.getByRole("button", { name: "Check access" }).click();
  await expect(pairing.getByRole("alert")).toContainText("no access");
  await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
  await pairing.getByRole("button", { name: "Forget on this computer" }).click();
  await pairing.getByRole("button", { name: "Confirm local removal" }).click();
  await expect(pairing.getByRole("alert")).toContainText("clear the pending copy");
  await panel.locator("summary").click();
  await expect(untouched).toBeVisible();
  await untouched.getByRole("button", { name: "Clear local review" }).click();
  await untouched.getByRole("button", { name: "Confirm clearing the review" }).click();
  await expect(panel).toHaveCount(0);
  expect((await calls()).filter(x => x === "list_hosted_copy_sources")).toHaveLength(1);
  await pairing.getByRole("button", { name: "Forget on this computer" }).click();
  await pairing.getByRole("button", { name: "Confirm local removal" }).click();
  await expect(pairing.getByRole("button", { name: "Forget on this computer" })).toHaveCount(0);
});
