import type { Page } from "@playwright/test";

export const address = "TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3L";
export const url = "/app/profile#referrals";
export const referrals = (page: Page) => page.getByRole("region", { name: "Приглашения", exact: true });
export const requestPayout = (page: Page) => page.getByRole("dialog", { name: "Вывести", exact: true });

export const path = "/admin/referrals";
export const returnLabel = "Вернуть в доступные";

export function queue(page: Page) {
  return page.getByRole("region", { name: "Выплаты", exact: true });
}

export function row(page: Page, amount: string) {
  return queue(page).getByRole("listitem").filter({ hasText: amount });
}
