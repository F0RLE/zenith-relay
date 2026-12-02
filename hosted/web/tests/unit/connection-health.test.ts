import { expect, test } from "bun:test";
import type { SavedSource } from "../../src/api/connections";
import { ownerConnectionHealth, poolSourceHealth, savedSourceHealth } from "../../src/features/owner/connectionHealth";
import type { OwnerConnection } from "../../src/features/owner/model";
import { previewOwnerAccount } from "../../src/preview/ownerAccounts";

const account = {
  id: "account", name: "Account", family: "account", kind: "account",
  paused: false, inPool: false, trashed: false, models: ["demo-model"],
  previewQuotaMethod: "excel_bps", account: previewOwnerAccount(0, "normal"),
} satisfies OwnerConnection;
const api: OwnerConnection = {
  id: "api", name: "API", family: "api", kind: "api",
  paused: false, inPool: false, trashed: false, models: ["demo-model"],
  source: { baseUrl: "https://provider.invalid/v1", wireApi: "responses", resolvedProtocolBindings: [] },
};
const catalog = { revision: "1", models: ["demo-model"] };
const serving = { revision: "1", state: "enabled", in_pool: false, draining: false } as const;
const saved: SavedSource = { id: "fixture", label: "API", credential_state: "stored", proxy_bound: false, verified_models: [], serving };
const unchecked = { tone: "disabled", label: "connections.healthUnchecked" };

test("account health is unchanged by membership and does not follow other sign-in methods", () => {
  const ready = { tone: "ready", label: "connections.accountChecked" };
  expect(ownerConnectionHealth(account)).toEqual(ready);
  expect(ownerConnectionHealth({ ...account, inPool: true })).toEqual(ready);
  expect(ownerConnectionHealth({ ...account, account: { ...account.account, route: "SIWC" } })).toEqual(unchecked);
  expect(ownerConnectionHealth({ ...account, paused: true })).toEqual({ tone: "disabled", label: "connections.suspended" });
  for (const [quotaStatus, tone, label] of [
    ["pending", "disabled", "connections.healthUnchecked"],
    ["refreshing", "disabled", "account.refreshingQuotas"],
    ["failed", "warning", "account.couldNotRefreshQuotas"],
    ["requires_reauth", "error", "account.signInAgain"],
  ] as const) {
    expect(ownerConnectionHealth({ ...account, account: { ...account.account, quotaStatus } })).toEqual({ tone, label });
  }
});

test("an API configuration needs observed catalog evidence even after joining the pool", () => {
  expect(ownerConnectionHealth(api)).toEqual(unchecked);
  expect(ownerConnectionHealth({ ...api, inPool: true })).toEqual(unchecked);
  const checked = { ...api, source: { ...api.source!, observedCatalog: catalog } };
  expect(ownerConnectionHealth(checked)).toEqual({ tone: "ready", label: "sourceCatalog.received" });
  expect(ownerConnectionHealth({ ...checked, paused: true })).toEqual({ tone: "disabled", label: "connections.paused" });
});

test("saved and pool sources use verified evidence and keep pause, drain and errors distinct", () => {
  const verified = { ...saved, verified_models: catalog.models };
  expect(savedSourceHealth(saved)).toEqual(unchecked);
  expect(poolSourceHealth({ ...serving, in_pool: true }, false)).toEqual(unchecked);
  expect(savedSourceHealth(verified)).toEqual({ tone: "ready", label: "connections.sourceChecked" });
  expect(poolSourceHealth({ ...serving, in_pool: true }, true)).toEqual(savedSourceHealth(verified));
  expect(savedSourceHealth({ ...verified, catalog_refresh_failed: true })).toEqual({ tone: "warning", label: "sourceCatalog.refreshFailed" });
  expect(savedSourceHealth({ ...saved, credential_state: "revoked", serving: null })).toEqual({ tone: "error", label: "connections.credentialRevoked" });
  const paused = { ...serving, state: "paused" } as const;
  expect(poolSourceHealth(paused, true)).toEqual({ tone: "disabled", label: "connections.paused" });
  expect(poolSourceHealth({ ...paused, draining: true }, true)).toEqual({ tone: "warning", label: "sourceServing.draining" });
});
