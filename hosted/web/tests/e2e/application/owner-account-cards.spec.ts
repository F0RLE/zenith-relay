import { expect, test } from "@playwright/test";
import { useEmbeddedOwner } from "../support/workspace";

test("Embedded links saved authorizations and switches the same card after a reload", async ({ page }, testInfo) => {
  await useEmbeddedOwner(page);
  const excel = "81d9ae6c-b7ca-4031-a491-c7d2afa9bdcc";
  const siwc = "d5424f99-b96c-4d27-a722-a61d04f48adc";
  const revision = "01234567-89ab-4cde-8abc-0123456789ab";
  const nextRevision = "01234567-89ab-4cde-8abc-0123456789ac";
  const csrf = "a".repeat(64);
  const api = "**/api/hosted/v1";
  const envelope = (data: object) => ({ meta: { api_version: "1", request_id: revision }, data });
  const base = {
    label: "Fixture account", note: "", enabled: true, models_ready: false, health: "unknown",
    proxy_endpoint: null, plan: null, expires_at_ms: null, subscription_until_ms: null,
    quota: { primary: null, secondary: null, updatedAtMs: null, error: null, limitReached: false },
  };
  const excelRow = { ...base, id: excel, card_id: excel, method: "excel_bps", methods: ["excel_bps"],
    revision, exportable: false, in_pool: true, pool_eligible: true, state: "connected" };
  const siwcRow = { ...base, id: siwc, card_id: siwc, method: "siwc", methods: ["siwc"],
    revision, exportable: false, in_pool: false, pool_eligible: true, state: "connected" };
  let selected: typeof excelRow | undefined;
  let siwcNeedsSignIn = false;
  const writes: string[] = [];
  await page.route(`${api}/public/config`, route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false,
  }) }));
  await page.route(`${api}/admin/overview`, route => route.fulfill({ json: envelope({
    service_mode: "qualification", csrf_token: csrf, connection_methods: [], local_account_workspace: true,
    session_window: { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 },
  }) }));
  await page.route(`${api}/admin/local-accounts`, route => route.fulfill({ json: envelope({
    items: selected ? [selected.method === "siwc" && siwcNeedsSignIn
      ? { ...selected, state: "sign_in_required", pool_eligible: false }
      : selected] : [excelRow, siwcRow],
    sign_in_methods: ["codex", "siwc", "excel_bps"], trashed: [],
  }) }));
  await page.route(`${api}/admin/local-accounts/*/route`, route => {
    const request = route.request();
    const current = selected ?? excelRow;
    expect(request.method()).toBe("POST");
    expect(new URL(request.url()).pathname).toBe(`/api/hosted/v1/admin/local-accounts/${current.id}/route`);
    expect(request.headers()["x-relay-csrf"]).toBe(csrf);
    const { method } = request.postDataJSON();
    expect(request.postDataJSON()).toEqual({ method, revision: current.revision });
    writes.push(method);
    if (method === "codex") {
      return route.fulfill({ status: 404, json: { error: { code: "local_account_route_missing" } } });
    }
    selected = { ...(method === "siwc" ? siwcRow : excelRow), card_id: excel, revision: nextRevision,
      methods: ["excel_bps", "siwc"], in_pool: true };
    return route.fulfill({ status: 204 });
  });
  await page.route(`${api}/admin/local-accounts/sign-in`, route => {
    const body = route.request().postDataJSON();
    if (body.method === "siwc") {
      expect(body).toEqual({ method: "siwc", target: siwc });
      writes.push("reauth");
    } else {
      expect(body).toEqual({ method: "codex", link_to: { id: excel, revision: nextRevision } });
      writes.push("start");
    }
    return route.fulfill({ status: 503 });
  });

  await page.goto("/admin/connections");
  const cards = page.getByRole("article", { name: "Fixture account", exact: true });
  const stats = page.locator(".owner-resource-summary dd");
  await expect(cards).toHaveCount(2);
  await expect(stats.first()).toHaveText("2");
  const card = cards.filter({ has: page.getByRole("combobox", { name: "Авторизация", exact: true }).filter({ hasText: "Excel" }) });
  const checked = card.getByRole("checkbox");
  await checked.check();
  await card.getByRole("combobox", { name: "Авторизация", exact: true }).click();
  const list = page.getByRole("listbox", { name: "Авторизация", exact: true });
  await expect(list.getByRole("option", { name: "Excel", exact: true })).toHaveAttribute("aria-selected", "true");
  for (const label of ["Codex", "SIWC"]) {
    const option = list.getByRole("option", { name: new RegExp(`^${label}`) });
    const [method, detail] = await Promise.all([
      option.getByText(label, { exact: true }).boundingBox(),
      option.getByText("Подключить", { exact: true }).boundingBox(),
    ]);
    expect(detail!.x - (method!.x + method!.width)).toBeGreaterThanOrEqual(8);
    expect(detail!.y).toBeLessThan(method!.y + method!.height);
    await expect(option).toHaveAccessibleName(`${label} Подключить`);
  }
  await list.screenshot({ path: testInfo.outputPath("authorization-options.png"), animations: "disabled" });
  await list.getByRole("option", { name: /^SIWC/ }).click();
  await expect(cards).toHaveCount(1);
  await expect(stats.first()).toHaveText("1");
  await expect(cards.getByRole("checkbox")).toBeChecked();
  await expect(cards).toHaveAttribute("data-in-pool", "true");
  const route = cards.getByRole("combobox", { name: "Авторизация", exact: true });
  await expect(route).toHaveText("SIWC");
  await page.reload();
  await expect(route).toHaveText("SIWC");
  await route.press("Enter");
  await expect(list.getByRole("option", { name: "SIWC", exact: true })).toHaveAttribute("aria-selected", "true");
  await list.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(route).toHaveText("Excel");
  siwcNeedsSignIn = true;
  await route.click();
  await list.getByRole("option", { name: "SIWC", exact: true }).click();
  await expect(route).toHaveText("SIWC");
  const dialog = page.getByRole("dialog");
  await cards.getByRole("button", { name: "Войти заново", exact: true }).click();
  await expect.poll(() => writes.at(-1)).toBe("reauth");
  await expect(dialog.getByRole("button", { name: /^Войти через SIWC/ })).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await route.click();
  await list.getByRole("option", { name: "Excel", exact: true }).click();
  await expect(route).toHaveText("Excel");
  expect(writes).toEqual(["siwc", "excel_bps", "siwc", "reauth", "excel_bps"]);
  await route.click();
  await list.getByRole("option", { name: /Codex.*Подключить/ }).click();
  const connect = dialog.getByRole("button", { name: /^Войти через Codex/ });
  await expect(connect).toBeVisible();
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await connect.click();
  await expect.poll(() => writes).toEqual(["siwc", "excel_bps", "siwc", "reauth", "excel_bps", "codex", "start"]);
});
