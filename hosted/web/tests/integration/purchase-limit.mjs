import { expect } from "@playwright/test";
import { fixtureExists } from "../../../test-support/files.mjs";

export async function checkPurchaseLimit({ owner, customer, origin, api, sourceId, ownerRead, issue, wait, exchange }) {
  const endpoint = api + `admin/connections/${sourceId}/purchase-limit`;
  const oh = owner.context().request, ah = customer.context().request;
  const csrf = async () => (await ownerRead()).csrf_token;
  const send = (client, token, data, from = origin) =>
    client.post(endpoint, { headers: { Origin: from, "X-Relay-CSRF": token }, data });
  const command = (revision, limit) => ({
    operation_id: crypto.randomUUID(), expected_revision: revision, limit_micro_usd: limit,
  });
  const read = async () => {
    const r = await oh.get(endpoint);
    expect(r.status()).toBe(200);
    expect(r.headers()["cache-control"]).toBe("no-store");
    return (await r.json()).data;
  };
  const apply = async data => {
    const r = await send(oh, await csrf(), data);
    expect(r.status()).toBe(200);
    expect((await r.json()).data).toEqual({ applied: true, operation_id: data.operation_id });
  };
  await wait("purchase-recorded");
  expect(await read()).toEqual({ source_id: sourceId, revision: "0", month_utc: expect.stringMatching(/^\d{4}-\d\d-01$/),
    limit_micro_usd: null, accounted_micro_usd: "310000", outstanding_micro_usd: "0", remaining_micro_usd: null, unpriced: false });
  const token = await csrf();
  const low = command("0", "929999");
  expect((await fetch(endpoint)).status).toBe(401);
  expect((await ah.get(endpoint)).status()).toBe(401);
  expect((await oh.get(api + `admin/connections/${crypto.randomUUID()}/purchase-limit`)).status()).toBe(404);
  expect((await send(ah, token, low)).status()).toBe(401);
  expect((await send(oh, "0".repeat(64), low)).status()).toBe(403);
  expect((await send(oh, token, low, "https://elsewhere.invalid")).status()).toBe(403);
  expect((await send(oh, token, { operation_id: low.operation_id, expected_revision: "0" })).status()).toBe(400);
  expect((await oh.post(endpoint + "/options", { headers: { Origin: origin, "X-Relay-CSRF": token }, data: low })).status()).toBe(404);
  await apply(low);
  expect(await read()).toMatchObject({ revision: "1", limit_micro_usd: "929999" });
  expect(await csrf()).toBe(token);
  issue("limit-too-low");
  await wait("cap-rejected");

  // A concurrent edit disables the cap but does not erase recorded spend.
  const selected = command("1", "930000");
  await apply(command("1", null));
  const outdated = await send(oh, token, selected);
  expect(outdated.status()).toBe(409);
  expect((await outdated.json()).error.code).toBe("purchase_limit_changed");
  expect(await read()).toMatchObject({ revision: "2", limit_micro_usd: null, accounted_micro_usd: "310000" });

  const next = command("2", "930000");
  await apply(next);
  await apply(next);
  expect((await send(oh, await csrf(), { ...next, limit_micro_usd: "0" })).status()).toBe(409);
  expect(await read()).toMatchObject({ revision: "3", limit_micro_usd: "930000", remaining_micro_usd: "620000" });
  issue("limit-set");
  await expect.poll(() => fixtureExists(exchange, "receipts-closed"), { timeout: 110000 }).toBe(true);
  expect(await read()).toMatchObject({ revision: "3", accounted_micro_usd: "730000", outstanding_micro_usd: "0", remaining_micro_usd: "200000" });
}
