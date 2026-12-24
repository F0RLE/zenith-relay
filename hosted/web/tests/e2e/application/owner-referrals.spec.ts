import { expect, test } from "@playwright/test";
import { path, queue, returnLabel, row } from "../support/referrals";

const id = "10f2ba10-50ae-4b52-bc45-cf2e0b897ee1";

test("Hosted keeps owner verification for direct returns and reads paid payouts separately", async ({ page }) => {
  const sessionWindow = { idle_remaining_ms: 600_000, absolute_remaining_ms: 3_600_000 };
  const reads: string[] = [];
  const csrf = "a".repeat(64);
  let operation: string | undefined;
  let returned = false;
  let confirmations = 0;
  let marked = false;
  await page.route("**/api/hosted/v1/**", route => {
    const request = route.request();
    const url = new URL(request.url());
    const endpoint = url.pathname.slice("/api/hosted/v1/".length);
    const reply = (data: object) => route.fulfill({ json: { meta: { api_version: "1", request_id: id }, data } });
    switch (endpoint) {
      case "public/config":
        return reply({ display_name: "Relay", login_methods: [], registration_open: false, studio_enabled: false });
      case "admin/overview":
        return reply({ service_mode: "qualification", csrf_token: csrf, connection_methods: [],
          runtime_workspace: true, session_window: sessionWindow });
      case "auth/admin/activity":
        return reply({ session_window: sessionWindow });
      case "admin/referrals": {
        reads.push(url.search);
        if (returned && reads.length === 2) return route.fulfill({ status: 503 });
        const paid = url.searchParams.get("paid") === "true";
        return reply({ count: 1, payouts: [{
          id, workspace_id: id, recipient_name: "Тестовый клиент", destination_ref: id, method: "usdt",
          state: paid ? "paid" : returned ? "failed" : "processing",
          amount_micro_usd: paid ? "50000000" : "60000000", fee_micro_usd: "0", due_at_s: 1_800_000_000,
          external_reference: paid ? id : null,
          requested_at_s: 1_799_500_000, state_changed_at_s: null, wallet: null,
        }] });
      }
      case "admin/referrals/options": {
        const body = request.postDataJSON();
        expect(request.method()).toBe("POST");
        expect(request.headers()["x-relay-csrf"]).toBe(csrf);
        expect(body).toEqual({ action: "failed", target: id, operation_id: expect.any(String) });
        operation = body.operation_id;
        return reply({ confirmation_id: id, method: "recent_verification" });
      }
      case `admin/payments/confirmations/${id}/verify`:
        expect(operation).toBeDefined();
        expect(request.method()).toBe("POST");
        expect(request.headers()["x-relay-csrf"]).toBe(csrf);
        expect(request.postDataJSON()).toEqual({});
        returned = true;
        confirmations++;
        return reply({ applied: true, operation_id: operation });
      case "admin/inbox":
        return reply({ items: [{ id, referral_event: "requested", published_at_ms: 1_800_000_000_000, read: marked }] });
      case "admin/inbox/read":
        expect(request.postDataJSON()).toEqual({ ids: [id] });
        expect(request.headers()["x-relay-csrf"]).toBe(csrf);
        marked = true;
        return reply({ applied: true });
      default:
        return route.fulfill({ status: 404 });
    }
  });
  await page.goto(path);
  const processing = row(page, "$60,00");
  await expect(processing).toContainText("В обработке");
  await processing.getByRole("button", { name: /действия/i }).click();
  await page.getByRole("menuitem", { name: returnLabel }).click();
  await expect(queue(page).getByRole("alert")).toContainText("Изменение сохранено");
  await page.getByRole("button", { name: "Обновить выплаты" }).press("Enter");
  await expect(processing).toContainText("Не выплачено");
  expect(confirmations).toBe(1);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Выплаченные", exact: true }).click();
  await expect(queue(page).getByRole("listitem")).toHaveCount(1);
  await expect(row(page, "$50,00")).toContainText("Выплачено");
  await expect(row(page, "$50,00").getByRole("link", { name: "Тестовый клиент" })).toHaveAttribute("href", `/admin/customers/${id}`);
  expect(reads).toEqual(["?paid=false&page=0", "?paid=false&page=0", "?paid=false&page=0", "?paid=true&page=0"]);
  await page.getByRole("button", { name: "Уведомления: непрочитанных 1" }).click();
  const inbox = page.getByRole("dialog", { name: "Уведомления" });
  await expect(inbox.getByText("Новая заявка на выплату")).toBeVisible();
  await expect(inbox.getByRole("link", { name: "Открыть выплаты" })).toHaveAttribute("href", path);
  await inbox.getByRole("button", { name: "Отметить прочитанным" }).click();
  await expect(page.getByRole("button", { name: /нет новых/i })).toBeVisible();
  expect(marked).toBe(true);
});
