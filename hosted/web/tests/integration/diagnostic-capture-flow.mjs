import { expect } from "@playwright/test";
import { readFixture } from "../../../test-support/files.mjs";
import { forkOwnerSession, recentOwnerConfirmation } from "./owner-session.mjs";

export async function checkCapture({ owner, a, b, origin, api, ownerRead, issue, wait, exchange }) {
  await wait("capture-request");
  const target = readFixture(exchange, "capture-request");
  const path = api + "admin/operations/diagnostic-sessions";
  const options = path + "/options";
  const verify = data => `${path}/${data.confirmation_id}/verify`;
  const http = owner.context().request;
  await owner.bringToFront();
  const previous = await forkOwnerSession(owner, origin);
  const csrf = (await ownerRead()).csrf_token;
  const command = { request_id: target, operation_id: crypto.randomUUID(), reason: "request_timing", seconds: 60 };
  const post = (url, data, { client = http, token = csrf, from = origin } = {}) =>
    client.post(url, { data, headers: { Origin: from, "X-Relay-CSRF": token } });
  const send = body => post(path, body);
  const prepare = async body => recentOwnerConfirmation(await post(options, body));
  try {
    expect((await fetch(path)).status).toBe(401);
    for (const client of [a.context().request, b.context().request]) {
      expect((await client.get(path)).status()).toBe(401);
      expect((await post(path, command, { client })).status()).toBe(401);
      expect((await post(options, command, { client })).status()).toBe(401);
    }
    expect((await http.get(path + "?raw=true")).status()).toBe(400);
    for (const url of [path, options]) {
      expect((await post(url, command, { token: "00".repeat(32) })).status()).toBe(403);
      expect((await post(url, command, { from: "https://other.example" })).status()).toBe(403);
      expect((await post(url, { ...command, max_events: 128 })).status()).toBe(400);
    }
    const withoutProof = await send(command);
    expect(withoutProof.status()).toBe(403);
    expect((await withoutProof.json()).error.code).toBe("owner_confirmation_required");
    const original = await prepare(command);
    const earlier = await previous.request.get(api + "admin/overview");
    expect(earlier.status()).toBe(200);
    const foreign = await post(verify(original), {}, {
      client: previous.request, token: (await earlier.json()).data.csrf_token,
    });
    expect(foreign.status()).toBe(409);
    expect((await foreign.json()).error.code).toBe("owner_confirmation_expired");
    const wrong = await post(verify(original), { reason: "pending_outcome", seconds: 30 });
    expect(wrong.status()).toBe(400);
    expect((await wrong.json()).error.code).toBe("owner_totp_invalid");
    expect((await (await http.get(path)).json()).data.items).toEqual([]);
  } finally { await previous.close(); }

  const confirmed = { ...command, operation_id: crypto.randomUUID() };
  const proof = await prepare(confirmed);
  const committed = await post(verify(proof), {});
  expect(committed.status()).toBe(200);
  const replay = await post(verify(proof), {});
  expect(replay.status()).toBe(409);
  expect((await replay.json()).error.code).toBe("owner_confirmation_expired");
  expect((await ownerRead()).csrf_token).toBe(csrf);
  const catalog = await http.get(path);
  expect(catalog.headers()["cache-control"]).toBe("no-store");
  const [active] = (await catalog.json()).data.items;
  const detailUrl = path + "/" + active.id;
  expect(active).toEqual((await committed.json()).data.session);
  expect(active).toMatchObject({ state: "active", request_id: target, reason: "request_timing",
    operation_id: confirmed.operation_id, consumed: { events: 0, bytes: 0 },
    limits: { events: 16, bytes: 4096, events_per_second: 16 } });
  expect(active.expires_at_ms - active.started_at_ms).toBe(60000);
  for (const url of [path, options]) {
    const repeated = await post(url, confirmed);
    expect(repeated.status()).toBe(200);
    expect((await repeated.json()).data.session).toEqual(active);
  }
  const conflict = await send({ ...confirmed, seconds: 61 });
  expect(conflict.status()).toBe(409);
  expect((await conflict.json()).error.code).toBe("capture_conflict");
  expect((await send(command)).status()).toBe(409);
  expect((await b.context().request.get(detailUrl)).status()).toBe(401);
  expect((await a.context().request.post(detailUrl + "/stop", { headers: { Origin: origin, "X-Relay-CSRF": csrf } })).status()).toBe(401);
  expect((await http.post(detailUrl + "/stop", { headers: { Origin: origin } })).status()).toBe(403);
  issue("capture-started");
  await wait("capture-finished");
  const detail = (await (await http.get(detailUrl)).json()).data;
  expect(detail.coverage).toBe("partial");
  expect(detail.events.map(row => row.code)).toEqual([
    "upstream_response", "terminal_observed", "evidence_committed", "accounting_settled",
  ]);
  for (const [index, row] of detail.events.entries())
    expect(row).toEqual({ sequence: index + 1, code: expect.any(String), occurred_at_ms: expect.any(Number) });
  expect(JSON.stringify(detail)).not.toMatch(/resp_fixture|fixture-loopback-only|xxxxxxxxxxxx|proof_tag|csrf_token/);
  for (let i = 0; i < 2; i++) {
    const stopped = await post(detailUrl + "/stop");
    expect(stopped.status()).toBe(200);
    expect((await stopped.json()).data.session).toMatchObject({ state: "stopped", expires_at_ms: active.expires_at_ms,
      consumed: { events: 4 } });
  }
  const finished = await send(command);
  expect(finished.status()).toBe(409);
  expect((await finished.json()).error.code).toBe("capture_request_unavailable");

  issue("capture-checked");
}
