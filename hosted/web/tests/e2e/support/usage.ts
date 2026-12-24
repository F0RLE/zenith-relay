import type { BrowserContext, Page } from "@playwright/test";

export const report = "db86359e-23f8-4bf8-9dca-989e8f582e3b";
const key = "a19e516a-9a68-4e90-a2d5-01ca6fc31880";
export const envelope = (data: object) => ({ meta: { api_version: "1", request_id: report }, data });
export const stamp = Date.UTC(2026, 10, 20, 10);
export const receipt = {
  request_id: "7ef5cd16-6963-43c5-bf56-1ccad3f11330", key_id: key, model: "fixture-model",
  started_at_s: stamp / 1000 - 1, started_at_ms: stamp - 180, execution: "completed", accounting: "settled",
  currency: "USD", precision: 6, tariff_revision: "3", hold_micro_usd: "100000",
  charge_micro_usd: "4000", basis: "provider_final", credit: null as null | { amount_micro_usd: string; wallet_receipt_id: string },
  wallet_receipt_id: "55404768-0308-4121-9bfb-44ea65793dfb", usage_quality: "final",
  total_tokens: "12034", input_tokens: "12000", output_tokens: "34", cached_tokens: "10000",
  protocol: "responses", transport: "http",
  elapsed_ms: 1700, first_token_ms: 300, generation_tokens_per_second: 32,
};
export const image = { ...receipt, request_id: "98a73e08-9cb4-4415-9ea7-9d097cd40745",
  model: "fixture-image", operation: "image_generation", image_count: 1, total_tokens: null, input_tokens: null,
  output_tokens: null, cached_tokens: null, usage_quality: "unknown", charge_micro_usd: "100000", protocol: "images",
  first_token_ms: null, generation_tokens_per_second: null };
export const correction = { ...receipt, basis: "provider_partial", execution: "incomplete", usage_quality: "unknown", elapsed_ms: null,
  first_token_ms: null, generation_tokens_per_second: null, total_tokens: null, input_tokens: null, output_tokens: null, cached_tokens: null,
  credit: { amount_micro_usd: "3400", wallet_receipt_id: "3a86a339-a0e7-40c7-b63c-51ec9c21cddc" } };
export const held = { ...receipt, execution: "dispatched", accounting: "held", basis: null, wallet_receipt_id: null,
  charge_micro_usd: null, usage_quality: "unknown", total_tokens: null, input_tokens: null, cached_tokens: null,
  output_tokens: null, first_token_ms: null, elapsed_ms: null, generation_tokens_per_second: null };
const diagnostic = { diagnostic_version: 1, coverage: "partial", code: "relay_request_incomplete",
  summary: "interrupted", next_action: "contact_support" };
export const keyName = "Ключ для вечерней обработки запросов команды";
export type Receipt = typeof receipt | typeof image | typeof correction | typeof held;
const summary = (items: Receipt[]) => {
  const tokenSamples = items.filter(item => item.total_tokens !== null);
  return { requests: items.length, completed: items.filter(item => item.execution === "completed").length,
    finished: items.filter(item => !["reserved", "dispatched"].includes(item.execution)).length,
    token_samples: tokenSamples.length, partial_tokens: 0,
    total_tokens: items.length && !tokenSamples.length ? null : String(tokenSamples.reduce((sum, item) => sum + BigInt(item.total_tokens!), 0n)),
    spend_micro_usd: String(items.reduce((sum, item) => sum + BigInt(item.charge_micro_usd ?? "0") - BigInt(item.credit?.amount_micro_usd ?? "0"), 0n)),
    unsettled: items.filter(item => item.charge_micro_usd === null).length };
};

export async function setupHostedUsage(page: Page, items: Receipt[] = [], reuseForMs = 120_000, routes: Page | BrowserContext = page) {
  const latest = new Map<number, string>();
  const reports = new Map([[report, 24]]);
  const snapshots = new Map([[report, items.slice()]]);
  const posted: unknown[] = [];
  const pins: string[] = [];
  await routes.route("**/api/hosted/v1/public/config", route => route.fulfill({ json: envelope({
    display_name: "Relay", login_methods: ["google"], registration_open: false, studio_enabled: false,
  }) }));
  await routes.route("**/api/hosted/v1/account", route => route.fulfill({ json: envelope({
    workspace_id: key, csrf_token: "a".repeat(64), api_enabled: true, wallet: { currency: "USD", precision: 6,
      available_micro_usd: "0", reserved_micro_usd: "0", inference_reserved_micro_usd: "0", refund_reserved_micro_usd: "0" },
  }) }));
  await routes.route("**/api/hosted/v1/account/setup", route => route.fulfill({
    json: envelope({ workspace_id: key, step: "done", funding: "none" }),
  }));
  await routes.route("**/api/hosted/v1/notifications", route => route.fulfill({ json: envelope({ items: [] }) }));
  await routes.route("**/api/hosted/v1/usage/reports", route => {
    const command = route.request().postDataJSON();
    posted.push(command);
    let id = latest.get(command.hours);
    if (!id || command.refresh || command.live) {
      // Use the stable fixture ID for the first day read, not for a refresh of a pinned link.
      id = !id && command.hours === 24 && !command.refresh ? report : crypto.randomUUID();
      latest.set(command.hours, id);
      reports.set(id, command.hours);
      snapshots.set(id, items.slice());
    }
    return route.fulfill({ json: envelope({ report_id: id, reuse_for_ms: reuseForMs }) });
  });
  await routes.route("**/api/hosted/v1/usage/reports/*/pin", route => {
    const id = new URL(route.request().url()).pathname.split("/").at(-2)!;
    pins.push(id);
    return route.fulfill({ json: envelope({ report_id: id }) });
  });
  const window = (id: string) => {
    const hours = reports.get(id)!;
    return { report_id: id, hours, as_of_ms: stamp, from_ms: stamp - hours * 3600000, to_ms: stamp,
      bucket: null, currency: "USD", precision: 6, coverage: "complete" };
  };
  await routes.route(url => /^\/api\/hosted\/v1\/usage\/reports\/[^/]+$/.test(url.pathname), route => {
    const url = new URL(route.request().url()), model = url.searchParams.get("model");
    const id = url.pathname.split("/").at(-1)!;
    const bounds = window(id), stored = snapshots.get(id)!;
    const matched = stored.filter(row => row.started_at_ms >= bounds.from_ms && (!model || row.model === model));
    const count = bounds.hours === 24 ? 24 : bounds.hours === 168 ? 7 : 30, step = bounds.hours * 3600000 / count;
    return route.fulfill({ json: envelope({
      ...bounds, model, key_id: null, execution: null, models: stored.length ? [...new Set(stored.map(row => row.model))] : ["fixture-model"],
      protocols: [...new Set(stored.map(row => row.protocol))], totals: summary(matched),
      keys: [{ id: key, prefix: "rlk_a19e516a9a68", name: keyName }],
      buckets: Array.from({ length: count }, (_, i) => summary(matched.filter(row => Math.floor((row.started_at_ms - bounds.from_ms) / step) === i))),
    }) });
  });
  let liveReads = 0, reportReads = 0;
  await routes.route("**/api/hosted/v1/usage/requests?*", route => {
    const query = new URL(route.request().url()).searchParams;
    if (!query.has("report") && query.has("id")) {
      liveReads++;
      const found = query.get("id") === receipt.request_id;
      return route.fulfill({ json: envelope({ items: found ? [correction] : [], diagnostic: found ? diagnostic : null, next_before: null }) });
    }
    reportReads++;
    const fields = ["model", "key_id", "execution", "accounting", "protocol", "transport", "search"] as const;
    const filters = Object.fromEntries(fields.map(field => [field, query.get(field)]));
    const id = query.get("report")!;
    const bounds = window(id);
    const today = query.get("today") === "true";
    const bucket = query.has("bucket") ? Number(query.get("bucket")) : null;
    const step = (bounds.hours === 24 ? 1 : 24) * 3600000;
    const from = today ? Date.UTC(2026, 10, 20) : bounds.from_ms + (bucket ?? 0) * step;
    const to = bucket === null ? bounds.to_ms : from + step;
    const matched = snapshots.get(id)!.filter(item => fields.every(field => !filters[field] || (field === "search"
      ? item.request_id.includes(filters[field]!.toLowerCase()) : item[field] === filters[field]))
      && item.started_at_ms >= from && item.started_at_ms < to);
    const limit = Number(query.get("limit") ?? 32);
    const before = query.get("before")?.split(".")[0];
    const offset = before ? matched.findIndex(item => item.request_id === before) + 1 : 0;
    const visible = matched.slice(offset, offset + limit);
    return route.fulfill({ json: envelope({
      ...bounds, ...filters, bucket, today: today ? true : null, from_ms: from, to_ms: to, totals: summary(matched),
      items: visible, next_before: offset + limit < matched.length ? `${visible.at(-1)!.request_id}.${"a".repeat(64)}` : null,
    }) });
  });
  return { posted, pins, liveReads: () => liveReads, reportReads: () => reportReads };
}
