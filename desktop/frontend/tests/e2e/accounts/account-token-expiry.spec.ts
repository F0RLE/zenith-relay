import { expect, test } from "../../support/bun-playwright";
import en from "@/i18n/locales/en.json" with { type: "json" };
import ru from "@/i18n/locales/ru.json" with { type: "json" };
import zhCN from "@/i18n/locales/zh-CN.json" with { type: "json" };
import { installTauriMock } from "../tauri-mock";

const now = Date.UTC(2026, 9, 15, 12);

for (const mode of ["local"] as const) {
  for (const locale of ["en", "ru"] as const) {
    test(`${mode} ${locale} BPS cards show a compact token countdown without authorization banners`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width: 640, height: 900 });
      await page.clock.install({ time: now });
      await page.clock.setFixedTime(now);
      await installTauriMock(page, {
        mode, locale, theme: "dark", populated: true, accountCount: 1,
        accountOAuthClientKind: "excel_bps",
        accountCredentialDiagnostics: {
          status: "not_expired", expiresAtMs: now + 10 * 86_400_000,
          hasRefreshToken: true, recovery: "none",
        },
      });
      await page.goto("/");
      await page.getByRole("button", { name: locale === "ru" ? "Подключения" : "Connections", exact: true }).click();
      const card = page.locator(".account-card").first();
      const expiry = card.locator(".account-token-expiry");
      await expect(expiry).toHaveText(locale === "ru" ? "10 дн. 0 ч 0 мин" : "10 d 0 h 0 min");
      await expect(expiry.locator("svg")).toHaveCount(1);
      await expect(expiry).toHaveAttribute("data-relay-tooltip", /2026/);
      await expect(card.locator(".account-value-strip")).toBeVisible();
      await expect(card.locator(".reset-credits-control")).toBeVisible();
      expect(await expiry.evaluate((element) => ({
        bottom: element.nextElementSibling?.className,
        height: element.getBoundingClientRect().height,
        overflow: element.scrollWidth > element.clientWidth,
      }))).toEqual({ bottom: "account-subscription-line", height: 24, overflow: false });
      await expect(page.locator(".account-credential-diagnostics")).toHaveCount(0);
      await expect(page.getByText(/Авторизация BPS|BPS authorization|Локальное состояние токена|Local token state/)).toHaveCount(0);
      await page.screenshot({ path: testInfo.outputPath("connections-token-expiry.png") });

      await page.getByRole("button", { name: locale === "ru" ? "Пул" : "Pool", exact: true }).click();
      const member = page.locator('.pool-member-card[data-member-label="Personal Plus"]');
      await expect(member.locator(".account-token-expiry")).toHaveText(locale === "ru" ? "10 дн. 0 ч 0 мин" : "10 d 0 h 0 min");
      await expect(member.locator(".account-value-strip")).toBeVisible();
      await expect(member.locator(".reset-credits-control")).toBeVisible();
      await page.screenshot({ path: testInfo.outputPath("pool-token-expiry.png") });
      await member.locator(".pool-member-actions button").last().click();
      await expect(page.getByRole("dialog")).toBeVisible();
      await expect(page.getByRole("dialog").locator(".account-credential-diagnostics, .account-token-expiry")).toHaveCount(0);
    });
  }
}

for (const surface of ["Connections", "Pool"] as const) {
  test(`${surface} token expiry only updates its label without refreshing or disabling accounts`, async ({ page }) => {
    await page.clock.install({ time: now });
    await installTauriMock(page, {
      mode: "local", locale: "en", populated: true, accountCount: 1,
      accountOAuthClientKind: "excel_bps",
      accountCredentialDiagnostics: {
        status: "not_expired", expiresAtMs: now + 10_000,
        hasRefreshToken: true, recovery: "none",
      },
    });
    await page.goto("/");
    await page.getByRole("button", { name: surface, exact: true }).click();
    const card = page.locator(surface === "Connections" ? ".account-card" : '.pool-member-card[data-member-kind="account"]').first();
    const expiry = card.locator(".account-token-expiry");
    await expect(expiry).toContainText("s");
    const status = card.locator(".relay-status-icon").first();
    const initialStatus = await status.getAttribute("data-status");
    const before = await page.evaluate(() => (window as unknown as { __TAURI_TEST_INVOKES__: unknown[] }).__TAURI_TEST_INVOKES__.length);
    await page.clock.runFor(11_000);
    await expect(expiry).toHaveText(en.accounts.tokenExpiry.renewable);
    expect(await status.getAttribute("data-status")).toBe(initialStatus);
    await expect(card.getByRole("button", { name: /Remove from pool/ })).toBeEnabled();
    await page.clock.runFor(5_000);
    await expect(expiry).toHaveText(en.accounts.tokenExpiry.renewable);
    const mutations = await page.evaluate((offset) => (window as unknown as {
      __TAURI_TEST_INVOKES__: Array<{ command: string }>;
    }).__TAURI_TEST_INVOKES__.slice(offset).filter((call) => /refresh.*account|account.*(?:refresh|enabled)|update_.*account|membership|remote_action/.test(call.command)), before);
    expect(mutations).toEqual([]);
  });
}

for (const [state, status, recovery] of [
  ["renewing", "pending", "none"], ["retry", "auth_failed", "retry_later"],
] as const) {
  test(`a ${state} token keeps its own key state without requesting a new login`, async ({ page }) => {
    await page.clock.setFixedTime(now);
    await installTauriMock(page, {
      mode: "local", locale: "en", populated: true, accountCount: 1, accountOAuthClientKind: "excel_bps",
      accountCredentialDiagnostics: { status, expiresAtMs: now - 1000, hasRefreshToken: true, recovery },
    });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    const card = page.locator(".account-card").first();
    const key = card.locator(".account-token-expiry");
    await expect(key).toHaveAttribute("data-token-state", state);
    await expect(key).toHaveText(en.accounts.tokenExpiry[state]);
    await expect(card.locator(".requires_reauth")).toHaveCount(0);
  });
}

test("unknown token expiry stays unknown without a reauthentication banner", async ({ page }) => {
  await installTauriMock(page, {
    mode: "local", locale: "en", populated: true,
    accountOAuthClientKind: "excel_bps",
    accountCredentialDiagnostics: { status: "unknown", expiresAtMs: null, hasRefreshToken: false, recovery: "sign_in" },
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Connections", exact: true }).click();
  await expect(page.locator(".account-token-expiry")).toHaveText("—");
  await expect(page.locator(".account-token-expiry")).toHaveAttribute("data-relay-tooltip", "Token expiry is unknown");
  await expect(page.getByText("Sign in to Excel again.", { exact: true })).toHaveCount(0);
});

for (const [locale, copy] of [["en", en], ["ru", ru], ["zh-CN", zhCN]] as const) {
  test(`${locale} reauthentication fills the quota area and keeps historical economics`, async ({ page }, testInfo) => {
    const wide = locale === "en";
    await page.setViewportSize({ width: wide ? 1160 : 390, height: 900 });
    await page.clock.setFixedTime(now);
    await installTauriMock(page, {
      mode: "local", locale, theme: wide ? "light" : "dark", populated: true,
      accountCount: wide ? 2 : 1, supplementalQuota: wide,
      accountOAuthClientKind: "excel_bps", accountAuthReason: "expired_refresh_token",
      quotaRefreshStatus: "requires_reauth",
      accountCredentialDiagnostics: {
        status: "expired", expiresAtMs: now - 60_000, hasRefreshToken: true, recovery: "sign_in",
      },
    });
    await page.goto("/");
    for (const surface of ["connections", "pool"] as const) {
      await page.getByRole("button", { name: copy.nav[surface], exact: true }).click();
      const signInLabel = { name: copy.accounts.quotaRefreshStatus.requires_reauth, exact: true };
      const card = page.locator(surface === "connections" ? ".account-card" : '.pool-member-card[data-member-kind="account"]')
        .filter({ has: page.getByRole("button", signInLabel) });
      const signIn = card.getByRole("button", signInLabel);
      const strip = card.locator(".account-value-strip");
      await expect(strip).toHaveAttribute("data-columns", "2");
      await expect(strip.locator("dt")).toHaveText([copy.usage.value, copy.accounts.accountValue.payback]);
      await expect(strip.locator("dd")).toHaveText([/14[.,]1/, /78\s*%/]);
      await expect(card.locator(".quota-stack")).toHaveCount(0);
      await expect(card.locator(".reset-credits-control")).toHaveCount(0);
      await expect(card.locator(".account-token-expiry")).toHaveText(copy.accounts.tokenExpiry.expired);
      await expect(signIn).toBeVisible();
      const layout = await signIn.evaluate(button => {
        const area = button.parentElement!;
        const frame = area.getBoundingClientRect(), action = button.getBoundingClientRect();
        const padding = getComputedStyle(area);
        const label = button.querySelector("span")!.getBoundingClientRect(), icon = button.querySelector("svg")!.getBoundingClientRect();
        return {
          height: action.height,
          edges: [
            action.top - frame.top - parseFloat(padding.paddingTop),
            frame.bottom - action.bottom - parseFloat(padding.paddingBottom),
            action.left - frame.left - parseFloat(padding.paddingLeft),
            frame.right - action.right - parseFloat(padding.paddingRight),
          ],
          center: [
            (icon.left + label.right - action.left - action.right) / 2,
            (label.top + label.bottom - action.top - action.bottom) / 2,
          ],
        };
      });
      for (const offset of [...layout.edges, ...layout.center]) expect(Math.abs(offset)).toBeLessThan(1);
      if (wide) expect(layout.height).toBeGreaterThan(56);
      expect(await strip.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
      await card.screenshot({ path: testInfo.outputPath(`${surface}-reauth-economics.png`), animations: "disabled" });
    }
  });
}

for (const accountOAuthClientKind of ["codex", "excel_bps"] as const) {
  test(`${accountOAuthClientKind} accounts without diagnostics do not invent a token expiry`, async ({ page }) => {
    await installTauriMock(page, { mode: "local", locale: "en", populated: true, accountOAuthClientKind });
    await page.goto("/");
    await page.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(page.locator(".account-card")).toBeVisible();
    await expect(page.locator(".account-token-expiry")).toHaveCount(0);
    await page.getByRole("button", { name: "Pool", exact: true }).click();
    await expect(page.locator('.pool-member-card[data-member-kind="account"]')).toBeVisible();
    await expect(page.locator(".account-token-expiry")).toHaveCount(0);
  });
}
