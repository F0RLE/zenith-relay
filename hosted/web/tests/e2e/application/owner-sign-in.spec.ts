import { generateKeyPairSync } from "node:crypto";
import { hostedOwnerSections } from "@shared/hosted/hostedOwnerWorkspace";
import { join } from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { digest, encode, handoffKey, pair, publicPart } from "../../../scripts/local-owner-handoff.mjs";
import { hold } from "../support/hold";

const id = "01234567-89ab-4cde-8abc-0123456789ab";
const csrf = "a".repeat(64);
const envelope = (data: object) => ({ meta: { api_version: "1", request_id: id }, data });
const ownerLogin = "/admin/login";
const localCabinet = "/admin/profile?open=local-cabinet";
const ownerOverview = "**/api/hosted/v1/admin/overview";
const ownerCabinet = "**/api/hosted/v1/admin/profile/cabinet";
const ownerMethods = "**/api/hosted/v1/auth/admin/methods";
const identityFinish = "**/api/hosted/v1/auth/admin/identity/finish";
const passkeyOptions = "**/api/hosted/v1/auth/admin/sign-in/options";
const passkeyVerify = "**/api/hosted/v1/auth/admin/sign-in/verify";
const passkey = (page: Page) => page.getByRole("button", { name: "Войти с ключом доступа", exact: true });
const focus = (page: Page) => page.evaluate(() => window.dispatchEvent(new Event("focus")));
const desktopAppearance = (page: Page, integrated = false) => page.addInitScript(integrated => {
  const states: object[] = [];
  const host = window as Window & { chrome?: object };
  Object.assign(window, { __RELAY_HOSTED_DESKTOP__: { theme: "dark", locale: "ru", integrated }, relayStates: states });
  Object.assign(host.chrome ??= {}, { webview: { postMessage: (state: object) => states.push(state) } });
}, integrated);
const desktopStates = (page: Page) => page.evaluate(() => (window as unknown as { relayStates: object[] }).relayStates);
const requestDesktopPasskey = (page: Page) => page.evaluate(() => {
  document.documentElement.dataset.relayHostedPasskey = "true";
  window.dispatchEvent(new Event("relay-hosted-passkey"));
});

async function mountSignIn(page: Page, signedIn = false, totp = false) {
  let customer = false;
  await page.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], local_cabinet: true, registration_open: false, studio_enabled: false,
  }) }));
  await page.route(ownerMethods, route => route.fulfill({ json: envelope({ methods: [] }) }));
  await page.route(ownerOverview, async route => {
    if (!signedIn) return route.fulfill({ status: 401, json: { error: { code: "owner_sign_in_required" } } });
    return route.fulfill({ json: envelope({
      service_mode: "qualification", csrf_token: csrf, connection_methods: [],
      desktop_auth: { strict: false, installation: id, grants: [] },
      session_window: { idle_remaining_ms: 1_200_000, absolute_remaining_ms: 28_800_000 },
    }) });
  });
  await page.route(ownerCabinet, async route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    expect(signedIn).toBe(true);
    customer = !totp;
    return route.fulfill({ json: envelope({ outcome: totp ? "totp" : "signed_in" }) });
  });
  await page.route("**/api/hosted/v1/account", route => !customer ? route.fulfill({ status: 401, json: {} })
    : route.fulfill({ json: envelope({
    workspace_id: id, csrf_token: csrf, owner_session_active: true, wallet: { currency: "USD", precision: 6,
      available_micro_usd: "0", reserved_micro_usd: "0", inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
  }) }));
  return () => { signedIn = true; };
}

test.describe("Desktop owner sign-in with a virtual passkey", () => {
  // The relying party for this fixture must be a hostname, not an IP address.
  test.use({ baseURL: "http://localhost:1442" });

  for (const totp of [false, true]) {
    test(`the Desktop pane unlocks after a verified session${totp ? " and inline 2FA" : ""}`, async ({ page }) => {
      const signIn = await mountSignIn(page);
      await desktopAppearance(page, true);
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("WebAuthn.enable");
      const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", {
        options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true },
      });
      const credentialId = Buffer.alloc(32, 1);
      const challenge = Buffer.alloc(32, 2).toString("base64url");
      const { privateKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1", privateKeyEncoding: { format: "der", type: "pkcs8" } });
      await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
        credentialId: credentialId.toString("base64"), privateKey: privateKey.toString("base64"),
        rpId: "localhost", isResidentCredential: true, signCount: 0, userHandle: Buffer.from(id).toString("base64"),
      } });

      const check = hold(), options = hold();
      let attempts = 0;
      await page.route(ownerOverview, async route => { await check.wait; await route.fallback(); }, { times: 1 });
      await page.route(passkeyOptions, async route => {
        attempts++;
        await options.wait;
        await route.fulfill({ json: envelope({ publicKey: { challenge, rpId: "localhost", userVerification: "required" } }) });
      });
      await page.route(passkeyVerify, async route => {
        expect(route.request().headers()["x-relay-client"]).toBe("desktop");
        const proof = route.request().postDataJSON();
        expect(proof.id).toBe(credentialId.toString("base64url"));
        expect(JSON.parse(Buffer.from(proof.response.clientDataJSON, "base64url").toString())).toMatchObject({
          challenge, origin: "http://localhost:1442", type: "webauthn.get",
        });
        if (!totp) signIn();
        await route.fulfill({ json: envelope(totp ? { second_factor_required: true } : { signed_in: true }) });
      });
      await page.route("**/api/hosted/v1/auth/admin/second-factor/verify", async route => {
        expect(totp).toBe(true);
        expect(route.request().headers()["x-relay-client"]).toBe("desktop");
        expect(route.request().postDataJSON()).toEqual({ code: "123456" });
        signIn();
        await route.fulfill({ json: envelope({ signed_in: true }) });
      });
      await page.goto(ownerLogin);
      await page.bringToFront();
      try {
        expect(attempts).toBe(0);
        check.release();
        await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
        expect(attempts).toBe(0);
        const started = page.waitForRequest(passkeyOptions);
        await requestDesktopPasskey(page);
        await started;
        await expect(page.locator(".owner-login-panel")).toHaveCount(0);
        await expect(page.locator(".hosted-entry-header")).toHaveCount(0);
        await expect(passkey(page)).toHaveCount(0);
      } finally { check.release(); options.release(); }
      if (totp) {
        const code = page.locator('input[autocomplete="one-time-code"]');
        await expect(code).toBeFocused();
        await expect(code.locator("xpath=ancestor::*[contains(@class, 'owner-inline-code')]")).toBeVisible();
        await expect.poll(() => desktopStates(page)).toContainEqual({ kind: "code" });
        expect((await desktopStates(page)).some(state => "kind" in state && state.kind === "workspace")).toBe(false);
        await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
        await code.fill("123456");
        await code.press("Enter");
      }
      await expect(page).toHaveURL("/admin/overview");
      await expect(page.locator('[data-workspace="owner"][data-desktop-pane]')).toBeVisible();
      await expect(page.locator(".sidebar-main-nav")).toHaveCount(0);
      await expect.poll(() => desktopStates(page)).toContainEqual({
        kind: "workspace", section: "overview",
        sections: hostedOwnerSections,
      });
      await page.evaluate(() => window.dispatchEvent(new CustomEvent("relay-hosted-navigate", { detail: "/admin/pools", cancelable: true })));
      await expect(page).toHaveURL("/admin/pools");
      await expect.poll(() => desktopStates(page)).toContainEqual(expect.objectContaining({ kind: "workspace", section: "pools" }));
      expect(attempts).toBe(1);
    });
  }
});

test("a browser profile shows the stored Relay session alongside regular Edge", async ({ page }) => {
  await mountSignIn(page, true);
  await desktopAppearance(page); // Theme and locale alone do not identify the launcher.
  await page.route("**/api/hosted/v1/admin/profile", route => route.fulfill({ json: envelope({
    display_name: null, fallback_name: null, configured_methods: [], linked: [], linking_open: false, two_factor: false,
  }) }));
  const edge = { platform: "windows", browser: "edge", city: "Toronto", country: "CA" };
  await page.route("**/api/hosted/v1/admin/profile/sessions", route => {
    expect(route.request().headers()["x-relay-client"]).toBeUndefined();
    return route.fulfill({ json: envelope({ sessions: [
      { id, scope: "owner", current: true, active_ms: Date.now(), device: edge },
      { id: "11234567-89ab-4cde-8abc-0123456789ab", scope: "owner", current: false, active_ms: Date.now(),
        device: { ...edge, client: "desktop" } },
    ] }) });
  });
  await page.goto("/admin/profile");
  const sessions = page.getByRole("region", { name: "Активные сеансы" });
  const current = sessions.getByRole("listitem").filter({ hasText: "Текущий сеанс" });
  await expect(current.getByText("Edge · Windows", { exact: true })).toBeVisible();
  const relay = sessions.getByRole("listitem").filter({ hasText: "Relay · Windows" });
  await expect(relay.getByText(/Toronto, Канада/)).toBeVisible();
  await expect(relay.getByRole("button", { name: /Relay · Windows/ })).toBeVisible();
});

for (const response of ["lost", "unchanged", "server"] as const) {
  test(`owner session termination requires confirmation, read-only recovery: ${response}`, async ({ page }, info) => {
    await mountSignIn(page, true);
    await page.route("**/api/hosted/v1/admin/profile", route => route.fulfill({ json: envelope({
      display_name: null, fallback_name: null, configured_methods: [], linked: [], linking_open: false, two_factor: false,
    }) }));
    const sessionsPath = "**/api/hosted/v1/admin/profile/sessions";
    let writes = 0;
    await page.route(sessionsPath, route => route.fulfill({ json: envelope({ sessions: writes ? [] : [
      { id, scope: "owner", current: false, active_ms: Date.now(), device: null },
    ] }) }));
    await page.route(`${sessionsPath}/owner/${id}`, route => {
      expect(route.request().method()).toBe("DELETE");
      writes++;
      return response === "lost" ? route.abort() : response === "unchanged"
        ? route.fulfill({ json: envelope({ ended: false }) })
        : route.fulfill({ status: 503, json: { error: { code: "failed", message: "private reason" } } });
    });
    await page.goto("/admin/profile");
    const sessions = page.getByRole("region", { name: "Активные сеансы" });
    const end = sessions.getByRole("listitem").getByRole("button");
    await end.click();
    const failure = page.locator(".global-feedback.error");
    await expect(failure).toBeVisible();
    await expect(end).toBeDisabled();
    await expect(page.getByText("Сеанс завершён", { exact: true })).toHaveCount(0);
    await failure.getByRole("button").press("Enter");
    const details = page.getByRole("dialog");
    await expect(details.getByRole("alert")).toContainText("Завершение сеанса не подтверждено");
    if (response === "server") {
      await details.locator("summary").press("Enter");
      await expect(details.locator("dd")).toHaveText(["503"]);
      await expect(details).not.toContainText("private reason");
      await details.screenshot({ path: info.outputPath("session-check.png") });
    }
    await details.getByRole("button", { name: "Проверить состояние" }).press("Enter");
    await expect(failure).toHaveCount(0);
    await expect(sessions.getByRole("listitem")).toHaveCount(0);
    expect(writes).toBe(1);
  });
}

const localOwnerBuild = process.env.RELAY_LOCAL_OWNER_TEST_DIST;
const localOwnerTestOrigin = "https://localhost:14742";
const localDesktopApproval = process.env.RELAY_LOCAL_DESKTOP_APPROVAL_TEST === "1";
const localApprovalEndpoint = "**/assets/relay-local-owner/desktop/";

async function mountLocalOwnerBuild(page: Page, origin = localOwnerTestOrigin) {
  await page.route(url => url.origin === origin, route => {
    const path = new URL(route.request().url()).pathname;
    if (path === ownerLogin || path === "/admin/overview")
      return route.fulfill({ path: join(localOwnerBuild!, "index.html") });
    if (/^\/assets\/[A-Za-z0-9_.-]+\.(js|css|svg|woff2)$/.test(path))
      return route.fulfill({ path: join(localOwnerBuild!, path.slice(1)) });
    return route.fulfill({ status: 404 });
  });
}

test.describe("explicitly opted-in localhost Desktop approval", () => {
  test.skip(!localOwnerBuild, "Set RELAY_LOCAL_OWNER_TEST_DIST to the opted-in loopback web build.");

  for (const outcome of ["approved", "2fa", "unapproved"] as const) {
    test(`local test proof: ${outcome}`, async ({ page }) => {
      await mountLocalOwnerBuild(page);
      const signIn = await mountSignIn(page);
      await desktopAppearance(page, true);
      const challenge = Buffer.alloc(32, 3).toString("base64url");
      const proof = { id: "fixture-only", response: { signature: "synthetic" } };
      const published = hold(), approve = hold();
      let verified = 0;
      let approvalRequest: string | undefined;
      await page.context().addCookies([{ url: localOwnerTestOrigin, name: "fixture", value: "not-for-launcher" }]);
      await page.route(localApprovalEndpoint, async route => {
        const request = route.request();
        const headers = await request.allHeaders();
        expect(request.method()).toBe("POST");
        expect(new URL(request.url()).origin).toBe(localOwnerTestOrigin);
        expect(request.postData()).toBeNull();
        expect(headers.cookie).toBeUndefined();
        expect(headers.authorization).toBeUndefined();
        expect(approvalRequest).toBeUndefined();
        approvalRequest = headers["x-relay-local-request"];
        expect(approvalRequest).toMatch(/^[\w-]{43}\.[\w-]{87}$/);
        return route.fulfill({ status: 202 });
      });
      await page.route(passkeyOptions, route =>
        route.fulfill({ json: envelope({ publicKey: { challenge, rpId: "localhost", userVerification: "required" } }) }));
      await page.route(`**/assets/relay-local-owner/*.json`, async route => {
        published.release();
        await approve.wait;
        if (outcome === "unapproved") return route.fulfill({ status: 403 });
        const request = (await page.locator("#owner-request").textContent())!;
        expect(request.split(".")[0]).toBe(challenge);
        expect(new URL(route.request().url()).pathname).toBe(`/assets/relay-local-owner/${await digest(request)}.json`);
        const peer = await pair();
        const key = await handoffKey(peer.privateKey, request.split(".")[1]!, request, "encrypt");
        const iv = crypto.getRandomValues(new Uint8Array(12));
        const encrypted = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, new TextEncoder().encode(JSON.stringify(proof)));
        return route.fulfill({ json: { peer: await publicPart(peer.publicKey), iv: encode(iv), proof: encode(encrypted) } });
      });
      await page.route(passkeyVerify, route => {
        verified++;
        expect(route.request().postDataJSON()).toEqual(proof);
        if (outcome === "approved") signIn();
        return route.fulfill({ json: envelope(outcome === "2fa" ? { second_factor_required: true } : { signed_in: true }) });
      });
      await page.route("**/api/hosted/v1/auth/admin/second-factor/verify", route => {
        expect(route.request().postDataJSON()).toEqual({ code: "123456" });
        signIn();
        return route.fulfill({ json: envelope({ signed_in: true }) });
      });
      await page.goto(localOwnerTestOrigin + ownerLogin);
      await page.bringToFront();
      await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
      expect(approvalRequest).toBeUndefined();
      await requestDesktopPasskey(page);
      try {
        await published.wait;
        await expect(page.locator("#owner-request")).not.toBeEmpty();
        if (localDesktopApproval || approvalRequest) {
          expect(approvalRequest).toBe(await page.locator("#owner-request").textContent());
        }
        expect(verified).toBe(0);
        expect(await desktopStates(page)).toEqual([{ kind: "guest" }]);
      } finally { approve.release(); }
      if (outcome === "unapproved") {
        await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }, { kind: "rejected" }]);
        await expect(page.locator("#owner-request")).toHaveCount(0);
        expect(verified).toBe(0);
        return;
      }
      if (outcome === "2fa") {
        await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }, { kind: "code" }]);
        const code = page.locator('input[autocomplete="one-time-code"]');
        await code.fill("123456");
        await code.press("Enter");
      }
      await expect(page).toHaveURL(`${localOwnerTestOrigin}/admin/overview`);
      await expect.poll(() => desktopStates(page)).toContainEqual(expect.objectContaining({ kind: "workspace", section: "overview" }));
      expect(verified).toBe(1);
    });
  }

  test("a refused local Desktop approval never falls back to a credential prompt", async ({ page }) => {
    test.skip(!localDesktopApproval, "Requires the local Desktop approval launcher build.");
    await mountLocalOwnerBuild(page);
    await mountSignIn(page);
    await desktopAppearance(page, true);
    await page.addInitScript(() => {
      navigator.credentials.get = async () => { throw new DOMException("Unexpected prompt", "NotAllowedError"); };
    });
    const challenge = Buffer.alloc(32, 3).toString("base64url");
    await page.route(passkeyOptions, route =>
      route.fulfill({ json: envelope({ publicKey: { challenge, rpId: "localhost", userVerification: "required" } }) }));
    let approvals = 0;
    await page.route(localApprovalEndpoint, route => { approvals++; return route.fulfill({ status: 403 }); });
    const unexpected: string[] = [];
    page.on("request", request => {
      if (/\/relay-local-owner\/.*\.json$|\/sign-in\/verify$/.test(request.url())) unexpected.push(request.method());
    });
    await page.goto(localOwnerTestOrigin + ownerLogin);
    await page.bringToFront();
    await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
    await requestDesktopPasskey(page);
    await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }, { kind: "rejected" }]);
    expect(approvals).toBe(1);
    expect(unexpected).toEqual([]);
    await expect(page.locator("#owner-request")).toHaveCount(0);
  });

  test("the opted-in build still requests native WebAuthn at another origin", async ({ page }) => {
    const otherOrigin = "https://localhost:14743";
    await mountLocalOwnerBuild(page, otherOrigin);
    await mountSignIn(page);
    await desktopAppearance(page, true);
    await page.addInitScript(() => {
      navigator.credentials.get = async () => { throw new DOMException("Native credential prompt", "NotAllowedError"); };
    });
    await page.route(passkeyOptions, route => route.fulfill({ json: envelope({ publicKey: {
      challenge: "AQID", rpId: "localhost", userVerification: "required",
    } }) }));
    await page.goto(otherOrigin + ownerLogin);
    await page.bringToFront();
    await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
    await requestDesktopPasskey(page);
    await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }, { kind: "cancelled" }]);
    await expect(page.locator("#owner-request")).toHaveCount(0);
  });
});

test("Desktop cancellation reports back to Settings and doesn’t prompt again on focus or reload", async ({ page }) => {
  await mountSignIn(page);
  await desktopAppearance(page, true);
  await page.addInitScript(() => {
    navigator.credentials.get = async () => { throw new DOMException("Cancelled by the fixture", "NotAllowedError"); };
  });
  let attempts = 0;
  await page.route(passkeyOptions, async route => {
    attempts++;
    await route.fulfill({ json: envelope({ publicKey: { challenge: "AQID", userVerification: "required" } }) });
  });
  await page.goto(ownerLogin);
  await page.bringToFront();
  await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
  expect(attempts).toBe(0);

  await requestDesktopPasskey(page);
  await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }, { kind: "cancelled" }]);
  await focus(page);
  await expect(passkey(page)).toHaveCount(0);
  expect(attempts).toBe(1);

  await page.reload();
  await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
  expect(attempts).toBe(1);
});

test("a restored session takes priority over the Desktop passkey intent", async ({ page }) => {
  await mountSignIn(page, true);
  await desktopAppearance(page, true);
  let attempts = 0;
  await page.route(passkeyOptions, route => { attempts++; return route.abort(); });
  const session = hold();
  await page.route(ownerOverview, async route => { await session.wait; await route.fallback(); }, { times: 1 });
  try {
    await page.goto(ownerLogin);
    await requestDesktopPasskey(page);
  } finally { session.release(); }
  await expect(page).toHaveURL("/admin/overview");
  await expect(page.locator('[data-workspace="owner"]')).toBeVisible();
  expect(attempts).toBe(0);
});

test("owner login keeps the theme next to the language and remembers it without starting sign-in", async ({ page }, info) => {
  await mountSignIn(page);
  let attempts = 0;
  await page.route(passkeyOptions, route => { attempts++; return route.abort(); });
  await page.goto(ownerLogin);
  const header = page.locator(".hosted-entry-header");
  const theme = header.locator("[data-theme-toggle]");
  const language = header.locator(".language-trigger");
  const entry = page.locator(".owner-sign-in");
  await expect(passkey(page)).toBeEnabled();
  await expect(theme).toBeVisible();
  const trigger = (await language.boundingBox())!;
  const icon = (await theme.boundingBox())!;
  expect(icon.x).toBeGreaterThanOrEqual(trigger.x + trigger.width);
  expect(Math.abs(icon.y + icon.height / 2 - trigger.y - trigger.height / 2)).toBeLessThanOrEqual(1);
  expect(await header.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  const original = await entry.getAttribute("data-theme");
  const next = original === "light" ? "dark" : "light";
  await theme.click();
  await expect(entry).toHaveAttribute("data-theme", next);
  await expect(theme.locator("svg")).toHaveAttribute("data-current-theme", next);
  await page.reload();
  await expect(entry).toHaveAttribute("data-theme", next);
  await expect(passkey(page)).toBeEnabled();
  await page.screenshot({ path: info.outputPath("owner-entry.png") });
  await theme.press("Enter");
  await expect(entry).toHaveAttribute("data-theme", original!);
  expect(attempts).toBe(0);
});

test("neither a browser visit nor an explicit Desktop reauthentication auto-starts WebAuthn", async ({ page }) => {
  await mountSignIn(page);
  let attempts = 0;
  await page.route(passkeyOptions, route => { attempts++; return route.abort(); });
  await page.goto(ownerLogin);
  await expect(passkey(page)).toBeEnabled();
  await expect(page.locator(".hosted-entry-header")).toBeVisible();
  await requestDesktopPasskey(page);
  await desktopAppearance(page);
  await page.goto(`${ownerLogin}?reauth=passkey`);
  await expect(passkey(page)).toBeEnabled();
  await requestDesktopPasskey(page);
  await expect(passkey(page)).toBeEnabled();
  expect(attempts).toBe(0);
});

test("an owner session only opens the local cabinet from the explicit admin entry", async ({ page }) => {
  await mountSignIn(page, true);
  await page.goto("/app/overview");
  await expect(page).toHaveURL(/\/login$/);
  await expect(page.getByRole("heading", { name: "Вход", exact: true })).toBeVisible();

  const opened = page.waitForResponse(ownerCabinet);
  await page.goto(localCabinet);
  expect((await opened).status()).toBe(200);
  await expect(page).toHaveURL(/\/app\/overview$/);
  await expect(page.locator('[data-workspace="customer"]')).toBeVisible();
});

test("opening the local cabinet still requires the customer's enabled 2FA", async ({ page }) => {
  await mountSignIn(page, true, true);
  await page.goto(localCabinet);
  await expect(page).toHaveURL(/\/login#totp$/);
  await expect(page.locator('input[autocomplete="one-time-code"]')).toBeVisible();
  await expect(page.locator('[data-workspace="customer"]')).toHaveCount(0);
});

test("an existing local session opens its destination without painting the sign-in form", async ({ page }) => {
  await mountSignIn(page, true);
  const read = hold();
  await page.route(ownerOverview, async route => { await read.wait; await route.fallback(); }, { times: 1 });
  const requested = page.waitForRequest(ownerOverview);
  try {
    await page.goto(`${ownerLogin}?return=%2Fadmin%2Fconnections%3Ftab%3Dapi`);
    await requested;
    await expect(page.locator("#root")).toBeEmpty();
  } finally { read.release(); }
  await expect(page).toHaveURL("/admin/connections?tab=api");
  await expect(page.locator('[data-workspace="owner"]')).toBeVisible();
});

test("a local guest sees the real form, which stays visible during a session recheck", async ({ page }) => {
  const signInElsewhere = await mountSignIn(page);
  const initial = hold();
  await page.route(ownerOverview, async route => { await initial.wait; await route.fallback(); }, { times: 1 });
  const started = page.waitForRequest(ownerOverview);
  const guest = page.waitForResponse(ownerOverview);
  try {
    await page.goto(ownerLogin);
    await started;
    await expect(page.locator("#root")).toBeEmpty();
  } finally { initial.release(); }
  expect((await guest).status()).toBe(401);
  await expect(passkey(page)).toBeEnabled();
  await expect(page).toHaveURL(ownerLogin);

  signInElsewhere();
  const recheck = hold();
  await page.route(ownerOverview, async route => { await recheck.wait; await route.fallback(); }, { times: 1 });
  const rechecking = page.waitForRequest(ownerOverview);
  try {
    await focus(page);
    await rechecking;
    await expect(passkey(page)).toBeEnabled();
  } finally { recheck.release(); }
  await expect(page).toHaveURL(/\/admin\/overview$/);
  await expect(page.locator('[data-workspace="owner"]')).toBeVisible();
});

test("Desktop full sign-in offers server methods without passkeys and waits for a verified session", async ({ page }) => {
  const signIn = await mountSignIn(page);
  await page.addInitScript(() => {
    const states: object[] = [];
    Object.defineProperty(window, "PublicKeyCredential", { configurable: true, value: undefined });
    Object.assign(window, {
      relayStates: states,
      __RELAY_HOSTED_DESKTOP__: {
        integrated: true, signInPage: true, locale: "ru", publishOwnerState: (state: object) => states.push(state),
      },
    });
  });
  await page.route(ownerMethods, route => route.fulfill({ json: envelope({ methods: ["google"] }) }));
  await page.goto("/admin/overview");
  await expect(page.getByRole("button", { name: "Войти через Google", exact: true })).toBeEnabled();
  await expect(passkey(page)).toHaveCount(0);
  await expect.poll(() => desktopStates(page)).toEqual([{ kind: "guest" }]);
  signIn();
  await focus(page);
  await expect(page.locator('[data-workspace="owner"][data-desktop-pane]')).toBeVisible();
  await expect.poll(() => desktopStates(page)).toContainEqual({
    kind: "workspace", section: "overview", sections: hostedOwnerSections,
  });
});

test("waiting for alternate methods does not present an unsupported-browser warning", async ({ page }) => {
  await mountSignIn(page);
  await page.addInitScript(() => {
    Object.defineProperty(window, "PublicKeyCredential", { configurable: true, value: undefined });
  });
  const methods = hold();
  await page.route(ownerMethods, async route => {
    await methods.wait;
    await route.fulfill({ json: envelope({ methods: ["google"] }) });
  });
  try {
    await page.goto(ownerLogin);
    await expect(page.locator(".owner-login-panel")).toBeVisible();
    await expect(page.locator(".owner-login-hint")).toHaveCount(0);
  } finally { methods.release(); }
  await expect(page.getByRole("button", { name: "Войти через Google", exact: true })).toBeEnabled();
});

test("an existing session does not skip explicit passkey reauthentication", async ({ page }) => {
  await mountSignIn(page, true);
  const reauth = "/admin/login?reauth=passkey&return=%2Fadmin%2Fpools";
  await page.goto(reauth);
  await expect(page.getByRole("heading", { name: "Войти снова", exact: true })).toBeVisible();
  await focus(page);
  await expect(passkey(page)).toBeEnabled();
  await expect(page.getByRole("link", { name: "Отмена", exact: true })).toHaveAttribute("href", "/admin/pools");
  await expect(page).toHaveURL(reauth);
});

test("returning focus during a pending owner code does not skip verification", async ({ page }) => {
  await mountSignIn(page, true);
  const exchange = hold();
  await page.route(identityFinish, async route => {
    await exchange.wait;
    await route.fulfill({ json: envelope({ second_factor_required: true, destination: "/admin/overview" }) });
  });
  const started = page.waitForRequest(identityFinish);
  try {
    await page.goto("/admin/login?identity=finish");
    await started;
    await expect(page.locator("#root")).toBeEmpty();
  } finally { exchange.release(); }
  const code = page.locator('input[autocomplete="one-time-code"]');
  await expect(code).toBeFocused();
  await focus(page);
  await expect(code).toBeVisible();
  await expect(page).toHaveURL("/admin/login");
});

test("a failed owner linking callback shows the actual failure without a temporary screen", async ({ page }) => {
  await mountSignIn(page, true);
  const exchange = hold();
  await page.route(identityFinish, async route => {
    expect(route.request().method()).toBe("POST");
    expect(route.request().headers()["x-relay-csrf"]).toBe(csrf);
    await exchange.wait;
    await route.fulfill({ status: 503, json: {} });
  });
  const started = page.waitForRequest(identityFinish);
  try {
    await page.goto("/admin/login?identity=link");
    await started;
    await expect(page.locator("#root")).toBeEmpty();
  } finally { exchange.release(); }
  await expect(page.getByRole("alert")).toContainText("Изменение привязки не подтверждено.");
  await expect(passkey(page)).toBeEnabled();
  await expect(page).toHaveURL(ownerLogin);
});
