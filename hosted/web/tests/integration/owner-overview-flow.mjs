import { expect } from "@playwright/test";
import { join } from "node:path";
import messages from "../../src/i18n/messages/en.json" with { type: "json" };
import { openWorkspaceProblem } from "./owner-navigation-flow.mjs";

export async function checkOwnerOverview({ owner, customer, origin, api }) {
  const endpoint = api + "admin/overview/usage", url = origin + "/admin/overview";
  const http = owner.context().request;
  const report = owner.locator(".owner-overview");
  const chart = name => report.getByRole("article", { name, exact: true });
  const profit = chart("Profit");
  const total = profit.locator(".overview-chart-summary");
  const expectedProfit = data => {
    expect(data.finance).toHaveLength(data.buckets.length);
    const booked = data.finance.filter(Boolean);
    const revenue = booked.reduce((sum, row) => sum + BigInt(row.revenue), 0n);
    expect(String(revenue)).toBe(data.totals.spend_micro_usd);
    if (booked.some(row => row.expense === null)) return "—";
    const net = booked.reduce((sum, row) => sum - BigInt(row.expense), revenue);
    const digits = net % 10000n ? 6 : 2;
    return `${net > 0n ? "+" : net < 0n ? "−" : ""}$${(Math.abs(Number(net)) / 1e6).toFixed(digits)}`;
  };
  const period = name => report.getByRole("button", { name, exact: true });
  const refresh = period("Refresh usage");
  const read = async query => {
    const response = await http.get(endpoint + query);
    expect(response.status()).toBe(200);
    expect(response.headers()["cache-control"]).toBe("no-store");
    return (await response.json()).data;
  };
  expect((await customer.context().request.get(endpoint)).status()).toBe(401);
  expect((await fetch(endpoint)).status).toBe(401);
  for (const query of ["?hours=1", "?hours=24&hours=0", "?model=bad%20model", "?workspace_id=other"])
    expect((await http.get(endpoint + query)).status()).toBe(400);

  await owner.goto(url);
  const initial = await read("");
  const initialProfit = expectedProfit(initial);
  await expect(total).toHaveText(initialProfit);
  await expect(profit).toContainText("Some expenses are not confirmed yet");
  expect(initial.totals.spend_micro_usd).toBe("1204000");
  // One verified charge, two cap refusals, a sent/queued pair closed on recovery, and one partial charge.
  expect(initial.totals.requests).toBe("6");
  expect(initial.totals.total_tokens).toBe("100000");
  expect(BigInt(initial.totals.activity.input_tokens) + BigInt(initial.totals.activity.output_tokens)).toBe(100000n);
  expect(initial.as_of_ms - initial.from_ms).toBe(86400000);
  expect((await read("?model=fixture-text")).totals).toEqual(initial.totals);
  expect((await read("?model=Fixture-text")).totals.requests).toBe("0");
  await expect(report.getByRole("table", { name: "Chart data" }).getByRole("row")).toHaveCount(25);

  for (const [width, theme, locale, label] of [
    [320, "dark", "ru", "Прибыль"], [320, "light", "zh-CN", "利润"], [1120, "light", "en", "Profit"],
  ]) {
    await owner.setViewportSize({ width, height: 780 });
    await owner.emulateMedia({ colorScheme: theme === "light" ? "dark" : "light" });
    await owner.evaluate(([theme, locale]) => {
      localStorage.setItem("relay-hosted-theme", theme);
      localStorage.setItem("relay-hosted-locale", locale);
    }, [theme, locale]);
    await owner.reload();
    await expect(owner.locator(".hosted-entry")).toHaveAttribute("data-theme", theme);
    await expect(owner.locator(".hosted-entry")).toHaveCSS("background-color", theme === "light" ? "rgb(244, 243, 238)" : "rgb(20, 20, 20)");
    await expect(chart(label)).toBeVisible();
    expect(await report.evaluate(el => document.documentElement.scrollWidth <= innerWidth &&
      [...el.querySelectorAll("article, button")].every(element => {
        const rect = element.getBoundingClientRect();
        return rect.left >= 0 && rect.right <= innerWidth;
      }))).toBe(true);
    await expect(report.locator('.overview-period .relay-tabs button[aria-pressed="true"]')).toHaveAttribute("data-relay-tooltip", /UTC/);
    await expect(report.locator('a[href*="tab=errors"]')).toHaveCount(0);
    await expect(owner.locator(".hosted-tools .hosted-balance")).toHaveCount(0);
    await expect(report.locator('a[href^="/admin/operations"], a[href="/admin/payments"], a[href="/admin/referrals"]')).toHaveCount(0);
    if (process.env.RELAY_TEST_HISTORY_UI_CAPTURE)
      await owner.screenshot({ path: join(process.env.RELAY_TEST_HISTORY_UI_CAPTURE, `owner-overview-${width}-${locale}-${theme}.png`), fullPage: true });
  }

  for (const [hours, label, rows] of [[168, "7 days", 8], [720, "30 days", 31], [0, "All time", 31]]) {
    const requested = owner.waitForResponse(endpoint + "?hours=" + hours);
    await period(label).click();
    const response = await requested;
    expect(response.request().method()).toBe("GET");
    expect(response.status()).toBe(200);
    await expect(period(label)).toHaveAttribute("aria-pressed", "true");
    await expect(report.getByRole("table", { name: "Chart data" }).getByRole("row")).toHaveCount(rows);
    await expect(total).toHaveText(initialProfit);
  }
  const release = Promise.withResolvers(), finished = Promise.withResolvers();
  let weekReads = 0;
  const countWeek = request => { if (request.url() === endpoint + "?hours=168") weekReads++; };
  owner.on("request", countWeek);
  await owner.route(endpoint + "?hours=168", async route => {
    try {
      const slow = await route.fetch();
      await release.promise;
      await route.fulfill({ response: slow }).catch(() => { /* The old read can already be aborted. */ });
    } finally { finished.resolve(); }
  }, { times: 1 });
  try {
    const started = owner.waitForRequest(endpoint + "?hours=168");
    await period("7 days").click();
    await started;
    await expect(refresh).toHaveAttribute("aria-disabled", "true");
    await expect(report.getByRole("table", { name: "Chart data" }).getByRole("row")).toHaveCount(8);
    await expect(report.getByText("Loading usage…")).toHaveCount(0);
    await refresh.dispatchEvent("click");
    await period("All time").click();
    await expect(total).toHaveText(initialProfit);
    expect(weekReads).toBe(1);
  } finally { owner.off("request", countWeek); release.resolve(); }
  await finished.promise;
  await expect(report.getByRole("table", { name: "Chart data" }).getByRole("row")).toHaveCount(31);

  const plot = profit.getByRole("link", { name: "Profit: time chart", exact: true });
  await plot.scrollIntoViewIfNeeded();
  await plot.focus();
  await plot.press("Home");
  await expect(profit.getByRole("tooltip")).toBeVisible();
  await plot.press("Escape");
  await expect(profit.getByRole("tooltip")).toHaveCount(0);

  await owner.route(endpoint + "?hours=0", route => route.fulfill({
    status: 503, json: { error: { code: "admin_unavailable" } },
  }), { times: 1 });
  await refresh.click();
  const problem = await openWorkspaceProblem(owner, messages["feedback.refresh"], messages["read.staleTitle"]);
  await expect(problem.getByRole("alert")).toHaveText(messages["read.server"]);
  await expect(total).toHaveText(initialProfit);
  const retried = owner.waitForResponse(endpoint + "?hours=0");
  await problem.getByRole("button", { name: "Retry", exact: true }).click();
  expect((await retried).status()).toBe(200);
  await expect(problem).toBeHidden();
  await expect(owner.getByRole("status", { name: messages["feedback.refresh"], exact: true })).toHaveCount(0);
  await expect(total).toHaveText(initialProfit);

  return async () => {
    await refresh.click();
    await expect(period("All time")).toHaveAttribute("aria-pressed", "true");
    const after = await read("?hours=0");
    await expect(total).toHaveText(expectedProfit(after));
    expect(after.totals.requests).toBe(initial.totals.requests);
    expect(after.totals.total_tokens).toBe("100020");
    expect(after.totals.spend_micro_usd).toBe("1200600");
  };
}
