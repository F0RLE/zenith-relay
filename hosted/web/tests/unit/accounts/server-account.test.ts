import { expect, spyOn, test } from "bun:test";
import { changeLocalAccount, completeLocalAccountSignIn, readLocalAccounts, readPoolSalePricing, saveSaleDiscount, selectLocalAccountRoute, setLocalAccountMembership, startLocalAccountSignIn } from "@/api/accounts/localAccounts";
import { accountConnectorCases } from "@shared/test-fixtures/accountConnectors";
import { parseModelDisplayOrder } from "@/api/models/catalog";
import { setLocalModelAccess } from "@/api/pool/localPoolCatalog";
import { changeAccess } from "@/features/owner/models/modelAccess";
import { readOwnerOverview } from "@/api/owner/ownerSession";
import { canUseCredentials, readDesktopAccess } from "@/api/desktopAuthorization";

const id = "bb69799e-b52b-4a3e-afd9-90258059cff7";
const envelope = (data: object) => Response.json({ data, meta: { api_version: "1", request_id: id } });
const csrf = "b".repeat(64);

test("catalog receipts recover the original revision and never authorize a newer edit", async () => {
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const root = "/api/hosted/v1/admin/local-accounts";
  const model_revision = crypto.randomUUID();
  const model = "fixture";
  try {
    for (const kind of ["model-access", "sale-pricing"]) {
      for (const outcome of ["current", "superseded", "changed-after-receipt"]) {
        if (outcome === "changed-after-receipt" && kind !== "sale-pricing") continue;
        fetch.mockClear();
        let operation_id: string;
        fetch.mockImplementationOnce(async (path, init) => {
          expect(path).toBe(`${root}/${kind}`);
          operation_id = JSON.parse(String(init?.body)).operation_id;
          expect(operation_id).toMatch(/^[0-9a-f-]{36}$/);
          throw new TypeError("Lost response");
        });
        fetch.mockImplementationOnce(async path => {
          expect(path).toBe(`${root}/operations/${operation_id}`);
          return envelope({ operation_id, status: "applied", ...(outcome !== "superseded" && { model_revision }) });
        });
        const discount = kind === "sale-pricing";
        const reload = discount && outcome !== "superseded";
        if (reload) fetch.mockImplementationOnce(async path => {
          expect(path).toBe(`${root}/sale-pricing`);
          return envelope({ revision: outcome === "current" ? model_revision : id, discounts: {}, accounts: [] });
        });
        const change = discount
          ? saveSaleDiscount(csrf, id, { model }, 2000).then(result => result.revision)
          : setLocalModelAccess(csrf, id, [model], true);
        if (outcome === "current") expect(await change).toBe(model_revision);
        else await expect(change).rejects.toMatchObject({ status: 409 });
        expect(fetch.mock.calls.map(([, init]) => init?.method ?? "GET")).toEqual([
          discount ? "PUT" : "POST", "GET", ...(reload ? ["GET"] : []),
        ]);
      }
    }
  } finally {
    fetch.mockRestore();
  }
});

test("a lost membership reply reads only its own operation and never submits another change", async () => {
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const target = { id, revision: crypto.randomUUID(), rules_revision: crypto.randomUUID() };
  const root = "/api/hosted/v1/admin/local-accounts";
  try {
    for (const outcome of ["applied", "rejected", "wrong", "invalid", "pending"]) {
      fetch.mockClear();
      let operation_id: string;
      fetch.mockImplementationOnce(async (path, init) => {
        expect(path).toBe(`${root}/membership`);
        expect(init?.method).toBe("POST");
        const body = JSON.parse(String(init?.body));
        operation_id = body.operation_id;
        expect(operation_id).toMatch(/^[0-9a-f-]{36}$/);
        expect(body).toEqual({ accounts: [target], in_pool: true, operation_id });
        throw new TypeError("Lost response");
      });
      fetch.mockImplementationOnce(async (path, init) => {
        expect(path).toBe(`${root}/operations/${operation_id}`);
        expect(init?.method ?? "GET").toBe("GET");
        return outcome === "wrong" ? envelope({ operation_id: id, status: "applied" })
          : envelope({ operation_id, status: outcome });
      });
      if (outcome === "pending") fetch.mockImplementationOnce(async () => envelope({ operation_id, status: "applied" }));
      const change = setLocalAccountMembership(csrf, [target], true);
      if (outcome === "applied" || outcome === "pending") await change;
      else await expect(change).rejects.toThrow();
      expect(fetch.mock.calls.map(([, init]) => init?.method ?? "GET")).toEqual(
        outcome === "pending" ? ["POST", "GET", "GET"] : ["POST", "GET"]);
    }
    fetch.mockClear();
    fetch.mockResolvedValueOnce(new Response(null, { status: 409 }));
    await expect(setLocalAccountMembership(csrf, [target], true)).rejects.toThrow();
    expect(fetch).toHaveBeenCalledTimes(1);
    fetch.mockResolvedValueOnce(new Response(null, { status: 204 }));
    const legacy = { id, revision: target.revision };
    await setLocalAccountMembership(csrf, [legacy], false);
    expect(JSON.parse(String(fetch.mock.calls.at(-1)?.[1]?.body))).toEqual({ accounts: [legacy], in_pool: false });
  } finally {
    fetch.mockRestore();
  }
});

test("route, pause and rule edits recover only the initial receipt, even before reservation", async () => {
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const target = { id, revision: crypto.randomUUID(), rules_revision: crypto.randomUUID() };
  const root = "/api/hosted/v1/admin/local-accounts";
  const edits = [
    () => selectLocalAccountRoute(csrf, target, "siwc"),
    () => changeLocalAccount(csrf, target, { action: "enabled", enabled: false }),
    () => changeLocalAccount(csrf, target, { action: "member_rules", rules_revision: target.rules_revision,
      changes: [], draining: true, purchase_cost_micro_usd: null }),
  ];
  try {
    for (const [index, edit] of edits.entries()) {
      fetch.mockClear();
      let operation_id: string;
      fetch.mockImplementationOnce(async (path, init) => {
        expect(path).toBe(`${root}/${id}/${index ? "settings" : "route"}`);
        const body = JSON.parse(String(init?.body));
        expect(body.rules_revision).toBe(target.rules_revision);
        operation_id = body.operation_id;
        expect(operation_id).toMatch(/^[0-9a-f-]{36}$/);
        return new Response(null, { status: 503 });
      });
      fetch.mockImplementationOnce(async path => {
        expect(path).toBe(`${root}/operations/${operation_id}`);
        if (index === 1) throw new TypeError("Disconnected");
        return new Response(null, { status: index === 0 ? 404 : 503 });
      });
      fetch.mockImplementationOnce(async path => {
        expect(path).toBe(`${root}/operations/${operation_id}`);
        return envelope({ operation_id, status: "applied" });
      });
      const result = await edit();
      if (index === 0) expect(result).toBe("selected");
      expect(fetch.mock.calls.map(([, init]) => init?.method ?? "GET")).toEqual(["POST", "GET", "GET"]);
    }
    fetch.mockClear();
    fetch.mockRejectedValueOnce(new TypeError("Disconnected"));
    fetch.mockResolvedValueOnce(new Response(null, { status: 401 }));
    await expect(setLocalAccountMembership(csrf, [target], false)).rejects.toMatchObject({ status: 401 });
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(canUseCredentials()).toBe(false);
  } finally {
    fetch.mockRestore();
    // The simulated sign-out must not carry over to the next signed-in fixture.
    await readDesktopAccess({ installation: id, strict: false, grants: [] });
  }
});

test("connector IDs are authoritative over legacy shortcuts and stay bound to the same issuer", async () => {
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const signal = new AbortController().signal;
  try {
    for (const { catalog, methods } of accountConnectorCases) {
      fetch.mockResolvedValueOnce(envelope({ items: [], sign_in_methods: ["excel_bps"], account_connectors: catalog }));
      const inventory = await readLocalAccounts();
      expect(inventory.useConnectorIds).toBe(true);
      expect(inventory.signInMethods).toEqual([...methods]);
    }
    fetch.mockResolvedValueOnce(envelope({ items: [], sign_in_methods: ["excel_bps"] }));
    expect((await readLocalAccounts()).signInMethods).toEqual(["excel_bps"]);
    const attempt = { id, expires_at_ms: Date.now() + 60_000, url: "https://auth.openai.com/api/accounts/authorize" };
    fetch.mockResolvedValueOnce(envelope({ ...attempt, connector_id: "openai.siwc" }));
    await startLocalAccountSignIn(csrf, "siwc", { target: id }, signal, true);
    expect(fetch.mock.calls.at(-1)?.[1]?.body).toEqual(JSON.stringify({ connector_id: "openai.siwc", target: id }));
    // Same authorization origin and path are not proof of the chosen issuer.
    for (const connector_id of ["openai.excel_bps", "google.siwc", undefined]) {
      fetch.mockResolvedValueOnce(envelope({ ...attempt, connector_id }));
      await expect(startLocalAccountSignIn(csrf, "siwc", undefined, signal, true)).rejects.toThrow();
    }
  } finally {
    fetch.mockRestore();
  }
});

test("image access sets a single per-result price and does not open a text offer", async () => {
  const model = "gpt-image-2.6-flare";
  const layout = (price: unknown, enabled: boolean) => parseModelDisplayOrder({
    revision: "b".repeat(64), has_custom_order: false, local_revision: id,
    items: [{ model, publisher: "openai", local: { model, members: 1, enabled, only: true, image_price_micro_usd: price } }],
  }).items[0]!.local!;
  const local = layout(null, false);
  expect(local.image_price_micro_usd).toBeNull();
  expect(layout(32000, true).image_price_micro_usd).toBe(32000);
  for (const price of [0, 1.5, "32000", -1, 1000000001, null]) expect(() => layout(price, true)).toThrow();
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const unexpected = (): never => { throw new Error("Unexpected text publication"); };
  try {
    await expect(setLocalModelAccess(csrf, id, [model, "text"], true, 32000)).rejects.toThrow();
    await expect(setLocalModelAccess(csrf, id, [model], false, 32000)).rejects.toThrow();
    fetch.mockResolvedValueOnce(envelope({ revision: id, enabled: true }));
    await changeAccess([{ model, local, supplier: undefined, access: undefined, account: false }], true, {
      csrf, revision: id, apply: unexpected, setPoolAccess: unexpected, report: unexpected, refresh: unexpected,
    }, 32000);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(JSON.parse(String(fetch.mock.calls[0]?.[1]?.body))).toEqual({
      expected_revision: id, models: [model], enabled: true, image_price_micro_usd: 32000, operation_id: expect.any(String),
    });
    const account = { id, label: "Fixture", subscription: "plus", available: true, supply_configured: true,
      allowed: true, discount_bps: null, rates: {}, image_price_micro_usd: 32000,
      settings: { revision: id, rules_revision: id, draining: false, purchase_cost_micro_usd: null } };
    fetch.mockResolvedValueOnce(envelope({ revision: id, discounts: {}, accounts: [account] }));
    expect((await readPoolSalePricing(model)).accounts).toEqual([account]);
  } finally {
    fetch.mockRestore();
  }
});

test("a missing text offer does not undo the image switch in the same group", async () => {
  const image = "gpt-image-2.6-flare";
  const text = "gpt-fixture";
  const next = "bb69799e-b52b-4a3e-afd9-90258059cff8";
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const unexpected = (): never => { throw new Error("Unexpected publication"); };
  const messages: string[] = [];
  try {
    fetch.mockResolvedValueOnce(envelope({ revision: next, enabled: true }))
      .mockResolvedValueOnce(envelope({ revision: next, discounts: {}, accounts: [] }))
      .mockResolvedValueOnce(envelope({ revision: id, enabled: false }));
    const common = { members: 1, enabled: false, only: true };
    await changeAccess([
      { model: image, local: { ...common, model: image, image_price_micro_usd: 32000 },
        account: false, supplier: undefined, access: undefined },
      { model: text, local: { ...common, model: text }, account: true, supplier: undefined, access: undefined },
    ], true, { csrf, revision: id, apply: unexpected, setPoolAccess: unexpected, refresh: unexpected,
      report: (model, state) => messages.push(`${model}:${state}`) });
    expect(fetch).toHaveBeenCalledTimes(3);
    const grant = JSON.parse(String(fetch.mock.calls[0]?.[1]?.body));
    const revoke = JSON.parse(String(fetch.mock.calls[2]?.[1]?.body));
    expect(grant).toEqual({ expected_revision: id, models: [image, text], enabled: true, operation_id: expect.any(String) });
    expect(revoke).toEqual({ expected_revision: next, models: [text], enabled: false, operation_id: expect.any(String) });
    expect(revoke.operation_id).not.toBe(grant.operation_id);
    expect(messages).toContain(`${text}:ownerCatalog.noAvailableSources`);
  } finally {
    fetch.mockRestore();
  }
});

test("server account management is independent of the private localhost workspace", async () => {
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const overview = async (flags: object) => {
    fetch.mockResolvedValueOnce(envelope({
      service_mode: "qualification", csrf_token: csrf, connection_methods: [],
      session_window: { idle_remaining_ms: 120000, absolute_remaining_ms: 240000 }, ...flags,
    }));
    return readOwnerOverview(new AbortController().signal);
  };
  try {
    expect(await overview({})).toMatchObject({ localAccountWorkspace: false, serverAccountSupply: false });
    expect(await overview({ local_account_workspace: true }))
      .toMatchObject({ localAccountWorkspace: true, serverAccountSupply: false });
    expect(await overview({ server_account_supply: true }))
      .toMatchObject({ localAccountWorkspace: true, serverAccountSupply: true });
    await expect(overview({ server_account_supply: true, local_account_workspace: true })).rejects.toThrow();
    await expect(overview({ server_account_supply: "true" })).rejects.toThrow();
  } finally {
    fetch.mockRestore();
  }
});

test("the server browser return link goes only to its own sign-in attempt", async () => {
  const signal = new AbortController().signal;
  const fetch = spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected request"));
  const start = {
    id, url: "https://auth.openai.com/api/accounts/authorize", expires_at_ms: Date.now() + 60000,
    native_callback: true, manual_callback: true,
  };
  try {
    fetch.mockResolvedValueOnce(envelope(start));
    const attempt = await startLocalAccountSignIn(csrf, "siwc", undefined, signal);
    expect(attempt).toMatchObject({ id, manualCallback: true, nativeCallback: true });
    const url = "http://127.0.0.1:12345/fixture?state=synthetic";
    fetch.mockResolvedValueOnce(new Response(null, { status: 204 }));
    await completeLocalAccountSignIn(csrf, attempt.id, url, signal);
    expect(fetch.mock.calls[1]?.[0]).toBe(`/api/hosted/v1/admin/local-accounts/sign-in/${id}/callback`);
    expect(fetch.mock.calls[1]?.[1]).toMatchObject({
      mode: "same-origin", redirect: "error", method: "POST", body: JSON.stringify({ url }),
    });
    fetch.mockResolvedValueOnce(envelope({ ...start, url: "https://other.example/api/accounts/authorize" }));
    await expect(startLocalAccountSignIn(csrf, "siwc", undefined, signal)).rejects.toThrow();
  } finally {
    fetch.mockRestore();
  }
});
